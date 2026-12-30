//! Emit demand-selected ShapeInfo tables as statics over the checked primitive layouts.

use std::collections::BTreeMap;

use incan_lang::lang::types::collections::{self, CollectionTypeId};
use incan_mir_plan_native::{
    EnumDeclaration, ModelDeclaration, Plan, PlanType, ShapeDeclaration, ShapeVariant, SharedShape, StoredShape,
};
use rustc_ast as ast;
use rustc_span::Span;
use thin_vec::{ThinVec, thin_vec};

use crate::ast_build::{RUST_CLONE_SYMBOL, RUST_OPTION_SOME_SYMBOL, expression, ident, local};
use crate::error::PlanError;
use crate::field_metadata::{
    accessor_item, call, entry, extra_metadata, frozen_bytes, frozen_list, frozen_text, frozen_text_list,
    lifecycle_carrier, optional_lifecycle, optional_text, record,
};

#[path = "shape_text.rs"]
mod shape_text;

/// Verify a generated name and checked result layout before declaring an effect-free accessor.
pub fn result(
    layouts: (&[ModelDeclaration], &[EnumDeclaration]),
    name: &str,
    carrier: i64,
) -> Result<PlanType, PlanError> {
    let layouts = ShapeLayouts::check(layouts, name, carrier)?;
    Ok(PlanType::Model(carrier, layouts.shape.name.clone()))
}

/// The unit-wide immutable declaration owners and the root selected by each generated accessor.
pub(super) struct ShapeItems<'a> {
    selected: BTreeMap<&'a str, (i64, &'a SharedShape)>,
    roots: BTreeMap<(i64, &'a str), usize>,
    groups: BTreeMap<i64, HeaderGroup<'a>>,
    field_sources: BTreeMap<FieldKey<'a>, Vec<(i64, usize)>>,
}

/// A short lookup key narrows candidates; complete field facts must still agree before a view shares storage.
type FieldKey<'a> = (&'a str, &'a [i64], i64, &'a str);

/// One declaration's checked source owner; spelling roots remain local to that owner.
struct Header<'a> {
    owner: &'a StoredShape,
    declaration: &'a ShapeDeclaration,
}

/// A flat declaration graph for one exact native ShapeInfo carrier.
struct HeaderGroup<'a> {
    layouts: ShapeLayouts<'a>,
    identities: BTreeMap<(bool, &'a str), usize>,
    headers: Vec<Header<'a>>,
}

impl<'a> HeaderGroup<'a> {
    /// Intern verified headers by persistent or structural identity, comparing all facts before reusing storage.
    fn register(
        &mut self,
        text: &shape_text::TextItems<'a>,
        owner: &'a StoredShape,
        declaration: &'a ShapeDeclaration,
    ) -> Result<usize, PlanError> {
        let identity = text
            .declaration_key(owner, declaration)?
            .map(|(key, selector)| (selector, key));
        let previous = match identity {
            Some(identity) => self.identities.get(&identity).copied(),
            None => self
                .headers
                .iter()
                .position(|header| same_declaration(header.declaration, declaration)),
        };
        if let Some(index) = previous {
            let header = &self.headers[index];
            if !same_declaration(header.declaration, declaration)
                || !text.same_spelling(header.owner, header.declaration.spelling, owner, declaration.spelling)?
            {
                return Err(refused(&declaration.name, "conflicting checked shape headers"));
            }
            return Ok(index);
        }
        let index = self.headers.len();
        if let Some(identity) = identity {
            self.identities.insert(identity, index);
        }
        self.headers.push(Header { owner, declaration });
        Ok(index)
    }

    /// Emit one flat header list and only direct edges, refusing selectors missing from this carrier's graph.
    fn emit(
        &self,
        carrier: i64,
        text: &shape_text::TextItems<'a>,
        span: Span,
        items: &mut Vec<Box<ast::Item>>,
    ) -> Result<(), PlanError> {
        let selectors: BTreeMap<_, _> = self
            .headers
            .iter()
            .enumerate()
            .filter_map(|(index, header)| header.declaration.selector.as_deref().map(|selector| (selector, index)))
            .collect();
        let mut headers = ThinVec::new();
        let mut edges = ThinVec::new();
        for header in &self.headers {
            let shape = header.declaration;
            headers.push(self.layouts.declaration(
                shape,
                ThinVec::new(),
                self.layouts.fields(&shape.fields, span),
                self.layouts.variants(&shape.variants, span),
                text.spelling(header.owner, shape.spelling, span)?,
                span,
            ));
            let mut children = ThinVec::new();
            for selector in &shape.reaches {
                let index = selectors
                    .get(selector.as_str())
                    .ok_or_else(|| refused(selector, "missing reached shape selector"))?;
                children.push(crate::field_metadata::integer(
                    i64::try_from(*index).map_err(|_| refused(selector, "shape header limit"))?,
                    span,
                ));
            }
            edges.push(frozen_list(children, span));
        }
        let ty = PlanType::Model(carrier, self.layouts.shape.name.clone());
        items.push(static_shape(
            &header_name(carrier),
            &shape_text::list(ty),
            frozen_list(headers, span),
            span,
        ));
        items.push(static_shape(
            &edge_name(carrier),
            &shape_text::list(shape_text::list(PlanType::Int)),
            frozen_list(edges, span),
            span,
        ));
        Ok(())
    }
}

impl<'a> ShapeItems<'a> {
    /// Collect every selected declaration before emission so no transitive closure duplicates native headers.
    pub(super) fn new(
        plan: &'a Plan,
        uses: &'a [(String, i64, SharedShape)],
        span: Span,
        items: &mut Vec<Box<ast::Item>>,
    ) -> Result<Self, PlanError> {
        let text = shape_text::TextItems::collect(uses)?;
        text.emit(plan, span, items)?;
        let mut groups = BTreeMap::new();
        let mut roots = BTreeMap::new();
        for (name, carrier, data) in uses {
            if !groups.contains_key(carrier) {
                let layouts = ShapeLayouts::check((&plan.models, &plan.enums), name, *carrier)?;
                closure_factory(plan, *carrier, &layouts.shape.name)?;
                groups.insert(
                    *carrier,
                    HeaderGroup {
                        layouts,
                        identities: BTreeMap::new(),
                        headers: Vec::new(),
                    },
                );
            }
            let group = groups
                .get_mut(carrier)
                .ok_or_else(|| refused(name, "missing shape carrier group"))?;
            let root = group.register(&text, data, &data.root)?;
            roots.insert((*carrier, name.as_str()), root);
            for declaration in &data.declarations {
                group.register(&text, data, declaration)?;
            }
        }
        let mut field_sources: BTreeMap<FieldKey<'a>, Vec<(i64, usize)>> = BTreeMap::new();
        for (&carrier, group) in &groups {
            group.emit(carrier, &text, span, items)?;
            for (index, header) in group.headers.iter().enumerate() {
                for field in &header.declaration.fields {
                    field_sources
                        .entry(field_key(&group.layouts.field.name, field))
                        .or_default()
                        .push((carrier, index));
                }
            }
        }
        Ok(Self {
            selected: BTreeMap::new(),
            roots,
            groups,
            field_sources,
        })
    }

    /// Reuse an already selected header's field records after authenticating the complete public view, in its order.
    ///
    /// Only short position indices are emitted. The runtime view copies frozen handles once, without forcing a
    /// ShapeInfo closure or selecting a shape for an ordinary field-only consumer.
    pub(super) fn field_view(
        &self,
        plan: &Plan,
        model: &ModelDeclaration,
        info: i64,
        name: &str,
        output: &PlanType,
        span: Span,
        items: &mut Vec<Box<ast::Item>>,
    ) -> Result<bool, PlanError> {
        let metadata = model_at(&plan.models, info).ok_or_else(|| refused(name, "missing field metadata carrier"))?;
        let fields = model
            .reflection_metadata
            .as_deref()
            .ok_or_else(|| refused(name, "missing public field facts"))?;
        let Some(first) = fields.first() else {
            return Ok(false);
        };
        let Some(candidates) = self.field_sources.get(&field_key(&metadata.name, first)) else {
            return Ok(false);
        };
        for &(carrier, index) in candidates {
            let group = self
                .groups
                .get(&carrier)
                .ok_or_else(|| refused(name, "missing shared field owner"))?;
            let shared = &group.headers[index].declaration.fields;
            let Some(indices) = field_indices(fields, shared)? else {
                continue;
            };
            field_factory(plan, info, output)?;
            let positions = format!("{name}_positions");
            let storage = format!("{name}_view");
            let thunk = format!("{name}_initialize");
            items.push(static_shape(
                &positions,
                &shape_text::list(PlanType::Int),
                frozen_list(
                    indices
                        .into_iter()
                        .map(|index| crate::field_metadata::integer(index, span))
                        .collect(),
                    span,
                ),
                span,
            ));
            let table = expression(
                ast::ExprKind::AddrOf(
                    ast::BorrowKind::Ref,
                    ast::Mutability::Not,
                    local(&header_name(carrier), span),
                ),
                span,
            );
            let header = call(
                &["core", "ops", "Index", "index"],
                thin_vec![
                    table,
                    crate::field_metadata::integer(
                        i64::try_from(index).map_err(|_| refused(name, "shape header limit"))?,
                        span
                    )
                ],
                span,
            );
            let fields = expression(ast::ExprKind::Field(header, ident("fields", span)), span);
            let value = expression(
                ast::ExprKind::Call(
                    local(&field_factory_name(info), span),
                    thin_vec![fields, local(&positions, span)],
                ),
                span,
            );
            items.push(accessor_item(&thunk, output, value, span));
            items.push(shape_text::lazy_static(&storage, &thunk, output, span));
            let reference = expression(
                ast::ExprKind::AddrOf(ast::BorrowKind::Ref, ast::Mutability::Not, local(&storage, span)),
                span,
            );
            let forced = call(&["std", "sync", "LazyLock", "force"], thin_vec![reference], span);
            let value = call(&["core", "clone", RUST_CLONE_SYMBOL, "clone"], thin_vec![forced], span);
            items.push(accessor_item(name, output, value, span));
            return Ok(true);
        }
        Ok(false)
    }

    /// Cache each requested public closure once at runtime; repeated reads clone only its immutable handles.
    pub(super) fn insert(
        &mut self,
        plan: &'a Plan,
        name: &'a str,
        carrier: i64,
        data: &'a SharedShape,
        span: Span,
        items: &mut Vec<Box<ast::Item>>,
    ) -> Result<(), PlanError> {
        if let Some((previous_carrier, previous_data)) = self.selected.insert(name, (carrier, data)) {
            if previous_carrier != carrier || previous_data != data {
                return Err(refused(name, "conflicting checked shape tables for the same member"));
            }
            return Ok(());
        }
        let layouts = ShapeLayouts::check((&plan.models, &plan.enums), name, carrier)?;
        let ty = PlanType::Model(carrier, layouts.shape.name.clone());
        let index = *self
            .roots
            .get(&(carrier, name))
            .ok_or_else(|| refused(name, "missing requested shape root"))?;
        let index = i64::try_from(index).map_err(|_| refused(name, "shape root limit"))?;
        let storage = format!("{name}_data");
        let thunk = format!("{name}_initialize");
        let value = expression(
            ast::ExprKind::Call(
                local(&factory_name(carrier), span),
                thin_vec![
                    local(&header_name(carrier), span),
                    local(&edge_name(carrier), span),
                    crate::field_metadata::integer(index, span),
                ],
            ),
            span,
        );
        items.push(accessor_item(&thunk, &ty, value, span));
        items.push(shape_text::lazy_static(&storage, &thunk, &ty, span));
        let shared = expression(
            ast::ExprKind::AddrOf(ast::BorrowKind::Ref, ast::Mutability::Not, local(&storage, span)),
            span,
        );
        let forced = call(&["std", "sync", "LazyLock", "force"], thin_vec![shared], span);
        let value = call(&["core", "clone", RUST_CLONE_SYMBOL, "clone"], thin_vec![forced], span);
        items.push(accessor_item(name, &ty, value, span));
        Ok(())
    }
}

/// Index the small identity facts without copying metadata payloads or treating the key as equality authority.
fn field_key<'a>(carrier: &'a str, field: &'a incan_mir_plan_native::FieldMetadata) -> FieldKey<'a> {
    (carrier, &field.record_identity, field.position, &field.name)
}

/// Match a declaration-ordered public subset against the checked identity-ordered stored fields.
fn field_indices(
    fields: &[incan_mir_plan_native::FieldMetadata],
    shared: &[incan_mir_plan_native::FieldMetadata],
) -> Result<Option<Vec<i64>>, PlanError> {
    let mut indices = Vec::with_capacity(fields.len());
    for field in fields {
        let Ok(index) = shared.binary_search_by(|candidate| candidate.record_identity.cmp(&field.record_identity))
        else {
            return Ok(None);
        };
        if shared[index] != *field {
            return Ok(None);
        }
        indices.push(i64::try_from(index).map_err(|_| refused(&field.name, "shape field limit"))?);
    }
    Ok(Some(indices))
}

/// Name the ordinary planned field-only facade forwarder for the exact FieldInfo carrier.
fn field_factory_name(carrier: i64) -> String {
    format!("__incan_shape_field_view_{carrier}")
}

/// Authenticate the two-argument field-view helper only when an ordinary accessor can reuse selected shape fields.
fn field_factory(plan: &Plan, carrier: i64, output: &PlanType) -> Result<(), PlanError> {
    let name = field_factory_name(carrier);
    let parameters = [output.clone(), shape_text::list(PlanType::Int)];
    let mut selected = plan.functions.iter().filter(|function| function.name == name);
    let function = selected
        .next()
        .ok_or_else(|| refused(&name, "missing shape field-view helper"))?;
    if selected.next().is_some()
        || &function.return_type != output
        || !function
            .parameters
            .iter()
            .map(|parameter| &parameter.ty)
            .eq(parameters.iter())
    {
        return Err(refused(&name, "invalid shape field-view helper signature"));
    }
    Ok(())
}

/// Name the retained ordinary planned forwarder for this exact native model carrier.
fn factory_name(carrier: i64) -> String {
    format!("__incan_shape_from_graph_{carrier}")
}

/// Name the unit's sole immutable declaration table for this native carrier.
fn header_name(carrier: i64) -> String {
    format!("__incan_shape_headers_{carrier}")
}

/// Name the direct adjacency table, whose size follows source dependencies rather than transitive closure incidence.
fn edge_name(carrier: i64) -> String {
    format!("__incan_shape_edges_{carrier}")
}

/// Require the compiler-retained local factory to match the exact linked carrier and frozen graph ABI.
fn closure_factory(plan: &Plan, carrier: i64, name: &str) -> Result<(), PlanError> {
    let helper = factory_name(carrier);
    let ty = PlanType::Model(carrier, name.into());
    let parameters = [
        shape_text::list(ty.clone()),
        shape_text::list(shape_text::list(PlanType::Int)),
        PlanType::Int,
    ];
    let mut selected = plan.functions.iter().filter(|function| function.name == helper);
    let function = selected
        .next()
        .ok_or_else(|| refused(&helper, "missing shape closure factory"))?;
    if selected.next().is_some()
        || function.return_type != ty
        || !function
            .parameters
            .iter()
            .map(|parameter| &parameter.ty)
            .eq(parameters.iter())
    {
        return Err(refused(&helper, "invalid shape closure factory signature"));
    }
    Ok(())
}

/// Require every declaration fact to agree before sharing storage, comparing spelling roots separately by global
/// identity.
fn same_declaration(left: &ShapeDeclaration, right: &ShapeDeclaration) -> bool {
    left.name == right.name
        && left.identity == right.identity
        && left.renamed_from == right.renamed_from
        && left.renamed_from_lifecycle == right.renamed_from_lifecycle
        && left.selector == right.selector
        && left.fields == right.fields
        && left.variants == right.variants
        && left.identity_absence == right.identity_absence
        && left.reaches == right.reaches
}

/// The linked Incan carrier layouts, followed through their checked fields.
struct ShapeLayouts<'a> {
    shape: &'a ModelDeclaration,
    field: &'a ModelDeclaration,
    variant: &'a ModelDeclaration,
    lifecycle: &'a str,
}

impl<'a> ShapeLayouts<'a> {
    /// Resolve FieldInfo and VariantInfo through ShapeInfo's typed fields and check the self-recursive layout.
    fn check(
        (models, enums): (&'a [ModelDeclaration], &'a [EnumDeclaration]),
        name: &str,
        carrier: i64,
    ) -> Result<Self, PlanError> {
        let invalid = || refused(name, "unsupported stored shape carrier");
        let suffix = name
            .strip_prefix(incan_lang::lang::stdlib::STORED_SHAPE_ACCESSOR_PREFIX)
            .ok_or_else(invalid)?;
        if suffix.len() != 64 || !suffix.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(invalid());
        }
        let shape = model_at(models, carrier).ok_or_else(invalid)?;
        let field = list_model(models, shape, "fields")
            .filter(|layout| layout.field_metadata_carrier)
            .ok_or_else(invalid)?;
        let variant = list_model(models, shape, "variants").ok_or_else(invalid)?;
        if !list_model(models, variant, "fields").is_some_and(|layout| std::ptr::eq(layout, field))
            || !list_model(models, shape, "declarations").is_some_and(|layout| std::ptr::eq(layout, shape))
        {
            return Err(invalid());
        }
        Ok(Self {
            shape,
            field,
            variant,
            lifecycle: lifecycle_carrier((models, enums), field)?,
        })
    }

    /// Initialize the checked layout in a static context, with shared storage for every frozen list.
    fn declaration(
        &self,
        shape: &ShapeDeclaration,
        declarations: ThinVec<Box<ast::Expr>>,
        fields: Box<ast::Expr>,
        variants: Box<ast::Expr>,
        spelling: Box<ast::Expr>,
        span: Span,
    ) -> Box<ast::Expr> {
        let identity = shape.identity.as_ref().map_or_else(
            || optional_text(&None, span),
            |bytes| {
                call(
                    &["core", "option", "Option", RUST_OPTION_SOME_SYMBOL],
                    thin_vec![frozen_bytes(bytes, span)],
                    span,
                )
            },
        );
        record(
            &self.shape.name,
            [
                ("name", frozen_text(&shape.name, span)),
                ("identity", identity),
                ("renamed_from", frozen_text_list(&shape.renamed_from, span)),
                (
                    "renamed_from_lifecycle",
                    optional_lifecycle(&shape.renamed_from_lifecycle, self.lifecycle, span),
                ),
                ("selector", optional_text(&shape.selector, span)),
                ("spelling", spelling),
                ("fields", fields),
                ("variants", variants),
                ("declarations", frozen_list(declarations, span)),
                ("identity_absence", optional_text(&shape.identity_absence, span)),
            ],
            span,
        )
    }

    /// Emit the variant's immutable metadata, preserving the positional payload layout.
    fn variant(&self, variant: &ShapeVariant, span: Span) -> Box<ast::Expr> {
        record(
            &self.variant.name,
            [
                ("name", frozen_text(&variant.name, span)),
                ("identity", frozen_bytes(&variant.identity, span)),
                ("description", optional_text(&None, span)),
                ("fields", self.fields(&variant.fields, span)),
                ("extra", extra_metadata(None, span)),
                ("renamed_from", frozen_text_list(&variant.renamed_from, span)),
                (
                    "renamed_from_lifecycle",
                    optional_lifecycle(&variant.renamed_from_lifecycle, self.lifecycle, span),
                ),
            ],
            span,
        )
    }

    /// Keep a declaration's variant records in one immutable list that every selected root can share.
    fn variants(&self, variants: &[ShapeVariant], span: Span) -> Box<ast::Expr> {
        frozen_list(
            variants.iter().map(|variant| self.variant(variant, span)).collect(),
            span,
        )
    }

    /// Share the same FieldInfo materializer as public field reflection.
    fn fields(&self, fields: &[incan_mir_plan_native::FieldMetadata], span: Span) -> Box<ast::Expr> {
        frozen_list(
            fields
                .iter()
                .map(|field| entry(field, &self.field.name, self.lifecycle, span))
                .collect(),
            span,
        )
    }
}

/// Follow a checked FrozenList model element to its exact planned layout.
fn list_model<'a>(
    models: &'a [ModelDeclaration],
    owner: &ModelDeclaration,
    field: &str,
) -> Option<&'a ModelDeclaration> {
    let PlanType::FrozenCollection(kind, elements) = field_type(owner, field)? else {
        return None;
    };
    let [PlanType::Model(carrier, name)] = elements.as_slice() else {
        return None;
    };
    (collections::from_str(kind) == Some(CollectionTypeId::FrozenList))
        .then(|| model_at(models, *carrier))
        .flatten()
        .filter(|model| &model.name == name)
}

/// Resolve one exact plan model slot.
fn model_at(models: &[ModelDeclaration], index: i64) -> Option<&ModelDeclaration> {
    models.get(usize::try_from(index).ok()?)
}

/// Borrow the exact declared field type so shared static storage uses the carrier's checked list layout.
fn field_type<'a>(model: &'a ModelDeclaration, field: &str) -> Option<&'a PlanType> {
    model
        .fields
        .iter()
        .find(|slot| slot.name == field)
        .map(|field| &field.ty)
}

/// Give the initializer static lifetime. Accessors only clone the top-level immutable handles.
fn static_shape(name: &str, ty: &PlanType, value: Box<ast::Expr>, span: Span) -> Box<ast::Item> {
    crate::declarations::item(
        ast::ItemKind::Static(Box::new(ast::StaticItem {
            ident: ident(name, span),
            ty: crate::declarations::ty(ty, span),
            safety: ast::Safety::Default,
            mutability: ast::Mutability::Not,
            expr: Some(value),
            define_opaque: None,
            eii_impls: ThinVec::new(),
        })),
        span,
    )
}

/// Report invalid shape evidence as a native plan error.
fn refused(name: &str, reason: &str) -> PlanError {
    PlanError::Invalid {
        function: name.into(),
        reason: reason.into(),
    }
}
