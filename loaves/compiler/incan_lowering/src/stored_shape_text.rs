//! Build canonical spelling as a closed graph, retaining active-ancestor semantics without expanding paths.

use std::collections::{HashMap, VecDeque};

use incan_mir_plan_native::{ShapeText, ShapeTextNode, StoredShape};
use incan_semantics_core::body_ir::{BodyIrModule, FieldMetadata, nominal_carrier_key};
use incan_semantics_core::{IncanType, SemanticSourceTargetKind};
use sha2::{Digest, Sha256};

use crate::native_type_identity::ConstructorIndex;
use crate::nominal_instances::nominal_symbol;
use crate::stored_shapes::{composite, positional_field, shape_nominal};
use crate::stored_types::{StoredNominal, close_stored_slot, primitive_selector, reference_referent, stored_type};

/// The selected checked types and their unexpanded spelling operations for one immutable shape request.
pub(super) struct ShapeTexts<'a> {
    module: &'a BodyIrModule,
    constructors: &'a ConstructorIndex,
    selected: HashMap<String, i64>,
    nodes: Vec<ShapeTextNode>,
}

impl<'a> ShapeTexts<'a> {
    /// Keep the checked source owner borrowed until every reachable closed type has been selected once.
    pub(super) fn new(module: &'a BodyIrModule, constructors: &'a ConstructorIndex) -> Self {
        Self {
            module,
            constructors,
            selected: HashMap::new(),
            nodes: Vec::new(),
        }
    }

    /// Select a closed type once, publishing its ordinal before following recursive declaration edges.
    pub(super) fn select(&mut self, ty: &IncanType) -> Result<i64, String> {
        let identity = self.type_identity(ty);
        if let Some(index) = self.selected.get(&identity) {
            return Ok(*index);
        }
        let key = hex::encode(Sha256::digest(identity.as_bytes()));
        let index = self.push(key.clone(), ShapeText::Unavailable)?;
        // The normalized closed key belongs to this request and never includes expanded declaration fields.
        self.selected.insert(identity, index);
        let value = self.describe(ty, &key)?;
        self.nodes[usize::try_from(index).map_err(|_| "negative shape text node")?].value = value;
        Ok(index)
    }

    /// Normalize closed-carrier and template applications to the same ancestor identity as the former text fold.
    fn type_identity(&self, ty: &IncanType) -> String {
        if let Some(nominal) = shape_nominal(self.module, self.constructors, ty) {
            let (identity, arguments) = match nominal {
                StoredNominal::Fields(declaration, arguments) => (&declaration.canonical, arguments),
                StoredNominal::Enum(declaration, arguments) => (&declaration.canonical, arguments),
            };
            if let Some(carrier) = nominal_carrier_key(identity) {
                return format!("shape-text/1:nominal:{}", nominal_symbol(&carrier, arguments));
            }
        }
        format!("shape-text/1:type:{ty:?}")
    }

    /// Move the finished immutable graph without retaining the type-selection cache.
    pub(super) fn finish(self) -> Result<Vec<ShapeTextNode>, String> {
        Ok(self.nodes)
    }

    /// Classify a checked type without using diagnostic names to invent persistent identity.
    fn describe(&mut self, ty: &IncanType, key: &str) -> Result<ShapeText, String> {
        match ty {
            IncanType::Primitive(primitive) => {
                return Ok(primitive_selector(primitive).map_or(ShapeText::Unavailable, ShapeText::Text));
            }
            IncanType::Decimal { precision, scale } => {
                return Ok(ShapeText::Text(format!("decimal<{precision},{scale}>")));
            }
            _ => {}
        }
        if let Some((kind, components)) = composite(ty) {
            let children = components
                .iter()
                .map(|component| self.select(component))
                .collect::<Result<_, _>>()?;
            return Ok(if kind == "union" {
                ShapeText::Union(children)
            } else {
                ShapeText::Sequence(format!("{kind}<"), ",".into(), ">".into(), children)
            });
        }
        let Some(nominal) = shape_nominal(self.module, self.constructors, ty) else {
            return Ok(ShapeText::Unavailable);
        };
        if reference_referent(&nominal).is_some() {
            return Ok(stored_type(self.module, self.constructors, ty).map_or(ShapeText::Unavailable, ShapeText::Text));
        }
        let body = match nominal {
            StoredNominal::Fields(declaration, arguments) => {
                if declaration.canonical.kind == SemanticSourceTargetKind::Newtype {
                    let Some(inner) = declaration.field_types.first() else {
                        return Ok(ShapeText::Unavailable);
                    };
                    let inner = close_stored_slot(inner, &declaration.type_parameters, arguments)
                        .map_err(|_| "shape text newtype has an open underlying type")?;
                    self.select(&inner)?
                } else {
                    self.record(declaration, arguments, key)?
                }
            }
            StoredNominal::Enum(declaration, arguments) => self.enumeration(declaration, arguments, key)?,
        };
        Ok(ShapeText::Nominal(body))
    }

    /// Retain each field's checked identity, canonical participation and absent-value behavior once.
    fn record(
        &mut self,
        declaration: &incan_semantics_core::body_ir::NominalDeclaration,
        arguments: &[IncanType],
        key: &str,
    ) -> Result<i64, String> {
        let Some(metadata) = declaration.reflection_metadata.as_ref() else {
            return self.push(format!("{key}/body"), ShapeText::Unavailable);
        };
        let mut fields = metadata.iter().collect::<Vec<_>>();
        fields.sort_unstable_by(|left, right| left.record_identity.cmp(&right.record_identity));
        let mut children = Vec::with_capacity(fields.len());
        for field in fields {
            let ty = declaration
                .field_types
                .get(field.position)
                .ok_or("shape text field slot is missing")?;
            let ty = close_stored_slot(ty, &declaration.type_parameters, arguments)
                .map_err(|_| "shape text field type is open")?;
            let absent = if composite(&ty).is_some_and(|(kind, _)| kind == "option") {
                "none"
            } else if field.default_is_empty {
                "empty"
            } else {
                "required"
            };
            children.push(self.field(key, field, absent, &ty)?);
        }
        self.push(
            format!("{key}/body"),
            ShapeText::Sequence("record<".into(), ",".into(), ">".into(), children),
        )
    }

    /// Preserve identity-ordered alternatives and positional payloads without adding anonymous ancestors.
    fn enumeration(
        &mut self,
        declaration: &incan_semantics_core::body_ir::EnumDeclaration,
        arguments: &[IncanType],
        key: &str,
    ) -> Result<i64, String> {
        let mut variants = declaration
            .variants
            .iter()
            .map(|variant| (variant.record_identity(), variant))
            .collect::<Vec<_>>();
        variants.sort_unstable_by_key(|(identity, _)| *identity);
        let mut children = Vec::with_capacity(variants.len());
        for (identity, variant) in variants {
            let variant_key = format!("{key}/{}", hex::encode(identity));
            let mut fields = Vec::with_capacity(variant.fields.len());
            for (position, ty) in variant.fields.iter().enumerate() {
                let ty = close_stored_slot(ty, &declaration.type_parameters, arguments)
                    .map_err(|_| "shape text enum payload is open")?;
                fields.push(self.field(&variant_key, &positional_field(position, &ty), "required", &ty)?);
            }
            children.push(self.push(
                variant_key,
                ShapeText::Sequence(format!("{}<", hex::encode(identity)), ",".into(), ">".into(), fields),
            )?);
        }
        self.push(
            format!("{key}/body"),
            ShapeText::Sequence("enum<".into(), ",".into(), ">".into(), children),
        )
    }

    /// Build a small grammar fragment whose child remains a graph edge even when reached by many fields.
    fn field(&mut self, owner: &str, field: &FieldMetadata, absent: &str, ty: &IncanType) -> Result<i64, String> {
        let identity = hex::encode(&field.record_identity);
        let child = self.select(ty)?;
        self.push(
            format!("{owner}/field/{identity}"),
            ShapeText::Sequence(
                format!("{identity}:{}:{absent}:", field.record_canonical),
                String::new(),
                String::new(),
                vec![child],
            ),
        )
    }

    /// Append one checked node with a bounded native ordinal, retaining its exact operation and owner key.
    fn push(&mut self, key: String, value: ShapeText) -> Result<i64, String> {
        let index = i64::try_from(self.nodes.len()).map_err(|_| "too many shape text nodes")?;
        self.nodes.push(ShapeTextNode { key, value });
        Ok(index)
    }
}

/// Canonicalize request-local ordinals and propagate target-width absence with one reverse graph traversal.
pub(super) fn remove_unavailable(shape: &mut StoredShape) -> Result<(), String> {
    canonicalize(shape)?;
    let mut parents = vec![Vec::new(); shape.spelling_graph.len()];
    let mut unavailable = vec![false; parents.len()];
    let mut pending = VecDeque::new();
    for (index, node) in shape.spelling_graph.iter().enumerate() {
        if matches!(node.value, ShapeText::Unavailable) {
            unavailable[index] = true;
            pending.push_back(index);
        }
        for child in edges(&node.value) {
            let child = usize::try_from(*child).map_err(|_| "negative shape text edge")?;
            parents
                .get_mut(child)
                .ok_or("shape text edge is outside its graph")?
                .push(index);
        }
    }
    while let Some(child) = pending.pop_front() {
        for &parent in &parents[child] {
            if !unavailable[parent] {
                unavailable[parent] = true;
                pending.push_back(parent);
            }
        }
    }
    for declaration in std::iter::once(&mut shape.root).chain(&mut shape.declarations) {
        if let Some(root) = declaration.spelling {
            let root = usize::try_from(root).map_err(|_| "negative shape text root")?;
            if *unavailable.get(root).ok_or("shape text root is outside its graph")? {
                declaration.spelling = None;
            }
        }
    }
    prune_text(shape)
}

/// Read graph edges uniformly; nominal identities remain node ordinals rather than recursive owning values.
fn edges(value: &ShapeText) -> &[i64] {
    match value {
        ShapeText::Sequence(_, _, _, children) | ShapeText::Union(children) => children,
        ShapeText::Nominal(child) => std::slice::from_ref(child),
        ShapeText::Text(_) | ShapeText::Unavailable => &[],
    }
}

/// Sort by complete producer key so authority pooling can restore byte-identical compact graph values.
fn canonicalize(shape: &mut StoredShape) -> Result<(), String> {
    let mut order = (0..shape.spelling_graph.len()).collect::<Vec<_>>();
    order.sort_unstable_by(|&left, &right| shape.spelling_graph[left].key.cmp(&shape.spelling_graph[right].key));
    let mut remap = vec![None; order.len()];
    for (new, &old) in order.iter().enumerate() {
        remap[old] = Some(i64::try_from(new).map_err(|_| "too many shape text nodes")?);
    }
    shape
        .spelling_graph
        .sort_unstable_by(|left, right| left.key.cmp(&right.key));
    rewrite_indices(shape, &remap)
}

/// Retain only nodes needed by public spelling roots; unsupported types keep None without a dead expression graph.
fn prune_text(shape: &mut StoredShape) -> Result<(), String> {
    let mut reached = vec![false; shape.spelling_graph.len()];
    let mut pending = std::iter::once(&shape.root)
        .chain(&shape.declarations)
        .filter_map(|declaration| declaration.spelling)
        .collect::<Vec<_>>();
    while let Some(index) = pending.pop() {
        let index = usize::try_from(index).map_err(|_| "negative shape text root")?;
        let visited = reached.get_mut(index).ok_or("shape text root is outside its graph")?;
        if *visited {
            continue;
        }
        *visited = true;
        pending.extend_from_slice(edges(&shape.spelling_graph[index].value));
    }
    let mut remap = vec![None; reached.len()];
    let mut next = 0_i64;
    for (index, &keep) in reached.iter().enumerate() {
        if keep {
            remap[index] = Some(next);
            next = next.checked_add(1).ok_or("too many shape text nodes")?;
        }
    }
    let mut index = 0;
    shape.spelling_graph.retain(|_| {
        let keep = reached[index];
        index += 1;
        keep
    });
    rewrite_indices(shape, &remap)
}

/// Rebind graph edges and declaration roots after a deterministic permutation or dead-node removal.
fn rewrite_indices(shape: &mut StoredShape, remap: &[Option<i64>]) -> Result<(), String> {
    let remap_index = |index: i64| {
        remap
            .get(usize::try_from(index).map_err(|_| "negative shape text edge")?)
            .copied()
            .flatten()
            .ok_or("shape text edge is outside its retained graph")
    };
    for node in &mut shape.spelling_graph {
        let children = match &mut node.value {
            ShapeText::Sequence(_, _, _, children) | ShapeText::Union(children) => children.as_mut_slice(),
            ShapeText::Nominal(child) => std::slice::from_mut(child),
            ShapeText::Text(_) | ShapeText::Unavailable => &mut [],
        };
        for child in children {
            *child = remap_index(*child)?;
        }
    }
    for declaration in std::iter::once(&mut shape.root).chain(&mut shape.declarations) {
        if let Some(root) = &mut declaration.spelling {
            *root = remap_index(*root)?;
        }
    }
    Ok(())
}
