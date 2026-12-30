//! One file's canonical spelling nodes and declaration facts, shared by every shape-bearing call.
//!
//! References bind their selected compact shape's semantic digest, not only a file-local ordinal. Thus an unchanged
//! function extent cannot acquire another meaning when it is paired with an unrelated, otherwise valid authority.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use crate::{ShapeDeclaration, ShapeText, ShapeTextNode, SharedShape, StoredShape};
use incan_semantics_core::wire_digest::WireDigest;

/// One authenticated selection inside its owning file's declaration authority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShapeReference {
    /// The exact canonical compact shape that the referring function was compiled against.
    pub digest: [u8; 32],
}

/// The exact public root and selector-ordered closure, using the file's unique declaration ordinals.
#[derive(Clone, Debug, PartialEq)]
pub struct ShapeSelection {
    /// The selected declaration; canonical derived closures exclude this root.
    pub root: i64,
    /// Explicit selector-ordered membership only when direct checked reaches cannot reproduce accepted source facts.
    pub declarations: Option<Vec<i64>>,
    /// Explicit membership only for accepted nodes unreachable from the selected declaration spelling roots.
    pub nodes: Option<Vec<i64>>,
    /// Semantic binding of the canonical compact shape before file-local ordinal substitution.
    pub digest: [u8; 32],
}

/// Immutable declaration payloads for one admitted file, plus request-local selected-shape reuse.
#[derive(Debug, Default)]
pub struct ShapeAuthority {
    /// One node per complete stable node key; edges use this table's ordinals.
    pub(crate) nodes: Vec<ShapeTextNode>,
    /// One complete normalized declaration per selector and exact payload.
    pub(crate) declarations: Vec<ShapeDeclaration>,
    /// Small root/closure selections; no selection owns another graph or declaration payload.
    pub(crate) selections: Vec<ShapeSelection>,
    restored: Mutex<BTreeMap<[u8; 32], SharedShape>>,
    selection_index: BTreeMap<[u8; 32], usize>,
    declaration_selectors: BTreeMap<String, Option<i64>>,
}

impl PartialEq for ShapeAuthority {
    /// Cache state is not part of a file's meaning or encoded data.
    fn eq(&self, other: &Self) -> bool {
        self.nodes == other.nodes && self.declarations == other.declarations && self.selections == other.selections
    }
}

impl ShapeAuthority {
    /// Borrow unique immutable node payloads without exposing mutation of authenticated cache inputs.
    pub fn nodes(&self) -> &[ShapeTextNode] {
        &self.nodes
    }

    /// Borrow the unique complete declaration table owned by this file.
    pub fn declarations(&self) -> &[ShapeDeclaration] {
        &self.declarations
    }

    /// Borrow exact selected memberships without copying their graph payloads.
    pub fn selections(&self) -> &[ShapeSelection] {
        &self.selections
    }

    /// Admit complete current facts before any selection can be restored; earlier file forms have no reader.
    pub fn from_parts(
        nodes: Vec<ShapeTextNode>,
        declarations: Vec<ShapeDeclaration>,
        selections: Vec<ShapeSelection>,
    ) -> Result<Self, String> {
        let mut authority = Self {
            nodes,
            declarations,
            selections,
            ..Self::default()
        };
        let mut keys = BTreeSet::new();
        for node in &authority.nodes {
            if node.key.is_empty() || !keys.insert(&node.key) {
                return Err(
                    "INCAN-NATIVE-SHAPE-AUTHORITY: shape authority repeats a node key or has an empty key; rebuild the native request".into(),
                );
            }
            for edge in edges(&node.value) {
                position(*edge, authority.nodes.len(), "node edge")?;
            }
        }
        let mut declarations_by_selector: BTreeMap<Option<&str>, Vec<usize>> = BTreeMap::new();
        for (index, declaration) in authority.declarations.iter().enumerate() {
            if let Some(root) = declaration.spelling {
                position(root, authority.nodes.len(), "declaration spelling")?;
            }
            let earlier = declarations_by_selector
                .entry(declaration.selector.as_deref())
                .or_default();
            if earlier
                .iter()
                .any(|position| authority.declarations[*position] == *declaration)
            {
                return Err("INCAN-NATIVE-SHAPE-AUTHORITY: shape authority repeats a declaration payload; rebuild the native request".into());
            }
            earlier.push(index);
            if let Some(selector) = &declaration.selector {
                let selected = ordinal(index)?;
                authority
                    .declaration_selectors
                    .entry(selector.clone())
                    .and_modify(|entry| *entry = None)
                    .or_insert(Some(selected));
            }
        }
        for (index, selection) in authority.selections.iter().enumerate() {
            if authority.selection_index.insert(selection.digest, index).is_some() {
                return Err("INCAN-NATIVE-SHAPE-AUTHORITY: shape authority repeats a selected semantic digest; rebuild the native request".into());
            }
            for node in selection.nodes.iter().flatten() {
                position(*node, authority.nodes.len(), "selected node")?;
            }
            position(selection.root, authority.declarations.len(), "root declaration")?;
            for declaration in selection.declarations.iter().flatten() {
                position(*declaration, authority.declarations.len(), "closure declaration")?;
            }
        }
        Ok(authority)
    }

    /// Restore each exact selected graph once per request and share it across all referring functions.
    pub fn restore(&self, reference: ShapeReference) -> Result<SharedShape, String> {
        let selected = *self.selection_index.get(&reference.digest).ok_or(
            "INCAN-NATIVE-SHAPE-AUTHORITY: shape authority has no selected semantic digest; rebuild the native request",
        )?;
        let selection = &self.selections[selected];
        let mut restored = self.restored.lock().map_err(
            |_| "INCAN-NATIVE-SHAPE-AUTHORITY: shape authority cache was interrupted; rebuild the native request",
        )?;
        if let Some(shape) = restored.get(&reference.digest) {
            return Ok(shape.clone());
        }
        let shape = self.selected_shape(selection)?;
        shape.validate_spelling_graph()?;
        validate_canonical_nodes(&shape.spelling_graph)?;
        if compact_shape_digest(&shape)? != reference.digest {
            return Err("INCAN-NATIVE-SHAPE-AUTHORITY: shape authority does not match its referring function; rebuild the native request".into());
        }
        let shape = SharedShape::from(shape);
        restored.insert(reference.digest, shape.clone());
        Ok(shape)
    }

    /// Follow complete direct checked selectors once and return the public selector-ordered closure, excluding its
    /// root.
    fn derive_declarations(&self, root: i64) -> Result<Vec<i64>, String> {
        let declaration = &self.declarations[position(root, self.declarations.len(), "derived root")?];
        let mut pending = declaration.reaches.iter().map(String::as_str).collect::<Vec<_>>();
        let mut reached = BTreeMap::new();
        while let Some(selector) = pending.pop() {
            if reached.contains_key(selector) {
                continue;
            }
            let selected = self.declaration_selectors.get(selector).copied().flatten().ok_or(
                "INCAN-NATIVE-SHAPE-AUTHORITY: derived closure has a missing or ambiguous selector; rebuild the native request"
            )?;
            reached.insert(selector, selected);
            let declaration = &self.declarations[position(selected, self.declarations.len(), "derived declaration")?];
            pending.extend(declaration.reaches.iter().map(String::as_str));
        }
        Ok(reached.into_values().filter(|selected| *selected != root).collect())
    }

    /// Select only the nodes reached from present spelling roots and return their producer's canonical key order.
    fn derive_nodes(&self, root: i64, declarations: &[i64]) -> Result<Vec<i64>, String> {
        let mut pending = Vec::new();
        for selected in std::iter::once(&root).chain(declarations) {
            let declaration = &self.declarations[position(*selected, self.declarations.len(), "node declaration")?];
            pending.extend(declaration.spelling);
        }
        let mut reached = BTreeSet::new();
        while let Some(selected) = pending.pop() {
            let selected = position(selected, self.nodes.len(), "derived node")?;
            if !reached.insert(selected) {
                continue;
            }
            pending.extend(edges(&self.nodes[selected].value).iter().copied());
        }
        let mut ordered = reached.into_iter().collect::<Vec<_>>();
        ordered.sort_unstable_by(|left, right| self.nodes[*left].key.cmp(&self.nodes[*right].key));
        ordered.into_iter().map(ordinal).collect()
    }

    /// Rebuild canonical local ordinals from the shared graph, without rendering any structural spelling.
    fn selected_shape(&self, selection: &ShapeSelection) -> Result<StoredShape, String> {
        let root = self.declarations[position(selection.root, self.declarations.len(), "root declaration")?].clone();
        let derived_declarations;
        let selected_declarations = match &selection.declarations {
            Some(declarations) => declarations.as_slice(),
            None => {
                derived_declarations = self.derive_declarations(selection.root)?;
                &derived_declarations
            }
        };
        let mut declarations = selected_declarations
            .iter()
            .map(|index| {
                position(*index, self.declarations.len(), "closure declaration")
                    .map(|index| self.declarations[index].clone())
            })
            .collect::<Result<Vec<_>, _>>()?;
        let derived_nodes;
        let selected_nodes = match &selection.nodes {
            Some(nodes) => nodes.as_slice(),
            None => {
                derived_nodes = self.derive_nodes(selection.root, selected_declarations)?;
                &derived_nodes
            }
        };
        let order = selected_nodes
            .iter()
            .map(|index| position(*index, self.nodes.len(), "selected node"))
            .collect::<Result<Vec<_>, _>>()?;
        let mapping = order
            .iter()
            .enumerate()
            .map(|(local, global)| {
                Ok((
                    i64::try_from(*global)
                        .map_err(|_| "INCAN-NATIVE-SHAPE-AUTHORITY: shape authority node exceeds its address; split the native request")?,
                    ordinal(local)?,
                ))
            })
            .collect::<Result<BTreeMap<_, _>, String>>()?;
        let spelling_graph = order
            .into_iter()
            .map(|index| remap_node(&self.nodes[index], &mapping))
            .collect::<Result<_, _>>()?;
        let root = remap_declaration(root, &mapping)?;
        for declaration in &mut declarations {
            remap_spelling(declaration, &mapping)?;
        }
        Ok(StoredShape {
            root,
            declarations,
            spelling_graph,
        })
    }
}

/// The mutable owner used only while this file's producer appends new immutable facts.
#[derive(Default)]
pub struct ShapeAuthorityBuilder {
    authority: ShapeAuthority,
    node_keys: BTreeMap<String, i64>,
    declaration_buckets: BTreeMap<Option<String>, Vec<i64>>,
    selections: BTreeMap<[u8; 32], i64>,
    admitted: BTreeMap<usize, (SharedShape, ShapeReference)>,
    failed: bool,
    derived_sources: BTreeMap<[u8; 32], SharedShape>,
    ambiguous_declarations: bool,
}

impl ShapeAuthorityBuilder {
    /// Move the completed authority into its file owner and release construction-only indices and retained handles.
    pub fn finish(self) -> Result<ShapeAuthority, String> {
        self.check_live()?;
        Ok(self.authority)
    }

    /// Borrow the authority accumulated so far; existing selections remain valid as new facts are appended.
    pub fn authority(&self) -> Result<&ShapeAuthority, String> {
        self.check_live()?;
        Ok(&self.authority)
    }

    /// Share a selected shape once. Any failed admission poisons the builder, so partially reserved facts cannot be
    /// published.
    pub fn admit(&mut self, shape: &SharedShape) -> Result<ShapeReference, String> {
        self.check_live()?;
        let admitted = self.admit_current(shape);
        self.failed = admitted.is_err();
        admitted
    }

    /// Refuse publication or further capture after an incomplete admission.
    fn check_live(&self) -> Result<(), String> {
        if self.failed {
            return Err(
                "INCAN-NATIVE-SHAPE-AUTHORITY: shape authority has a failed producer; rebuild the native request"
                    .into(),
            );
        }
        Ok(())
    }

    /// Normalize complete immutable source facts, reserving recursive node identities before remapping their edges.
    fn admit_current(&mut self, shape: &SharedShape) -> Result<ShapeReference, String> {
        let pointer = std::ptr::from_ref::<StoredShape>(shape).addr();
        if let Some((_, reference)) = self.admitted.get(&pointer) {
            return Ok(*reference);
        }
        let digest = shape.authority_digest(|shape| {
            shape.validate_spelling_graph()?;
            validate_canonical_nodes(&shape.spelling_graph)?;
            compact_shape_digest(shape)
        })?;
        let mut mapping = BTreeMap::new();
        let mut added = Vec::new();
        for (local, node) in shape.spelling_graph.iter().enumerate() {
            let global = match self.node_keys.get(&node.key) {
                Some(index) => *index,
                None => {
                    let index = ordinal(self.authority.nodes.len())?;
                    self.node_keys.insert(node.key.clone(), index);
                    // Reserve every node's identity before translating edges, including recursive forward edges.
                    self.authority.nodes.push(ShapeTextNode {
                        key: String::new(),
                        value: ShapeText::Unavailable,
                    });
                    added.push(index);
                    index
                }
            };
            mapping.insert(ordinal(local)?, global);
        }
        for (local, node) in shape.spelling_graph.iter().enumerate() {
            let global = mapped(ordinal(local)?, &mapping)?;
            let index = position(global, self.authority.nodes.len(), "interned node")?;
            if added.binary_search(&global).is_ok() {
                self.authority.nodes[index] = remap_node(node, &mapping)?;
            } else if !same_mapped_node(&self.authority.nodes[index], node, &mapping)? {
                return Err(
                    "INCAN-NATIVE-SHAPE-AUTHORITY: shape authority has conflicting facts for one node key; rebuild the native request".into(),
                );
            }
        }
        let root = self.admit_source_declaration(&shape.root, &mapping)?;
        let declarations = shape
            .declarations
            .iter()
            .map(|declaration| self.admit_source_declaration(declaration, &mapping))
            .collect::<Result<Vec<_>, _>>()?;
        let nodes = mapping.values().copied().collect::<Vec<_>>();
        let derive_declarations = !self.ambiguous_declarations
            && self
                .authority
                .derive_declarations(root)
                .is_ok_and(|derived| derived == declarations);
        let derive_nodes = self.authority.derive_nodes(root, &declarations)? == nodes;
        let selection = ShapeSelection {
            root,
            declarations: if derive_declarations { None } else { Some(declarations) },
            nodes: if derive_nodes { None } else { Some(nodes) },
            digest,
        };
        match self.selections.get(&digest) {
            Some(index) => {
                if self.authority.selections[position(*index, self.authority.selections.len(), "interned selection")?]
                    != selection
                {
                    return Err(
                        "INCAN-NATIVE-SHAPE-AUTHORITY: shape authority has contradictory compact selection facts; rebuild the native request".into(),
                    );
                }
            }
            None => {
                let index = ordinal(self.authority.selections.len())?;
                self.authority
                    .selection_index
                    .insert(digest, self.authority.selections.len());
                if derive_declarations {
                    self.derived_sources.insert(digest, shape.clone());
                }
                self.authority.selections.push(selection);
                self.selections.insert(digest, index);
            }
        };
        let reference = ShapeReference { digest };
        // This is a shared handle, retaining the pointer's allocation until the request builder is released.
        self.admitted.insert(pointer, (shape.clone(), reference));
        Ok(reference)
    }

    /// Recover exact source incidence only if later manual facts make selector derivation ambiguous.
    fn source_declarations(&self, shape: &StoredShape) -> Result<Vec<i64>, String> {
        let mapping = shape
            .spelling_graph
            .iter()
            .enumerate()
            .map(|(local, node)| {
                let global = self.node_keys.get(&node.key).copied().ok_or(
                    "INCAN-NATIVE-SHAPE-AUTHORITY: retained source node has no authority; rebuild the native request",
                )?;
                Ok((ordinal(local)?, global))
            })
            .collect::<Result<BTreeMap<_, _>, String>>()?;
        shape.declarations.iter().map(|source| {
            let declaration = remap_declaration(source.clone(), &mapping)?;
            self.declaration_buckets.get(&declaration.selector).into_iter().flatten().copied().find(|index| {
                usize::try_from(*index).ok().and_then(|index| self.authority.declarations.get(index)) == Some(&declaration)
            }).ok_or_else(|| "INCAN-NATIVE-SHAPE-AUTHORITY: retained source declaration has no authority; rebuild the native request".into())
        }).collect()
    }

    /// Inspect borrowed payloads before copying: only a newly admitted complete declaration gets another owner.
    fn admit_source_declaration(
        &mut self,
        source: &ShapeDeclaration,
        mapping: &BTreeMap<i64, i64>,
    ) -> Result<i64, String> {
        if let Some(bucket) = self.declaration_buckets.get(&source.selector) {
            for &index in bucket {
                let target = &self.authority.declarations
                    [position(index, self.authority.declarations.len(), "interned declaration")?];
                if same_mapped_declaration(target, source, mapping)? {
                    return Ok(index);
                }
            }
        }
        self.admit_declaration(remap_declaration(source.clone(), mapping)?)
    }

    /// Retain one declaration payload; selector buckets narrow complete-value comparisons without spelling text keys.
    fn admit_declaration(&mut self, declaration: ShapeDeclaration) -> Result<i64, String> {
        if let Some(bucket) = self.declaration_buckets.get(&declaration.selector) {
            for index in bucket.iter().copied() {
                if self.authority.declarations
                    [position(index, self.authority.declarations.len(), "interned declaration")?]
                    == declaration
                {
                    return Ok(index);
                }
            }
        }
        let index = ordinal(self.authority.declarations.len())?;
        let selector = declaration.selector.clone();
        self.authority.declarations.push(declaration);
        self.declaration_buckets
            .entry(selector.clone())
            .or_default()
            .push(index);
        if let Some(selector) = selector {
            if self.authority.declaration_selectors.contains_key(&selector) {
                self.authority.declaration_selectors.insert(selector, None);
                if !self.ambiguous_declarations {
                    self.ambiguous_declarations = true;
                    // Only accepted manual ambiguity needs explicit incidence; normal builders retain shared source
                    // handles.
                    let sources = std::mem::take(&mut self.derived_sources);
                    let mut fallbacks = sources
                        .iter()
                        .map(|(digest, shape)| Ok((*digest, self.source_declarations(shape)?)))
                        .collect::<Result<BTreeMap<_, _>, String>>()?;
                    for selection in &mut self.authority.selections {
                        if selection.declarations.is_none() {
                            selection.declarations = Some(fallbacks.remove(&selection.digest).ok_or(
                                "INCAN-NATIVE-SHAPE-AUTHORITY: derived closure has no exact fallback; rebuild the native request"
                            )?);
                        }
                    }
                }
            } else {
                self.authority.declaration_selectors.insert(selector, Some(index));
            }
        }
        Ok(index)
    }
}

/// A remap's lazily allocated shape capture or its immutable file authority during restoration.
#[derive(Clone)]
pub(crate) enum ShapeScope {
    /// Cloning a remap shares one request's producer, rather than copying the declaration graph.
    Capture(Arc<Mutex<ShapeAuthorityBuilder>>),
    /// An admitted file's immutable tables and selected-shape cache.
    Restore(Arc<ShapeAuthority>),
}

impl ShapeScope {
    /// Create a producer only when a shape-bearing target is actually captured.
    pub(crate) fn admit(scope: &mut Option<Self>, shape: &SharedShape) -> Result<ShapeReference, String> {
        let scope = scope.get_or_insert_with(|| Self::Capture(Arc::new(Mutex::new(ShapeAuthorityBuilder::default()))));
        match scope {
            Self::Capture(builder) => builder
                .lock()
                .map_err(|_| "INCAN-NATIVE-SHAPE-AUTHORITY: shape authority capture was interrupted; rebuild the native request")?
                .admit(shape),
            Self::Restore(_) => {
                Err("INCAN-NATIVE-SHAPE-AUTHORITY: shape authority cannot capture into an admitted file; rebuild the native request".into())
            }
        }
    }

    /// Transfer the single completed producer into its owning file after the last function has been captured.
    pub(crate) fn finish(scope: &mut Option<Self>) -> Result<Arc<ShapeAuthority>, String> {
        match scope.take() {
            None => Ok(Arc::new(ShapeAuthority::default())),
            Some(Self::Restore(authority)) => Ok(authority),
            Some(Self::Capture(builder)) => {
                let builder = Arc::try_unwrap(builder).map_err(|_| "INCAN-NATIVE-SHAPE-AUTHORITY: shape authority still has a capture borrower; finish the native request after its producers settle")?;
                let builder = builder
                    .into_inner()
                    .map_err(|_| "INCAN-NATIVE-SHAPE-AUTHORITY: shape authority capture was interrupted; rebuild the native request")?;
                Ok(Arc::new(builder.finish()?))
            }
        }
    }

    /// Resolve a shape only inside the admitted file scope that binds its semantic digest.
    pub(crate) fn restore(scope: &Option<Self>, reference: ShapeReference) -> Result<SharedShape, String> {
        match scope {
            Some(Self::Restore(authority)) => authority.restore(reference),
            _ => Err("INCAN-NATIVE-SHAPE-AUTHORITY: native product has no admitted shape authority; rebuild the native request".into()),
        }
    }
}

/// Fold canonical compact nodes and declaration fields into a digest without retaining serialized bytes or text.
fn compact_shape_digest(shape: &StoredShape) -> Result<[u8; 32], String> {
    let digest = postcard::to_io(shape, WireDigest::new(std::io::sink())).map_err(|why| why.to_string())?;
    Ok(digest.finish().1)
}

/// Require the producer's stable node ordering and bounded edges before it can enter any file authority.
fn validate_canonical_nodes(nodes: &[ShapeTextNode]) -> Result<(), String> {
    let mut previous: Option<&str> = None;
    for node in nodes {
        if node.key.is_empty() || previous.is_some_and(|key| key >= node.key.as_str()) {
            return Err(
                "INCAN-NATIVE-SHAPE-AUTHORITY: shape graph keys are not canonical; rebuild the native request".into(),
            );
        }
        previous = Some(&node.key);
        for edge in edges(&node.value) {
            position(*edge, nodes.len(), "canonical node edge")?;
        }
    }
    Ok(())
}

/// Borrow the exact graph edges without allocating a temporary list for scalar nodes.
pub(crate) fn edges(value: &ShapeText) -> &[i64] {
    match value {
        ShapeText::Text(_) | ShapeText::Unavailable => &[],
        ShapeText::Sequence(_, _, _, children) | ShapeText::Union(children) => children,
        ShapeText::Nominal(child) => std::slice::from_ref(child),
    }
}

/// Copy one newly unique compact node while translating every edge through the owning graph's mapping.
fn remap_node(node: &ShapeTextNode, mapping: &BTreeMap<i64, i64>) -> Result<ShapeTextNode, String> {
    let children = |values: &[i64]| {
        values
            .iter()
            .map(|index| mapped(*index, mapping))
            .collect::<Result<Vec<_>, _>>()
    };
    let value = match &node.value {
        ShapeText::Text(text) => ShapeText::Text(text.clone()),
        ShapeText::Sequence(open, separator, close, values) => {
            ShapeText::Sequence(open.clone(), separator.clone(), close.clone(), children(values)?)
        }
        ShapeText::Nominal(child) => ShapeText::Nominal(mapped(*child, mapping)?),
        ShapeText::Union(values) => ShapeText::Union(children(values)?),
        ShapeText::Unavailable => ShapeText::Unavailable,
    };
    Ok(ShapeTextNode {
        key: node.key.clone(),
        value,
    })
}

/// Move a captured declaration and translate its optional spelling root, preserving every other fact.
fn remap_declaration(
    mut declaration: ShapeDeclaration,
    mapping: &BTreeMap<i64, i64>,
) -> Result<ShapeDeclaration, String> {
    remap_spelling(&mut declaration, mapping)?;
    Ok(declaration)
}

/// Translate a declaration root only through a validated local-to-owner mapping.
fn remap_spelling(declaration: &mut ShapeDeclaration, mapping: &BTreeMap<i64, i64>) -> Result<(), String> {
    declaration.spelling = declaration.spelling.map(|root| mapped(root, mapping)).transpose()?;
    Ok(())
}

/// Refuse a missing edge rather than inventing a graph node or consulting another file's authority.
fn mapped(index: i64, mapping: &BTreeMap<i64, i64>) -> Result<i64, String> {
    mapping.get(&index).copied().ok_or_else(|| {
        "INCAN-NATIVE-SHAPE-AUTHORITY: shape graph edge has no local authority; rebuild the native request".into()
    })
}

/// Refuse a negative or overflowing file-local ordinal before selecting a payload.
fn position(index: i64, length: usize, label: &str) -> Result<usize, String> {
    let position = usize::try_from(index).map_err(|_| {
        format!(
            "INCAN-NATIVE-SHAPE-AUTHORITY: shape authority {label} has an invalid ordinal; rebuild the native request"
        )
    })?;
    if position >= length {
        return Err(format!(
            "INCAN-NATIVE-SHAPE-AUTHORITY: shape authority {label} is outside its table; rebuild the native request"
        ));
    }
    Ok(position)
}

/// Convert a new table position without truncating its host address.
fn ordinal(index: usize) -> Result<i64, String> {
    i64::try_from(index).map_err(|_| {
        "INCAN-NATIVE-SHAPE-AUTHORITY: shape authority exceeds its ordinal address; split the native request".into()
    })
}

/// Compare normalized graph facts by borrowed fragments, copying only an actually new authority payload.
fn same_mapped_node(
    target: &ShapeTextNode,
    source: &ShapeTextNode,
    mapping: &BTreeMap<i64, i64>,
) -> Result<bool, String> {
    if target.key != source.key {
        return Ok(false);
    }
    let same = match (&target.value, &source.value) {
        (ShapeText::Text(left), ShapeText::Text(right)) => left == right,
        (ShapeText::Sequence(lp, ls, le, lc), ShapeText::Sequence(rp, rs, re, rc)) => {
            lp == rp && ls == rs && le == re && same_mapped_edges(lc, rc, mapping)?
        }
        (ShapeText::Nominal(left), ShapeText::Nominal(right)) => *left == mapped(*right, mapping)?,
        (ShapeText::Union(left), ShapeText::Union(right)) => same_mapped_edges(left, right, mapping)?,
        (ShapeText::Unavailable, ShapeText::Unavailable) => true,
        _ => false,
    };
    Ok(same)
}

/// Stream short ordinal comparisons without allocating a temporary normalized edge vector.
fn same_mapped_edges(target: &[i64], source: &[i64], mapping: &BTreeMap<i64, i64>) -> Result<bool, String> {
    if target.len() != source.len() {
        return Ok(false);
    }
    for (left, right) in target.iter().zip(source) {
        if *left != mapped(*right, mapping)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Compare each immutable declaration fact under the source graph's ordinal substitution without a deep copy.
fn same_mapped_declaration(
    target: &ShapeDeclaration,
    source: &ShapeDeclaration,
    mapping: &BTreeMap<i64, i64>,
) -> Result<bool, String> {
    Ok(target.name == source.name
        && target.identity == source.identity
        && target.renamed_from == source.renamed_from
        && target.renamed_from_lifecycle == source.renamed_from_lifecycle
        && target.selector == source.selector
        && target.spelling == source.spelling.map(|root| mapped(root, mapping)).transpose()?
        && target.fields == source.fields
        && target.variants == source.variants
        && target.identity_absence == source.identity_absence
        && target.reaches == source.reaches)
}
