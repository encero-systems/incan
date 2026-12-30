//! Rust boundary matching, Rust call validation, and coercion metadata recording.

use std::collections::HashMap;

use super::TypeChecker;
use crate::ast::{CallArg, Expr, ParamKind, Span, Spanned, Type};
use crate::diagnostics::errors;
use crate::resolved_type_subst::{map_resolved_type_leaves, substitute_resolved_type};
use crate::symbols::{CallableParam, ResolvedType, TypeInfo};
use crate::typechecker::helpers::{collection_type_id, render_resolved_type_as_rust_arg};
use crate::typechecker::{RustArgCoercionInfo, RustArgCoercionKind};
use incan_lang::interop::{CoercionPolicy, RustFunctionSig, RustItemKind, RustParam, admitted_builtin_coercion};
use incan_lang::lang::types::collections::CollectionTypeId;
use incan_lang::lang::types::numerics;
use quote::ToTokens;

mod boundary_matching;
mod call_binding;
mod native_types;
mod signature_inference;
mod text_paths;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RustArgBoundaryMatch {
    /// Argument already matches the Rust parameter shape; no lowering-time adapter is required.
    Exact,
    /// Argument is admissible if lowering inserts a boundary coercion/adapter.
    Coercion(RustArgCoercionKind),
    /// Argument cannot satisfy the Rust parameter shape.
    NoMatch,
}

/// A written argument paired with its inspected parameter and declaration-order slot before specialization.
struct RustCallArgBinding<'a> {
    arg: &'a CallArg,
    arg_ty: &'a ResolvedType,
    param: &'a RustParam,
    parameter_index: usize,
}

impl TypeChecker {
    /// Validate a Rust method call, letting the type its result is expected to have bind method binders the
    /// arguments leave open (`parse::<F>()` reads `F` from `Result<i64, _>`). Literal aggregates are checked against
    /// the specialized parameter before their concrete storage is retained for Body IR. Unsafe methods and associated
    /// constructors receive the same RFC 005 refusal as free functions, before any executable identity is retained.
    /// Argument refusals name `callable_display`, while metadata continues to resolve against the receiver's owner
    /// path.
    pub(in crate::typechecker) fn validate_rust_method_call_with_expected(
        &mut self,
        callable_display: &str,
        sig: &RustFunctionSig,
        args: &[CallArg],
        arg_types: &[ResolvedType],
        span: Span,
        expected_return_ty: Option<&ResolvedType>,
    ) -> ResolvedType {
        if sig.is_unsafe {
            let path = callable_display.strip_prefix("rust::").unwrap_or(callable_display);
            self.errors.push(errors::rust_unsafe_call_not_supported(path, span));
            return ResolvedType::Unknown;
        }
        let owner_path = Self::rust_method_owner_path(callable_display);
        let contextual_types =
            self.contextualize_rust_bound_closures(sig, owner_path, args, arg_types, expected_return_ty);
        let arg_types = contextual_types.as_slice();
        if let Some(contract) = sig.receiver_contract {
            self.type_info.rust.receiver_contracts.insert(span, contract);
        }
        if sig.is_async {
            self.type_info.rust.async_call_realizations.insert(span);
        }
        if sig.is_async {
            self.record_async_call_use(callable_display, span);
        }
        let inference_parameters = Self::rust_signature_inference_parameters(sig);
        let callable_returns = self.infer_rust_signature_bindings(
            sig,
            owner_path,
            &inference_parameters,
            args,
            arg_types,
            expected_return_ty,
        );
        self.validate_rust_scalar_predicates(sig, &callable_returns, span);
        self.record_inferred_rust_arguments(callable_display, sig, &callable_returns, span);
        let declared_sig = sig;
        let declared_params = if Self::rust_signature_has_receiver(sig) {
            &sig.params[1..]
        } else {
            &sig.params
        };
        let effective_sig = self.specialize_inferred_rust_signature(sig, owner_path, &callable_returns);
        let sig = &effective_sig;
        let params = if Self::rust_signature_has_receiver(sig) {
            &sig.params[1..]
        } else {
            &sig.params
        };
        self.record_rust_call_site_params(span, params, owner_path);

        let binding_errors_before = self.errors.len();
        let bindings = self.bind_rust_call_args(callable_display, params, args, arg_types, span);
        if self.errors.len() != binding_errors_before {
            return self.resolved_rust_call_type_from_sig(sig, owner_path, span);
        }

        for binding in bindings {
            let arg_expr = Self::call_arg_expr(binding.arg);
            let param = binding.param;
            if let Some(declared) = declared_params.get(binding.parameter_index)
                && self.validate_rust_bound_callable_argument(
                    declared_sig,
                    &declared.type_display,
                    &callable_returns,
                    arg_expr,
                    binding.arg_ty,
                )
            {
                continue;
            }
            let target_ty = self.resolved_rust_boundary_target_from_param_display_for_owner_path(
                param.type_display.as_str(),
                owner_path,
            );
            let contextual_arg_ty = self.contextual_rust_argument_type(arg_expr, binding.arg_ty, &target_ty);
            let arg_ty = contextual_arg_ty.as_ref().unwrap_or(binding.arg_ty);
            if declared_params
                .get(binding.parameter_index)
                .is_some_and(|declared| Self::rust_parameter_is_borrow_probe(declared_sig, &declared.type_display))
                && self.rust_lookup_probe_boundary_match(arg_ty, &target_ty)
            {
                continue;
            }
            let instantiated = declared_params.get(binding.parameter_index).map(|declared| {
                self.instantiate_rust_signature_type(
                    &self.native_rust_signature_type(&declared.type_display, owner_path),
                    &inference_parameters,
                    &callable_returns,
                )
            });
            self.validate_rust_boundary_value_with_target(
                owner_path,
                param.type_display.as_str(),
                arg_expr,
                arg_ty,
                false,
                instantiated.as_ref(),
                param.name.as_deref(),
                Some(callable_display),
            );
        }

        let ret = self.resolved_rust_call_type_from_sig(sig, owner_path, span);
        self.record_rust_return_coercion_from_display(sig.return_type.as_str(), &ret, span);
        ret
    }

    /// Publish a specialized Rust parameter into an open source carrier through the existing literal/branch route.
    /// A borrowed parameter describes a referent; its borrow coercion remains at the call boundary, while a literal
    /// owns its source storage. No expression is checked again, concrete leaves are preserved, and arbitrary calls
    /// keep their independently checked types. The before/after type snapshots identify actual source settlement;
    /// an older contextual fact must not skip the nested native call's signature check. Open native parameters grant
    /// no concrete literal storage. These small metadata copies
    /// end with argument validation and copy no source or runtime payload.
    fn retain_rust_argument_carrier(
        &mut self,
        argument: &Spanned<Expr>,
        provisional: &ResolvedType,
        projected_target: &ResolvedType,
    ) -> Option<ResolvedType> {
        if !provisional.has_inference_hole() {
            return None;
        }
        // ---- Storage: references belong to the call boundary ----
        let storage = Self::rust_call_arg_value_target(provisional, projected_target);
        if self.rust_inference_value_has_open_native_binder(storage) {
            return None;
        }

        // ---- Publication: the source carrier preserves its concrete leaves ----
        let before = self.body_ir_checked_value_type(argument.span).cloned();
        self.record_settled_branch_values(argument, storage);
        self.body_ir_checked_value_type(argument.span)
            .filter(|checked| *checked != provisional && Some(*checked) != before.as_ref())
            .cloned()
    }

    /// Identify a call through transparent parentheses without selecting a different callable.
    fn rust_call_arg_is_call(argument: &Spanned<Expr>) -> bool {
        let mut value = argument;
        while let Expr::Paren(inner) = &value.node {
            value = inner;
        }
        matches!(value.node, Expr::Call(..) | Expr::MethodCall(..))
    }

    /// Identify aggregate arguments with computed elements. Retaining their outer literal type alone cannot close
    /// a nested producer's signature; ordinary expected-expression checking must reach open elements first. Closed
    /// values keep their native representation (in particular, bytes are not rebuilt as inference-only u8 lists).
    fn rust_call_arg_has_contextual_elements(&self, argument: &Spanned<Expr>) -> bool {
        let mut value = argument;
        while let Expr::Paren(inner) = &value.node {
            value = inner;
        }
        matches!(
            value.node,
            Expr::List(_) | Expr::Dict(_) | Expr::Set(_) | Expr::Tuple(_)
        ) && !value.is_literal_construction(&|span| self.type_info.resolved_collection_constructor(span).is_some())
    }

    /// Supply the type of the source value before the parameter's additional borrow layers. References already
    /// present in that value remain part of its expected result; the call boundary retains every passing-mode loan.
    fn rust_call_arg_value_target<'target>(
        source: &ResolvedType,
        target: &'target ResolvedType,
    ) -> &'target ResolvedType {
        let added =
            Self::rust_call_arg_reference_depth(target).saturating_sub(Self::rust_call_arg_reference_depth(source));
        let mut value = target;
        for _ in 0..added {
            let (ResolvedType::Ref(inner) | ResolvedType::RefMut(inner)) = value else {
                break;
            };
            value = inner;
        }
        value
    }

    /// Count only the leading reference layers; nested payload references belong to the value itself.
    fn rust_call_arg_reference_depth(mut ty: &ResolvedType) -> usize {
        let mut depth = 0;
        while let ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) = ty {
            depth += 1;
            ty = inner;
        }
        depth
    }

    /// Recheck an argument whose Rust boundary supplies information unavailable during its first provisional pass.
    ///
    /// Nested calls in particular receive the specialized fixed-array target only after their parent call closes its
    /// own binders. A wrapper is projected to its source collection shape only when it contains that fixed-array
    /// relation, so `Some(from_fn(...))` receives its exact payload without discarding arguments of unrelated nested
    /// generics. Computed aggregate elements receive that same value expectation before literal facts are retained,
    /// so closing an outer carrier cannot hide an open child signature. Pure literals need only fact settlement.
    pub(in crate::typechecker) fn contextual_rust_argument_type(
        &mut self,
        argument: &Spanned<Expr>,
        provisional: &ResolvedType,
        target: &ResolvedType,
    ) -> Option<ResolvedType> {
        // ---- Context: source storage and native fixed-array expectations ----
        let projected_target = self.rust_inference_type(target, &[]);
        let value_target = Self::rust_call_arg_value_target(provisional, target);
        let projected_value_target = Self::rust_call_arg_value_target(provisional, &projected_target);
        // A native slice remains an opaque boundary target. Its ordinary parameter view, not an inference-only
        // byte-to-list view, identifies already closed source storage. Borrow validation keeps the original target.
        let source_is_open = self.rust_inference_value_has_open_native_binder(provisional);
        if !source_is_open && call_binding::byte_buffers_as_element_lists(provisional) != *provisional {
            let source_target = self.resolved_param_type_from_rust_display(&render_resolved_type_as_rust_arg(target));
            if Self::rust_call_arg_value_target(provisional, &source_target) == provisional {
                return None;
            }
        }
        let nested_target =
            if Self::rust_call_arg_wants_projected_fixed_array_expectation(provisional, projected_value_target) {
                projected_value_target
            } else {
                value_target
            };
        let nested_call_needs_context = Self::rust_call_arg_is_call(argument)
            && Self::rust_call_arg_wants_owner_expectation(provisional, nested_target);

        let computed_elements_need_context = source_is_open
            && provisional != projected_value_target
            && !self.rust_inference_value_has_open_native_binder(projected_value_target)
            && self.rust_call_arg_has_contextual_elements(argument);
        if nested_call_needs_context || computed_elements_need_context {
            let expected = if nested_call_needs_context {
                nested_target
            } else {
                projected_value_target
            };
            return Some(self.check_expr_with_expected(argument, Some(expected)));
        }
        if let Some(settled) = self.retain_rust_argument_carrier(argument, provisional, &projected_target) {
            return Some(settled);
        }

        // ---- Recheck: only argument kinds selected by the native boundary ----
        let needs_context = (matches!(argument.node, Expr::Closure(_, _))
            && matches!(target, ResolvedType::Function(_, _)))
            || super::super::ops::is_unsuffixed_integer_literal(argument)
            || matches!(
                argument.node,
                Expr::Literal(_) | Expr::Unary(_, _) | Expr::List(_) | Expr::Dict(_) | Expr::Set(_) | Expr::Tuple(_)
            );
        needs_context.then(|| self.check_expr_with_expected(argument, Some(target)))
    }
}

#[cfg(test)]
mod validate_rust_function_call_tests;
