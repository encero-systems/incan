//! Instance method reads retain the receiver place and the selected declaration.

use super::args::fixed_elements;
use super::collect::method_default_key;
use super::{
    BodyBuilder, CompilerNodeId, HirSourceSpan, IncanCallableParam, IncanCallableParamKind, IncanType,
    SemanticSourceTargetKind, ast, bir,
};
use crate::typechecker::MethodReadDecorator;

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
        let type_info = self.type_info;
        let selected = type_info.expressions.bound_method_values.get(&expression.span)?;
        let method = selected.method.clone();
        let mutable = selected.mutable;
        let owned_receiver = selected.owned_receiver;
        let canonical = self
            .type_info
            .resolved_identity(expression.span)
            .filter(|identity| identity.kind == SemanticSourceTargetKind::Method)
            .cloned()?;
        let ty = selected.undecorated.as_ref().map_or_else(
            || self.resolve_ty(expression.span),
            |original| self.checked_type(original),
        );
        let IncanType::Function { params, return_type } = ty.callable_view_signature() else {
            return None;
        };
        let capture = self.lower_expr_to_place(receiver, scope, out);
        let receiver_type = self.resolve_ty(receiver.span);
        let defaults = match &receiver_type {
            IncanType::Named(owner) | IncanType::Generic { base: owner, .. } => self
                .function_default_sources
                .get(&method_default_key(owner, &method))
                .cloned(),
            _ => None,
        };
        let frame_scope = self.new_scope(Some(scope), span);
        let receiver_local = self.new_temp(receiver_type.clone(), frame_scope, span);
        self.locals[receiver_local.index()].origin = bir::LocalOrigin::Captured;
        let receiver_access = if mutable {
            bir::OwnershipFact::MutBorrow
        } else {
            bir::OwnershipFact::Borrow
        };
        // A temporary receiver moves into the closure, which owns it; a place stays lent.
        let captured = if owned_receiver {
            bir::Operand::place(capture, bir::OwnershipFact::Move, true)
        } else {
            bir::Operand::place(capture, receiver_access, false)
        };
        let mut arguments = vec![bir::Operand::place(
            bir::Place::from_local(receiver_local),
            receiver_access,
            false,
        )];
        let mut parameters = self.forward_bound_method_parameters(params, frame_scope, span, &mut arguments);
        // Deferred defaults may introduce temporaries; every parameter must already occupy its declaration slot.
        for (index, parameter) in parameters.iter_mut().enumerate() {
            let sourced = defaults
                .as_ref()
                .and_then(|defaults| defaults.get(index))
                .map(|source| self.lower_callable_default(source.default.as_ref(), frame_scope));
            parameter.default = match sourced {
                Some(bir::CallableParamDefault::Required) | None if params[index].has_default => {
                    bir::CallableParamDefault::Unsupported {
                        span,
                        description: format!(
                            "bound method {method} declares a default Body IR could not source (receiver {:?}, parameter {index}, sources found: {})",
                            receiver_type,
                            defaults.is_some()
                        ),
                    }
                }
                Some(default) => default,
                None => bir::CallableParamDefault::Required,
            };
        }
        let target = bir::MethodTarget {
            native_trait_delegation: None,
            name: method,
            canonical: Some(canonical.clone()),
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
        let bound = self.push_assign_temp(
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
        );
        Some(self.apply_bound_method_decorators(&selected.read_decorators, bound, scope, span, out))
    }

    /// Allocate the forwarded parameter slots before defaults can allocate temporaries in this frame.
    fn forward_bound_method_parameters(
        &mut self,
        params: &[IncanCallableParam],
        frame_scope: bir::ScopeId,
        span: HirSourceSpan,
        arguments: &mut Vec<bir::Operand>,
    ) -> Vec<bir::CallableParam> {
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
                native_vector: false,
                input_access: parameter.input_access,
            });
        }
        parameters
    }

    /// Call the declared generic decorator on the already constructed bound callable. The ordinary call owns its
    /// argument and lowers the returned environment with the dependency its checked captures select.
    fn apply_bound_method_decorators(
        &mut self,
        chain: &[MethodReadDecorator],
        mut binding: bir::Operand,
        scope: bir::ScopeId,
        span: HirSourceSpan,
        out: &mut Vec<bir::Statement>,
    ) -> bir::Operand {
        for application in chain {
            let identity = &application.target;
            let direct_call_id = (incan_semantics_core::canonical_module_identity(identity).as_deref()
                == Some(self.module_identity))
            .then(|| CompilerNodeId::declaration_at(self.module_identity, identity.declaration_span));
            let target = bir::NamedCallableTarget {
                name: identity.declaration_name.clone(),
                direct_call_id,
                builtin: None,
                type_args: application
                    .type_arguments
                    .iter()
                    .map(|ty| self.checked_type(ty))
                    .collect(),
                binding: bir::ArgumentBinding::resolved_positional(1),
                canonical: Some(identity.clone()),
                receiver_type: None,
                trait_arguments: None,
            };
            binding = self.push_call_temp(
                bir::Callee::Function(bir::CallableTarget::Named(target)),
                fixed_elements(vec![binding]),
                self.checked_type(&application.result),
                scope,
                span,
                false,
                out,
            );
        }
        binding
    }
}
