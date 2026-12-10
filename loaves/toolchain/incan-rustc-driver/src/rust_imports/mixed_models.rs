//! Project written Incan model headers for the shared native crate.

use crate::plan::{ModelDeclaration, Parameter, PlanType, SourceSpan};
use incan_frontend::ast::{ModelDecl, Visibility};
use incan_frontend::symbols::TypeInfo;
use incan_frontend::typechecker::{TypeChecker, semantic_type_from_resolved};
use incan_lang::lang::derives::{self, DeriveId};

/// Read the model's already collected field types before expanding the Rust source. Native layouts that need a
/// checked Incan body or a foreign type do not yet have a written layout and are reported when the plan settles.
pub(super) fn project(checker: &mut TypeChecker, source: &ModelDecl, span: SourceSpan) -> Option<ModelDeclaration> {
    let Some(TypeInfo::Model(model)) = checker.lookup_type_info(&source.name) else {
        return None;
    };
    if !model.type_params.is_empty() {
        return None;
    }
    let identity = checker.check_environment().lookup(&source.name)?.canonical?;
    let native_name =
        incan_semantics_core::body_ir::nominal_carrier_key(identity).unwrap_or_else(|| source.name.clone());
    let mut fields = Vec::with_capacity(model.field_order.len());
    let mut field_public = Vec::with_capacity(model.field_order.len());
    for name in &model.field_order {
        let field = model.fields.get(name)?;
        let ty = incan_lowering::context_free_type(&semantic_type_from_resolved(&field.ty)).ok()?;
        if !matches!(
            ty,
            PlanType::Unit | PlanType::Int | PlanType::Float | PlanType::Bool | PlanType::String
        ) {
            return None;
        }
        fields.push(Parameter {
            name: name.clone(),
            ty,
            span: span.clone(),
        });
        field_public.push(field.visibility == Visibility::Public);
    }
    let derives = checker
        .written_model_native_derives(source)
        .into_iter()
        .filter(|name| !matches!(derives::from_str(name), Some(DeriveId::Default | DeriveId::Validate)))
        .collect();
    let mut declaration = ModelDeclaration::new(
        native_name,
        source.visibility == Visibility::Public,
        fields,
        field_public,
        derives,
        span,
    );
    declaration.source_name.clone_from(&source.name);
    Some(declaration)
}

/// Compare the two declarations by native shape and written identity. Body-derived bridges are admitted later.
pub(crate) fn require_layout(early: &ModelDeclaration, checked: &ModelDeclaration) -> Result<(), String> {
    if early.public != checked.public
        || early.field_public != checked.field_public
        || early
            .fields
            .iter()
            .map(|field| (&field.name, &field.ty))
            .ne(checked.fields.iter().map(|field| (&field.name, &field.ty)))
        || early.derives != checked.derives
        || early.view_lifetime_count != checked.view_lifetime_count
    {
        return Err(format!(
            "Incan model `{}` has no settled native layout in the shared declaration phase",
            checked.source_name
        ));
    }
    Ok(())
}
