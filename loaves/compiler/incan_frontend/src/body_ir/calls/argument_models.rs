//! Lower checked callable argument forwarding without erasing its source slots.

use super::{BodyBuilder, ast, bir, hir_span};
use crate::typechecker::TypeChecker;
use crate::typechecker::signature_projections::{retained_argument_model_source, retained_projection_signature};

impl BodyBuilder<'_, '_> {
    /// Freeze checked projection evidence and materialize the authenticated field descriptions.
    pub(in crate::body_ir) fn checked_argument_models(&self, span: ast::Span) -> Vec<bir::ArgumentModelInput> {
        self.type_info
            .declarations
            .argument_model_calls
            .get(&span)
            .into_iter()
            .flatten()
            .map(|model| super::super::argument_models::retained_input(model, self.lowering_facts.signature_docstrings))
            .collect()
    }

    /// Retain the checked source and target signatures with the model's single operand.
    pub(super) fn lower_argument_model_call(
        &mut self,
        callee: &ast::Spanned<ast::Expr>,
        arguments: &[ast::CallArg],
        span: ast::Span,
        scope: bir::ScopeId,
        out: &mut Vec<bir::Statement>,
    ) -> Option<bir::Operand> {
        let [ast::CallArg::KeywordUnpack(model)] = arguments else {
            return None;
        };
        let model_type = self.type_info.expr_type(model.span)?;
        let callable = TypeChecker::argument_model_callable(model_type)?;
        let source = self
            .type_info
            .declarations
            .argument_model_layouts
            .get(model_type)
            .and_then(|layout| layout.argument_model_signature.as_ref())
            .map(|signature| bir::ArgumentModelSource::Signature(signature.clone()))
            .or_else(|| retained_argument_model_source(self.type_info, callable, &self.type_parameters));
        let target = self.retained_forwarding_target(callee, span);
        let (Some(source), Some(target)) = (source, target) else {
            return Some(self.unsupported_operand(
                "Callable argument forwarding lacks its checked source or target".to_owned(),
                scope,
                hir_span(span),
                out,
            ));
        };
        let result_type = self.resolve_ty(span);
        let member = self.type_info.expressions.argument_model_members.get(&span);
        let (callee_type, callee_value) = if let Some(member) = member {
            let mut ty = self.checked_type(member);
            if self
                .type_info
                .expressions
                .bound_method_values
                .get(&span)
                .is_some_and(|method| method.argument_presence)
                && matches!(&ty, incan_semantics_core::IncanType::Function { .. })
            {
                ty = incan_semantics_core::generic(incan_semantics_core::OWNED_CALLABLE_STORAGE.to_owned(), vec![ty]);
            }
            let previous = self.type_overrides.insert(callee.span, ty.clone());
            let operand = self.lower_expr_to_operand(callee, scope, out);
            if let Some(previous) = previous {
                self.type_overrides.insert(callee.span, previous);
            } else {
                self.type_overrides.remove(&callee.span);
            }
            (ty, operand)
        } else {
            (
                self.resolve_ty(callee.span),
                self.lower_expr_to_operand(callee, scope, out),
            )
        };
        let (callee_type, callee_value) = if let incan_semantics_core::IncanType::Function { params, .. } = &callee_type
            && params.iter().any(|slot| slot.has_default)
        {
            let storage = incan_semantics_core::generic(
                incan_semantics_core::OWNED_CALLABLE_STORAGE.to_owned(),
                vec![callee_type],
            );
            let value = self.push_assign_temp(
                bir::Rvalue::Use(callee_value),
                storage.clone(),
                scope,
                hir_span(span),
                out,
            );
            (storage, value)
        } else {
            (callee_type, callee_value)
        };
        let place = self.materialize_operand_to_place(callee_value, callee_type.clone(), scope, hir_span(span), out);
        let (fact, last_use) = self.ownership_fact_for_place(&place, &callee_type);
        let model = self.lower_expr_to_operand(model, scope, out);
        let callee = bir::Callee::Function(bir::CallableTarget::Local(bir::LocalCallableTarget {
            operand: bir::PlaceOperand { place, fact, last_use },
            binding: bir::ArgumentBinding::ForwardedModel { source, target },
        }));
        Some(self.push_call_temp(
            callee,
            vec![bir::ArgumentElement::One(model)],
            result_type,
            scope,
            hir_span(span),
            false,
            out,
        ))
    }

    /// A concrete callable adopter can retain its checked slots separately from its nominal value type.
    fn retained_forwarding_target(
        &self,
        callee: &ast::Spanned<ast::Expr>,
        span: ast::Span,
    ) -> Option<bir::ArgumentModelSource> {
        let callable = self
            .type_info
            .expressions
            .argument_model_members
            .get(&span)
            .or_else(|| self.type_info.expr_type(callee.span))?;
        retained_argument_model_source(self.type_info, callable, &self.type_parameters).or_else(|| {
            let parameters = self.type_info.call_site_callable_params(span)?;
            let result = self.type_info.expr_type(span)?;
            Some(bir::ArgumentModelSource::Signature(Box::new(
                retained_projection_signature(self.type_info, parameters, result),
            )))
        })
    }
}
