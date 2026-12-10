//! Instance method reads retain the receiver place and the selected declaration.

use super::args::fixed_elements;
use super::{BodyBuilder, HirSourceSpan, IncanCallableParamKind, IncanType, SemanticSourceTargetKind, ast, bir};

impl BodyBuilder<'_, '_> {
    /// Evaluate the receiver once and lend it to a closure that forwards the checked ordinary parameters.
    pub(super) fn lower_bound_method_value(
        &mut self,
        expression: &ast::Spanned<ast::Expr>,
        receiver: &ast::Spanned<ast::Expr>,
        scope: bir::ScopeId,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) -> Option<bir::Operand> {
        let selected = self.type_info.expressions.bound_method_values.get(&expression.span)?;
        let method = selected.method.clone();
        let mutable = selected.mutable;
        let canonical = self
            .type_info
            .resolved_identity(expression.span)
            .filter(|identity| identity.kind == SemanticSourceTargetKind::Method)
            .cloned()?;
        let ty = self.resolve_ty(expression.span);
        let IncanType::Function { params, return_type } = ty.callable_view_signature() else {
            return None;
        };
        let capture = self.lower_expr_to_place(receiver, scope, out);
        let receiver_type = self.resolve_ty(receiver.span);
        let frame_scope = self.new_scope(Some(scope), span);
        let receiver_local = self.new_temp(receiver_type, frame_scope, span);
        self.locals[receiver_local.index()].origin = bir::LocalOrigin::Captured;
        let receiver_access = if mutable {
            bir::OwnershipFact::MutBorrow
        } else {
            bir::OwnershipFact::Borrow
        };
        let captured = bir::Operand::place(capture, receiver_access, false);
        let mut arguments = vec![bir::Operand::place(
            bir::Place::from_local(receiver_local),
            receiver_access,
            false,
        )];
        let mut parameters = Vec::with_capacity(params.len());
        for parameter in params {
            let storage = match parameter.kind {
                IncanCallableParamKind::Normal => parameter.ty.clone(),
                IncanCallableParamKind::RestPositional => {
                    super::variadics::parameter_storage_type(parameter.ty.clone(), ast::ParamKind::RestPositional)
                }
                IncanCallableParamKind::RestKeyword => {
                    super::variadics::parameter_storage_type(parameter.ty.clone(), ast::ParamKind::RestKeyword)
                }
            };
            let local = self.new_temp(storage.clone(), frame_scope, span);
            self.locals[local.index()].origin = bir::LocalOrigin::Parameter;
            let fact = if parameter.is_mut {
                bir::OwnershipFact::MutBorrow
            } else if storage.abi_v0_facts().ownership.is_trivially_copy() {
                bir::OwnershipFact::Copy
            } else {
                bir::OwnershipFact::Move
            };
            arguments.push(bir::Operand::place(bir::Place::from_local(local), fact, true));
            parameters.push(bir::CallableParam {
                local,
                kind: parameter.kind,
                ty: storage,
                span,
                name: parameter.name.clone().unwrap_or_default(),
                default: bir::CallableParamDefault::Required,
                mutable: parameter.is_mut,
                native_owned: parameter.native_owned,
                input_access: parameter.input_access,
            });
        }
        let target = bir::MethodTarget {
            native_trait_delegation: None,
            name: method,
            canonical: Some(canonical),
            intrinsic_carrier: None,
            operation: None,
            loaf_trait: None,
            trait_arguments: None,
            type_args: Vec::new(),
            binding: bir::ArgumentBinding::resolved_positional(parameters.len()),
        };
        let mut statements = Vec::new();
        let result = self.push_call_temp(
            bir::Callee::Method(target),
            fixed_elements(arguments),
            (**return_type).clone(),
            frame_scope,
            span,
            false,
            &mut statements,
        );
        Some(self.push_assign_temp(
            bir::Rvalue::Closure {
                params: parameters,
                captured_operands: vec![captured],
                body: Box::new(bir::ClosureBody {
                    native_storage: None,
                    original_callable: None,
                    function_item: false,
                    consumes_environment: false,
                    capture_locals: vec![receiver_local],
                    stmts: statements,
                    result,
                }),
            },
            ty,
            scope,
            span,
            out,
        ))
    }
}
