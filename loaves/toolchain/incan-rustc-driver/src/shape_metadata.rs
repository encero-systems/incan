//! Emit demand-selected ShapeInfo tables as statics over the checked primitive layouts.

use std::collections::BTreeMap;

use incan_lang::lang::types::collections::{self, CollectionTypeId};
use incan_mir_plan_native::{
    EnumDeclaration, ModelDeclaration, Plan, PlanType, ShapeDeclaration, ShapeVariant, SharedShape,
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

/// Verify a generated name and checked result layout before declaring an effect-free accessor.
pub fn result(
    layouts: (&[ModelDeclaration], &[EnumDeclaration]),
    name: &str,
    carrier: i64,
) -> Result<PlanType, PlanError> {
    let layouts = ShapeLayouts::check(layouts, name, carrier)?;
    Ok(PlanType::Model(carrier, layouts.shape.name.clone()))
}

/// The immutable shape accessors already emitted while visiting the metadata calls of this plan.
#[derive(Default)]
pub(super) struct ShapeItems<'a> {
    selected: BTreeMap<&'a str, (i64, &'a SharedShape)>,
}

impl<'a> ShapeItems<'a> {
    /// Emit one accessor per exact checked closed type, even when several functions reach it.
    pub(super) fn insert(
        &mut self,
        plan: &Plan,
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
        let storage = format!("{name}_data");
        let declarations = data
            .declarations
            .iter()
            .map(|shape| layouts.declaration(shape, ThinVec::new(), span))
            .collect();
        let data = layouts.declaration(&data.root, declarations, span);
        items.push(static_shape(&storage, &ty, data, span));
        let shared = expression(
            ast::ExprKind::AddrOf(ast::BorrowKind::Ref, ast::Mutability::Not, local(&storage, span)),
            span,
        );
        let value = call(&["core", "clone", RUST_CLONE_SYMBOL, "clone"], thin_vec![shared], span);
        items.push(accessor_item(name, &ty, value, span));
        Ok(())
    }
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
        span: Span,
    ) -> Box<ast::Expr> {
        let fields = self.fields(&shape.fields, span);
        let variants = shape
            .variants
            .iter()
            .map(|variant| self.variant(variant, span))
            .collect();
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
                ("spelling", optional_text(&shape.spelling, span)),
                ("fields", fields),
                ("variants", frozen_list(variants, span)),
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
    let PlanType::FrozenCollection(kind, elements) = &owner.fields.iter().find(|slot| slot.name == field)?.ty else {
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
