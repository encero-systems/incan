//! Immutable compiler-generated field metadata, constructed from the Incan plan's checked declaration facts.

use crate::ast_build::{
    RUST_OPTION_NONE_SYMBOL, RUST_OPTION_SOME_SYMBOL, block, expression, expression_statement, global_path, ident,
    local,
};
use crate::error::PlanError;
use crate::native_declarations::DeclarationInputs;
use crate::plan::{Carrier, EnumDeclaration, FieldLifecycle, FieldMetadata, ModelDeclaration, Plan, PlanType};
use incan_lang::lang::conventions::STORED_IDENTITY_ABSENCE;
use incan_lang::lang::types::collections::{self, CollectionTypeId};
use incan_mir_plan_native::SharedShape;
use rustc_ast as ast;
use rustc_span::{Span, Symbol};
use std::collections::BTreeSet;
use thin_vec::{ThinVec, thin_vec};

/// Select the metadata accessor name from the model's declared native identity.
pub(crate) fn name_at(models: &[ModelDeclaration], owner: i64) -> Result<String, PlanError> {
    let model = usize::try_from(owner)
        .ok()
        .and_then(|index| models.get(index))
        .ok_or_else(|| PlanError::UnknownCallee(format!("field metadata owner {owner}")))?;
    Ok(accessor_name(model))
}

/// Keep the same accessor identity when unrelated model layouts change placement.
fn accessor_name(model: &ModelDeclaration) -> String {
    format!("__incan_field_metadata_{}", hex::encode(model.name.as_bytes()))
}

/// Validate the source declaration and the checked Incan metadata role before generating any accessor.
pub fn result(models: &[crate::plan::ModelDeclaration], owner: i64, info: i64) -> Result<PlanType, PlanError> {
    let refused = || PlanError::Invalid {
        function: format!("__incan_field_metadata_{owner}"),
        reason: "unsupported field metadata declaration or checked result identity".into(),
    };
    let model = usize::try_from(owner)
        .ok()
        .and_then(|index| models.get(index))
        .ok_or_else(refused)?;
    let fields = model.reflection_metadata.as_ref().ok_or_else(refused)?;
    let metadata = usize::try_from(info)
        .ok()
        .and_then(|index| models.get(index))
        .ok_or_else(refused)?;
    if (model.library_item.is_empty() && !model.derives.iter().any(|derive| derive == "FieldInfo"))
        || !metadata.field_metadata_carrier
        || fields
            .iter()
            .any(|field| !model.fields.iter().any(|slot| slot.name == field.name))
    {
        return Err(refused());
    }
    Ok(PlanType::FrozenCollection(
        collections::as_str(CollectionTypeId::FrozenList).into(),
        vec![PlanType::Model(info, metadata.name.clone())],
    ))
}

/// Inject each selected metadata accessor and its immutable static records once, retaining native const evaluation.
/// The plan owns the nominal layouts; the declaration view owns the callables, whose bodies may be held elsewhere.
pub(crate) fn items(
    plan: &Plan,
    declarations: &DeclarationInputs<'_>,
    uses: &[(i64, i64)],
    shape_uses: &[(String, i64, SharedShape)],
    span: Span,
) -> Result<Vec<Box<ast::Item>>, PlanError> {
    let mut seen = BTreeSet::new();
    let mut items = Vec::new();
    let mut shapes = crate::shape_metadata::ShapeItems::new(plan, declarations, shape_uses, span, &mut items)?;
    for (name, carrier, shape) in shape_uses {
        shapes.insert(plan, name, *carrier, shape, span, &mut items)?;
    }
    for &(owner, info) in uses {
        let output = result(&plan.models, owner, info)?;
        if !seen.insert(owner) {
            continue;
        }
        let index =
            usize::try_from(owner).map_err(|_| PlanError::UnknownCallee(format!("field metadata owner {owner}")))?;
        let info_index =
            usize::try_from(info).map_err(|_| PlanError::UnknownCallee(format!("field metadata owner {info}")))?;
        let model = &plan.models[index];
        if shapes.field_view(
            (plan, declarations),
            model,
            info,
            &accessor_name(model),
            &output,
            span,
            &mut items,
        )? {
            continue;
        }
        let lifecycle = lifecycle_carrier((&plan.models, &plan.enums), &plan.models[info_index])?;
        items.push(storage(model, info, &plan.models[info_index], lifecycle, span));
        items.push(accessor(model, &output, span));
    }
    Ok(items)
}

/// Declare a zero-input accessor; the source receiver has already been evaluated by Body IR and is never consumed.
fn accessor(model: &ModelDeclaration, output: &PlanType, span: Span) -> Box<ast::Item> {
    let value = call(
        &[
            "incan_std_primitives",
            "frozen",
            collections::as_str(CollectionTypeId::FrozenList),
            "new",
        ],
        thin_vec![local(&storage_name(model), span)],
        span,
    );
    accessor_item(&accessor_name(model), output, value, span)
}

/// Name the private static slice independently from its accessor's function identity.
fn storage_name(model: &ModelDeclaration) -> String {
    format!("__incan_field_records_{}", hex::encode(model.name.as_bytes()))
}

/// Construct the records in an explicit static initializer; const-function calls do not promote runtime temporaries.
fn storage(
    model: &ModelDeclaration,
    info: i64,
    metadata: &ModelDeclaration,
    lifecycle: &str,
    span: Span,
) -> Box<ast::Item> {
    let entries = model
        .reflection_metadata
        .as_ref()
        .into_iter()
        .flatten()
        .map(|field| entry(field, &metadata.name, lifecycle, span))
        .collect();
    let array = expression(ast::ExprKind::Array(entries), span);
    let slice = expression(
        ast::ExprKind::AddrOf(ast::BorrowKind::Ref, ast::Mutability::Not, array),
        span,
    );
    let element = crate::declarations::ty(&PlanType::Model(info, metadata.name.clone()), span);
    let ty = Box::new(ast::Ty {
        id: ast::DUMMY_NODE_ID,
        kind: ast::TyKind::Ref(
            None,
            ast::MutTy {
                ty: Box::new(ast::Ty {
                    id: ast::DUMMY_NODE_ID,
                    kind: ast::TyKind::Slice(element),
                    span,
                    tokens: None,
                }),
                mutbl: ast::Mutability::Not,
            },
        ),
        span,
        tokens: None,
    });
    crate::declarations::item(
        ast::ItemKind::Static(Box::new(ast::StaticItem {
            ident: ident(&storage_name(model), span),
            ty,
            safety: ast::Safety::Default,
            mutability: ast::Mutability::Not,
            expr: Some(slice),
            define_opaque: None,
            eii_impls: ThinVec::new(),
        })),
        span,
    )
}

/// Declare a zero-input native accessor with its exact checked result type.
pub(crate) fn accessor_item(name: &str, output: &PlanType, value: Box<ast::Expr>, span: Span) -> Box<ast::Item> {
    crate::declarations::item(
        ast::ItemKind::Fn(Box::new(ast::Fn {
            defaultness: ast::Defaultness::Implicit,
            ident: ident(name, span),
            generics: ast::Generics::default(),
            sig: ast::FnSig {
                header: ast::FnHeader::default(),
                decl: Box::new(ast::FnDecl {
                    inputs: ThinVec::new(),
                    output: ast::FnRetTy::Ty(crate::declarations::ty(output, span)),
                }),
                span,
            },
            contract: None,
            define_opaque: None,
            body: Some(block(thin_vec![expression_statement(value, span)], span)),
            eii_impls: ThinVec::new(),
        })),
        span,
    )
}

/// Initialize the Incan-declared record; native type checking verifies these facts against its actual field layout.
pub(super) fn entry(field: &FieldMetadata, carrier: &str, lifecycle: &str, span: Span) -> Box<ast::Expr> {
    let values = [
        ("name", frozen_text(&field.name, span)),
        ("identity", frozen_bytes(&field.record_identity, span)),
        ("canonical", boolean(field.record_canonical, span)),
        ("renamed_from", frozen_text_list(&field.renamed_from, span)),
        (
            "renamed_from_lifecycle",
            optional_lifecycle(&field.renamed_from_lifecycle, lifecycle, span),
        ),
        ("position", integer(field.position, span)),
        ("default_is_empty", boolean(field.default_is_empty, span)),
        ("stored_type", optional_text(&field.stored_type, span)),
        ("alias", optional_text(&field.alias, span)),
        ("description", optional_text(&field.description, span)),
        (
            "wire_name",
            frozen_text(field.alias.as_deref().map_or(field.name.as_str(), |alias| alias), span),
        ),
        ("type_name", frozen_text(&field.type_name, span)),
        ("has_default", boolean(field.has_default, span)),
        ("extra", extra_metadata(field.stored_identity_absence.as_deref(), span)),
    ];
    record(carrier, values, span)
}

/// Emit the owning namespace refusal through the checked field's descriptive metadata.
pub(super) fn extra_metadata(absence: Option<&str>, span: Span) -> Box<ast::Expr> {
    let entries = absence
        .map(|detail| {
            expression(
                ast::ExprKind::Tup(thin_vec![
                    frozen_text(STORED_IDENTITY_ABSENCE, span),
                    frozen_text(detail, span),
                ]),
                span,
            )
        })
        .into_iter()
        .collect();
    call(
        &[
            "incan_std_primitives",
            "frozen",
            collections::as_str(CollectionTypeId::FrozenDict),
            "new",
        ],
        thin_vec![expression(
            ast::ExprKind::AddrOf(
                ast::BorrowKind::Ref,
                ast::Mutability::Not,
                expression(ast::ExprKind::Array(entries), span),
            ),
            span,
        )],
        span,
    )
}

/// Initialize a checked Incan model layout by its actual native carrier, with no parallel runtime declaration.
pub(super) fn record<const N: usize>(carrier: &str, values: [(&str, Box<ast::Expr>); N], span: Span) -> Box<ast::Expr> {
    let mut carrier_path = ast::Path::from_ident(ident("crate", span));
    carrier_path
        .segments
        .push(ast::PathSegment::from_ident(ident(carrier, span)));
    expression(
        ast::ExprKind::Struct(Box::new(ast::StructExpr {
            qself: None,
            path: carrier_path,
            fields: values
                .into_iter()
                .map(|(name, value)| ast::ExprField {
                    attrs: ThinVec::new(),
                    id: ast::DUMMY_NODE_ID,
                    span,
                    ident: ident(name, span),
                    expr: value,
                    is_shorthand: false,
                    is_placeholder: false,
                })
                .collect(),
            rest: ast::StructRest::None,
        })),
        span,
    )
}

/// Obtain the lifecycle model from the checked FieldInfo field's Option payload, never from a short type name.
pub(super) fn lifecycle_carrier<'a>(
    (models, enums): (&'a [ModelDeclaration], &'a [EnumDeclaration]),
    metadata: &ModelDeclaration,
) -> Result<&'a str, PlanError> {
    let refused = || PlanError::Invalid {
        function: metadata.name.clone(),
        reason: "field metadata lifecycle must retain its checked Option model layout".into(),
    };
    let field = metadata
        .fields
        .iter()
        .find(|field| field.name == "renamed_from_lifecycle")
        .ok_or_else(refused)?;
    let PlanType::Enum(index, _) = &field.ty else {
        return Err(refused());
    };
    let option = usize::try_from(*index)
        .ok()
        .and_then(|index| enums.get(index))
        .ok_or_else(refused)?;
    if option.carrier != Carrier::Option {
        return Err(refused());
    }
    let payload = option
        .variants
        .get(1)
        .and_then(|variant| variant.fields.first())
        .ok_or_else(refused)?;
    let PlanType::Model(index, _) = payload else {
        return Err(refused());
    };
    let model = usize::try_from(*index)
        .ok()
        .and_then(|index| models.get(index))
        .ok_or_else(refused)?;
    Ok(&model.name)
}

/// Construct the same optional lifecycle model used by all public reflection carriers.
pub(super) fn optional_lifecycle(value: &Option<FieldLifecycle>, carrier: &str, span: Span) -> Box<ast::Expr> {
    let Some(value) = value else {
        return optional_text(&None, span);
    };
    let labels = record(
        carrier,
        [
            ("since", optional_text(&value.since, span)),
            ("retire_in", optional_text(&value.retire_in, span)),
            ("message", optional_text(&value.message, span)),
            ("by", optional_text(&value.by, span)),
            ("issue", optional_text(&value.issue, span)),
        ],
        span,
    );
    call(
        &["core", "option", "Option", RUST_OPTION_SOME_SYMBOL],
        thin_vec![labels],
        span,
    )
}

/// Emit a nonnegative source slot as an exact native integer literal.
pub(super) fn integer(value: i64, span: Span) -> Box<ast::Expr> {
    expression(
        ast::ExprKind::Lit(ast::token::Lit::new(
            ast::token::LitKind::Integer,
            Symbol::intern(&value.to_string()),
            None,
        )),
        span,
    )
}

/// Construct frozen identity bytes from one exact static byte-string literal.
pub(super) fn frozen_bytes(bytes: &[i64], span: Span) -> Box<ast::Expr> {
    let escaped = bytes.iter().map(|byte| format!("\\x{byte:02x}")).collect::<String>();
    let literal = expression(
        ast::ExprKind::Lit(ast::token::Lit::new(
            ast::token::LitKind::ByteStr,
            Symbol::intern(&escaped),
            None,
        )),
        span,
    );
    call(
        &["incan_std_primitives", "frozen", "FrozenBytes", "new"],
        thin_vec![literal],
        span,
    )
}

/// Construct an immutable list of frozen earlier-name strings from static storage.
pub(super) fn frozen_text_list(values: &[String], span: Span) -> Box<ast::Expr> {
    frozen_list(values.iter().map(|value| frozen_text(value, span)).collect(), span)
}

/// Initialize a frozen list over a slice in the containing static initializer.
pub(super) fn frozen_list(entries: ThinVec<Box<ast::Expr>>, span: Span) -> Box<ast::Expr> {
    let array = expression(ast::ExprKind::Array(entries), span);
    let slice = expression(
        ast::ExprKind::AddrOf(ast::BorrowKind::Ref, ast::Mutability::Not, array),
        span,
    );
    call(
        &[
            "incan_std_primitives",
            "frozen",
            collections::as_str(CollectionTypeId::FrozenList),
            "new",
        ],
        thin_vec![slice],
        span,
    )
}

/// Construct one native boolean literal for a compiler-retained field fact.
fn boolean(value: bool, span: Span) -> Box<ast::Expr> {
    expression(
        ast::ExprKind::Lit(ast::token::Lit::new(
            ast::token::LitKind::Bool,
            Symbol::intern(if value { "true" } else { "false" }),
            None,
        )),
        span,
    )
}

/// Construct one frozen text value from an escaped native literal, preserving all source bytes.
pub(super) fn frozen_text(text: &str, span: Span) -> Box<ast::Expr> {
    let literal = expression(
        ast::ExprKind::Lit(ast::token::Lit::new(
            ast::token::LitKind::Str,
            Symbol::intern(&text.escape_default().to_string()),
            None,
        )),
        span,
    );
    call(
        &["incan_std_primitives", "frozen", "FrozenStr", "new"],
        thin_vec![literal],
        span,
    )
}

/// Preserve the distinction between absent metadata and an explicitly empty string.
pub(super) fn optional_text(value: &Option<String>, span: Span) -> Box<ast::Expr> {
    match value {
        Some(text) => call(
            &["core", "option", "Option", RUST_OPTION_SOME_SYMBOL],
            thin_vec![frozen_text(text, span)],
            span,
        ),
        None => expression(
            ast::ExprKind::Path(
                None,
                global_path(&["core", "option", "Option", RUST_OPTION_NONE_SYMBOL], span),
            ),
            span,
        ),
    }
}

/// Call an exact native path structurally without parsing generated Rust text.
pub(super) fn call(path: &[&str], arguments: ThinVec<Box<ast::Expr>>, span: Span) -> Box<ast::Expr> {
    expression(
        ast::ExprKind::Call(
            expression(ast::ExprKind::Path(None, global_path(path, span)), span),
            arguments,
        ),
        span,
    )
}

#[cfg(test)]
mod tests {
    use super::{ModelDeclaration, name_at, storage_name};
    use incan_mir_plan_native::source_span;

    /// Adding an unrelated layout changes placement while the checked metadata item keeps its own name.
    #[test]
    fn metadata_helpers_keep_their_declared_model_identity() -> Result<(), crate::error::PlanError> {
        let model = |name: &str| {
            ModelDeclaration::new(
                name.into(),
                false,
                Vec::new(),
                Vec::new(),
                Vec::new(),
                source_span("declared.incn", 1, 1),
            )
        };
        let before = [model("report")];
        let after = [model("unrelated"), model("report")];
        assert_eq!(name_at(&before, 0)?, name_at(&after, 1)?);
        assert_eq!(storage_name(&before[0]), storage_name(&after[1]));
        assert_ne!(name_at(&after, 0)?, name_at(&after, 1)?);
        assert!(name_at(&before, 1).is_err());
        Ok(())
    }
}
