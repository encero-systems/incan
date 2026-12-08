//! Contextual closure expression types and environment admission from rustc's retained callable predicates.

use std::collections::HashMap;

use super::TypeChecker;
use crate::ast::{CallArg, Expr, Spanned};
use crate::diagnostics::errors;
use crate::resolved_type_subst::map_resolved_type_leaves;
use crate::symbols::{CallableParam, ResolvedType};
use incan_lang::interop::{RustFunctionSig, rust_auto_trait, rust_callable_trait};
use incan_semantics_core::body_ir::NativeClosureStorage;

impl TypeChecker {
    /// Retain callback slots against the callee's complete binder order, including method-owner parameters.
    pub(in crate::typechecker::check_expr) fn retain_native_callback_parameters(
        &mut self,
        path: &str,
        signature: &RustFunctionSig,
        native_parameters: &[String],
    ) {
        let slots = signature
            .params
            .iter()
            .enumerate()
            .filter_map(|(slot, parameter)| {
                let index = native_parameters
                    .iter()
                    .position(|name| name == &parameter.type_display)?;
                self.rust_bound_callable_type(signature, &parameter.type_display)?;
                Some((slot, index))
            })
            .collect();
        self.type_info
            .rust
            .native_callable_parameters
            .insert(path.trim_start_matches("rust::").to_owned(), slots);
    }

    /// Recover a callable's inputs and result from its declared predicate, rather than inferring them from F's name.
    /// The declaration's original binders remain intact until checked argument substitution supplies their values.
    pub(in crate::typechecker::check_expr) fn rust_bound_callable_type(
        &self,
        signature: &RustFunctionSig,
        parameter: &str,
    ) -> Option<ResolvedType> {
        let bound = signature.bounds.iter().find(|bound| {
            bound.self_type == parameter
                && rust_callable_trait(&bound.path).is_some()
                && bound
                    .associated_type_bindings
                    .iter()
                    .any(|binding| binding.name == "Output")
        })?;
        let inputs = self.native_rust_signature_type(bound.type_arguments.first()?, "");
        let inputs = match inputs {
            ResolvedType::Tuple(inputs) => inputs,
            ResolvedType::Unit => Vec::new(),
            _ => return None,
        };
        let output = &bound
            .associated_type_bindings
            .iter()
            .find(|binding| binding.name == "Output")?
            .value_path;
        Some(ResolvedType::Function(
            inputs.into_iter().map(CallableParam::positional).collect(),
            Box::new(self.native_rust_signature_type(output, "")),
        ))
    }

    /// Instantiate a retained callback predicate with checked argument bindings before contextual checking or
    /// boundary validation. Unbound callee parameters become contextual holes only after substitution, so a source
    /// nominal nested in a native input never makes a round trip through its display spelling.
    fn instantiated_rust_bound_callable_type(
        &self,
        signature: &RustFunctionSig,
        parameter: &str,
        bindings: &HashMap<String, ResolvedType>,
        contextual: bool,
    ) -> Option<ResolvedType> {
        let declared = self.rust_bound_callable_type(signature, parameter)?;
        let instantiated = self.instantiate_rust_signature_type(&declared, &signature.type_params, bindings);
        if !contextual {
            return Some(instantiated);
        }
        Some(map_resolved_type_leaves(&instantiated, &|leaf| match leaf {
            ResolvedType::TypeVar(name) if signature.type_params.contains(name) && !bindings.contains_key(name) => {
                Some(ResolvedType::Unknown)
            }
            _ => None,
        }))
    }

    /// Recheck deferred closures after other arguments constrain native callback binders, retaining proven capture
    /// storage. The structural substitution precedes closure checking; display-specialized signatures are not its
    /// source of parameter identities.
    pub(in crate::typechecker::check_expr) fn contextualize_rust_bound_closures(
        &mut self,
        signature: &RustFunctionSig,
        owner_path: &str,
        args: &[CallArg],
        types: &[ResolvedType],
        expected_return: Option<&ResolvedType>,
    ) -> Vec<ResolvedType> {
        let needs_context = args
            .iter()
            .any(|argument| matches!(Self::call_arg_expr(argument).node, Expr::Closure(..)))
            && signature
                .bounds
                .iter()
                .any(|bound| rust_callable_trait(&bound.path).is_some());
        let bindings = if needs_context {
            let inference_parameters = Self::rust_signature_inference_parameters(signature);
            self.infer_rust_signature_bindings(
                signature,
                owner_path,
                &inference_parameters,
                args,
                types,
                expected_return,
            )
        } else {
            HashMap::new()
        };
        let parameters = if Self::rust_signature_has_receiver(signature) {
            &signature.params[1..]
        } else {
            &signature.params
        };
        args.iter()
            .zip(types)
            .enumerate()
            .map(|(index, (argument, ty))| {
                let expression = Self::call_arg_expr(argument);
                let parameter = match argument {
                    CallArg::Positional(_) => parameters.get(index),
                    CallArg::Named(name, _) => parameters
                        .iter()
                        .find(|parameter| parameter.name.as_ref() == Some(&name.node)),
                    _ => None,
                };
                let Some(parameter) = parameter else {
                    return ty.clone();
                };
                let checked = if matches!(expression.node, Expr::Closure(_, _))
                    && let Some(expected) =
                        self.instantiated_rust_bound_callable_type(signature, &parameter.type_display, &bindings, true)
                {
                    self.check_expr_with_expected(expression, Some(&expected))
                } else {
                    ty.clone()
                };
                self.check_rust_callback_storage(signature, &parameter.type_display, expression);
                checked
            })
            .collect()
    }

    /// Validate a source callable directly against its instantiated native predicate. Return whether this argument
    /// has a retained callable bound, including a diagnosed mismatch, so callers never validate it a second time
    /// against a rendered function-pointer display. A borrowed scalar result has no admitted lifetime contract and
    /// is refused here rather than reaching native plan validation. Other arguments keep ordinary boundary validation.
    pub(super) fn validate_rust_bound_callable_argument(
        &mut self,
        signature: &RustFunctionSig,
        parameter: &str,
        bindings: &HashMap<String, ResolvedType>,
        expression: &Spanned<Expr>,
        actual: &ResolvedType,
    ) -> bool {
        if !matches!(actual, ResolvedType::Function(..)) {
            return false;
        }
        let Some(expected) = self.instantiated_rust_bound_callable_type(signature, parameter, bindings, false) else {
            return false;
        };
        let actual_storage = self.rust_inference_type(actual, &[]);
        let expected_storage = self.rust_inference_type(&expected, &[]);
        if let ResolvedType::Function(_, result) = &actual_storage
            && matches!(result.as_ref(), ResolvedType::Ref(inner) | ResolvedType::RefMut(inner)
                if matches!(inner.as_ref(), ResolvedType::Int | ResolvedType::Float | ResolvedType::Numeric(_) | ResolvedType::Bool))
        {
            self.errors.push(crate::diagnostics::CompileError::type_error(
                "Rust callback cannot return a borrowed scalar without a retained lifetime contract".into(),
                expression.span,
            ));
            return true;
        }
        if !self.types_compatible(&actual_storage, &expected_storage) {
            self.errors.push(errors::type_mismatch(
                &self.diagnostic_type(&expected),
                &self.diagnostic_type(&actual),
                expression.span,
            ));
        }
        true
    }

    /// Retain owned environments only after each requested auto trait is proved for every captured value.
    /// Unbounded native binders still have no callable storage contract; missing evidence names the capture.
    fn check_rust_callback_storage(
        &mut self,
        signature: &RustFunctionSig,
        parameter: &str,
        expression: &Spanned<Expr>,
    ) {
        if signature.type_params.iter().any(|declared| declared == parameter)
            && self.rust_bound_callable_type(signature, parameter).is_none()
        {
            self.refuse_capturing_callable(
                expression,
                "passed to a Rust generic parameter without retained callable bounds",
            );
            return;
        }
        let Some(origin) = self.native_closure_origin(expression) else {
            if let Some(bound) = signature
                .bounds
                .iter()
                .find(|bound| bound.self_type == parameter && rust_auto_trait(&bound.path).is_some())
            {
                self.refuse_capturing_callable(
                    expression,
                    &format!(
                        "passed to a Rust callback requiring `{}` without retained capture types",
                        bound.path,
                    ),
                );
            }
            return;
        };
        let Some(captures) = self.capturing_callables.captures.get(&origin).cloned() else {
            return;
        };
        let mut storage = NativeClosureStorage {
            move_capture: true,
            ..Default::default()
        };
        for bound in signature.bounds.iter().filter(|bound| bound.self_type == parameter) {
            let marker = match rust_auto_trait(&bound.path) {
                Some("Send") => {
                    storage.send = true;
                    "Send"
                }
                Some("Sync") => {
                    storage.sync = true;
                    "Sync"
                }
                _ => continue,
            };
            for capture in &captures {
                let borrowed = matches!(capture.ty, ResolvedType::Ref(_) | ResolvedType::RefMut(_));
                let proven = if borrowed {
                    Some(false)
                } else {
                    self.native_thread_safety(&capture.ty, marker)
                };
                if proven.is_none() {
                    self.errors
                        .push(crate::diagnostics::errors::rust_thread_safety_evidence_missing(
                            &self.diagnostic_type(&capture.ty),
                            marker,
                            expression.span,
                        ));
                    return;
                }
                if proven == Some(false) {
                    self.errors
                        .push(crate::diagnostics::errors::rust_callback_capture_missing_auto_trait(
                            &capture.name,
                            &self.diagnostic_type(&capture.ty),
                            marker,
                            expression.span,
                        ));
                    return;
                }
            }
        }
        let retained = self.type_info.rust.closure_storage.entry(origin).or_default();
        retained.move_capture |= storage.move_capture;
        retained.send |= storage.send;
        retained.sync |= storage.sync;
    }

    /// Find the originating closure behind parentheses and immutable local aliases, preserving lexical identity.
    pub(in crate::typechecker) fn native_closure_origin(&self, expression: &Spanned<Expr>) -> Option<crate::ast::Span> {
        match &expression.node {
            Expr::Paren(inner) => self.native_closure_origin(inner),
            Expr::Closure(..) => Some(expression.span),
            Expr::Ident(name) => {
                let symbol = self.lookup_symbol(name)?;
                self.capturing_callables.origins.get(&symbol.span).copied()
            }
            _ => None,
        }
    }
}
