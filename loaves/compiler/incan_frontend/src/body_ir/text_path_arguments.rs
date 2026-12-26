//! Project the stored text of a checker-admitted path argument before its selected native conversion.

use super::{BodyBuilder, IncanType, ast, bir, hir_span, parameter_types};
use crate::resolved_type_subst::{substitute_resolved_type, type_param_subst_map};
use incan_lang::lang::conventions::NEWTYPE_TUPLE_FIELD;

impl BodyBuilder<'_, '_> {
    /// Execute the retained text-path decision, borrowing each checked newtype's wrapped slot. Declaration identity
    /// selects every projection; this does not decide which source or native types are admitted. A temporary owner
    /// is materialized once and remains alive through the call, while an existing place keeps its original owner.
    pub(super) fn lower_text_path_source(
        &mut self,
        expression: &ast::Spanned<ast::Expr>,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> Result<bir::Operand, String> {
        let mut value = self.lower_expr_to_operand(expression, scope, out);
        if let bir::Operand::Place(read) = &mut value {
            self.retain_argument_borrow(read, false);
        }
        let mut ty = self
            .type_info
            .expr_type(expression.span)
            .ok_or("text path without checked source type")?
            .clone();
        loop {
            if let crate::symbols::ResolvedType::Ref(inner) | crate::symbols::ResolvedType::RefMut(inner) = ty {
                ty = *inner;
                continue;
            }
            if matches!(
                ty,
                crate::symbols::ResolvedType::Str | crate::symbols::ResolvedType::FrozenStr
            ) {
                return Ok(value);
            }
            let checked = self.checked_type(&ty);
            let name = match &checked {
                IncanType::Named(name) | IncanType::Generic { base: name, .. } => name,
                _ => return Err("checked text path has no newtype owner".into()),
            };
            let owner = parameter_types::retained_nominal_identity(name, self.type_info)
                .ok_or("checked text path has no retained newtype identity")?;
            let declaration = self
                .type_info
                .declarations
                .newtype_construction
                .get(owner)
                .ok_or("checked text path has no retained wrapped slot")?;
            let arguments = match &ty {
                crate::symbols::ResolvedType::Generic(_, arguments) => arguments.as_slice(),
                _ => &[],
            };
            let underlying = substitute_resolved_type(
                &declaration.underlying,
                &type_param_subst_map(&declaration.type_params, arguments),
            );
            let mut place = self.materialize_operand_to_place(value, checked, scope, hir_span(expression.span), out);
            place
                .projection
                .push(bir::PlaceElem::field(NEWTYPE_TUPLE_FIELD, Some(owner.clone())));
            value = bir::Operand::place(place, bir::OwnershipFact::Borrow, false);
            ty = underlying;
        }
    }
}
