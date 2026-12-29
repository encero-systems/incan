//! Contextual closure expression types and environment admission from rustc's retained callable predicates.

use std::collections::HashMap;

use super::TypeChecker;
use crate::ast::{CallArg, Expr, Spanned};
use crate::diagnostics::{CompileError, errors};
use crate::resolved_type_subst::map_resolved_type_leaves;
use crate::symbols::{CallableParam, ResolvedType, SymbolKind};
use incan_lang::interop::capabilities::{CallableReceiver, callable_receiver};
use incan_lang::interop::{RustFunctionSig, RustParam, rust_auto_trait, rust_callable_trait};
use incan_lang::lang::traits::TraitId;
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
            .collect::<Vec<_>>();
        if slots.is_empty() {
            return;
        }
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
            .any(|argument| closure_literal(Self::call_arg_expr(argument)))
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
        args.iter()
            .zip(types)
            .enumerate()
            .map(|(index, (argument, ty))| {
                let expression = Self::call_arg_expr(argument);
                let Some(parameter) = Self::rust_argument_parameter(signature, argument, index) else {
                    return ty.clone();
                };
                let checked = if closure_literal(expression)
                    && let Some(expected) =
                        self.instantiated_rust_bound_callable_type(signature, &parameter.type_display, &bindings, true)
                {
                    self.check_expr_with_expected(expression, Some(&expected))
                } else {
                    ty.clone()
                };
                self.check_rust_callback_storage(signature, owner_path, &parameter.type_display, expression, &checked);
                checked
            })
            .collect()
    }

    /// Check a Rust function's arguments before its callback binders are bound. A Callable literal written for a
    /// callable-bounded binder takes its parameter types from that bound once the other arguments settle it, in
    /// [`Self::contextualize_rust_bound_closures`], so its first reading without them reports nothing, as for a Rust
    /// method's arguments.
    pub(in crate::typechecker::check_expr) fn check_rust_call_argument_types(
        &mut self,
        signature: &RustFunctionSig,
        args: &[CallArg],
        params: &[CallableParam],
    ) -> Vec<ResolvedType> {
        let rechecked = args
            .iter()
            .enumerate()
            .filter_map(|(index, argument)| {
                let expression = Self::call_arg_expr(argument);
                let parameter = Self::rust_argument_parameter(signature, argument, index)?;
                (closure_literal(expression)
                    && self
                        .rust_bound_callable_type(signature, &parameter.type_display)
                        .is_some())
                .then_some(expression.span)
            })
            .collect::<Vec<_>>();
        let errors_before = self.errors.len();
        let types = self.check_call_arg_types_for_params(args, params);
        let checked = self.errors.split_off(errors_before);
        self.errors.extend(checked.into_iter().filter(|error| {
            !rechecked
                .iter()
                .any(|span| span.start <= error.span.start && error.span.end <= span.end)
        }));
        types
    }

    /// The declared parameter a call argument binds, by position or by name, after any receiver.
    fn rust_argument_parameter<'signature>(
        signature: &'signature RustFunctionSig,
        argument: &CallArg,
        index: usize,
    ) -> Option<&'signature RustParam> {
        let parameters = if Self::rust_signature_has_receiver(signature) {
            &signature.params[1..]
        } else {
            &signature.params
        };
        match argument {
            CallArg::Positional(_) => parameters.get(index),
            CallArg::Named(name, _) => parameters
                .iter()
                .find(|parameter| parameter.name.as_ref() == Some(&name.node)),
            _ => None,
        }
    }

    /// Validate a source callable's signature and invocation guarantee against its instantiated native predicate.
    /// Return whether this argument has a retained callable bound, including a diagnosed mismatch, so callers never
    /// validate it a second time against a rendered function-pointer display. A borrowed scalar result has no
    /// admitted lifetime contract and is refused here rather than reaching native plan validation. Other arguments
    /// keep ordinary boundary validation.
    pub(super) fn validate_rust_bound_callable_argument(
        &mut self,
        signature: &RustFunctionSig,
        parameter: &str,
        bindings: &HashMap<String, ResolvedType>,
        expression: &Spanned<Expr>,
        actual: &ResolvedType,
    ) -> bool {
        // ---- Selected callable ----
        if !matches!(actual, ResolvedType::Function(..)) && actual.stored_callable_signature().is_none() {
            return false;
        }
        let Some(expected) = self.instantiated_rust_bound_callable_type(signature, parameter, bindings, false) else {
            return false;
        };
        let Some((actual_signature, receiver)) = self.stored_callable_carrier(expression, actual) else {
            return false;
        };

        // ---- Rust invocation guarantee ----
        for bound in signature.bounds.iter().filter(|bound| bound.self_type == parameter) {
            if let Some(required) = rust_callable_trait(&bound.path).and_then(callable_receiver)
                && receiver > required
            {
                let form = match receiver {
                    CallableReceiver::Shared => "read-only",
                    CallableReceiver::Mutable => "mutable",
                    CallableReceiver::Consuming => "call-once",
                };
                let guarantee = match required {
                    CallableReceiver::Shared => "read-only repeatable",
                    CallableReceiver::Mutable => "repeatable",
                    CallableReceiver::Consuming => "call-once",
                };
                let remedy = if receiver == CallableReceiver::Consuming {
                    "Write an explicit .clone() at the consuming capture use inside the Callable so it can be called again"
                } else {
                    "Pass a Callable that only reads its captures"
                };
                self.errors.push(
                    crate::diagnostics::CompileError::type_error(
                        format!("Native callback requires a {guarantee} Callable, but this Callable is {form}"),
                        expression.span,
                    )
                    .with_hint(remedy),
                );
                return true;
            }
        }

        // ---- Callback parameter and result types ----
        let actual_storage = self.rust_inference_type(&actual_signature, &[]);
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
            self.errors
                .push(self.type_mismatch(&expected, &actual, expression.span));
        }
        true
    }

    /// Validate the selected callable storage before retaining the environment's native admission.
    /// Unbounded native binders still have no callable storage contract; missing evidence names the capture.
    fn check_rust_callback_storage(
        &mut self,
        signature: &RustFunctionSig,
        callee: &str,
        parameter: &str,
        expression: &Spanned<Expr>,
        checked: &ResolvedType,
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
        if self.refuse_owned_callback_duplication(signature, callee, parameter, expression, origin, checked) {
            return;
        }
        let Some(captures) = self.capturing_callables.captures.get(&origin) else {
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
            for capture in captures {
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
                    let error = if borrowed {
                        CompileError::type_error(
                            format!(
                                "Callable capture '{}' of type '{}' borrows its source and cannot satisfy `{marker}`",
                                capture.name,
                                self.diagnostic_type(&capture.ty),
                            ),
                            expression.span,
                        )
                        .with_stable_code("INCAN-T0001")
                        .with_hint(format!(
                            "Bind an independent `.clone()` of `{}` before constructing the Callable and capture that binding",
                            capture.name,
                        ))
                    } else {
                        errors::rust_callback_capture_missing_auto_trait(
                            &capture.name,
                            &self.diagnostic_type(&capture.ty),
                            marker,
                            expression.span,
                        )
                    };
                    self.errors.push(error);
                    return;
                }
            }
        }
        if storage.send || storage.sync {
            let required = self.capturing_callables.thread_obligations.entry(origin).or_default();
            required.0 |= storage.send;
            required.1 |= storage.sync;
        }
        // Construction and ownership share this selected environment. Thread-bound named Callables also move
        // captures when created; only other repeatable named Callables may be boxed where they are passed.
        let obligations = native_binder_obligations(signature, parameter);
        if !self.native_environment_at_creation(origin, expression, obligations) {
            return;
        }
        let retained = self.type_info.rust.closure_storage.entry(origin).or_default();
        retained.move_capture |= storage.move_capture;
        retained.send |= storage.send;
        retained.sync |= storage.sync;
    }

    /// Select the owned native box, with its Send and Sync obligations, that one native binder receives for a
    /// callable argument. A closure that captures a value which cannot cross threads is that box from its creation,
    /// and so is a Callable handed to a thread-bound binder or a literal written at a binder that needs the box.
    /// Any other callable is boxed where it is passed when the declaration keeps the binder beyond the call. A closure
    /// holding loans, a capture-free closure and a named function keep their own storage, and so does every
    /// callable at a call-scoped binder.
    pub(in crate::typechecker) fn native_callback_box(
        &self,
        signature: &RustFunctionSig,
        parameter: &str,
        expression: &Spanned<Expr>,
    ) -> Option<(bool, bool)> {
        let obligations = native_binder_obligations(signature, parameter);
        let Some(origin) = self.native_closure_origin(expression) else {
            let named_function = matches!(&expression.node, Expr::Ident(name) if self.lookup_symbol(name).is_some_and(
                |symbol| matches!(symbol.kind, SymbolKind::Function(_) | SymbolKind::FunctionOverloads(_))
            ));
            return obligations.filter(|_| !named_function);
        };
        if self.native_environment_at_creation(origin, expression, obligations) {
            return Some(obligations.unwrap_or_default());
        }
        obligations.filter(|_| self.owns_its_captures(origin))
    }

    /// Select Rust's owned box at construction for an environment with no loans. A consuming receiver comes from the
    /// checked invocation graph and cannot use a reusable Clone view; its box retains precisely the native binder's
    /// auto traits. A repeatable environment takes this route only when a stored view cannot hold its captures or a
    /// literal is written at a binder that needs the box, or a native binder requires thread-safe storage for a
    /// non-Copy capture. A named environment containing only Copy captures keeps its reusable view and is boxed at
    /// the call without duplicating an owned capture.
    fn native_environment_at_creation(
        &self,
        origin: crate::ast::Span,
        expression: &Spanned<Expr>,
        obligations: Option<(bool, bool)>,
    ) -> bool {
        let moves_thread_capture = obligations.is_some_and(|(send, sync)| send || sync)
            && self
                .closure_captures(origin)
                .is_some_and(|captures| captures.iter().any(|capture| !self.input_copy_value(&capture.ty)));
        let owned_at_creation = obligations.is_some() && (closure_literal(expression) || moves_thread_capture);
        self.owns_its_captures(origin)
            && (owned_at_creation
                || self.closure_stays_in_its_thread(origin)
                || self.closure_receiver(origin) == CallableReceiver::Consuming)
    }

    /// Whether the closure at `origin` carries an environment that holds no loan.
    fn owns_its_captures(&self, origin: crate::ast::Span) -> bool {
        self.closure_has_capture_environment(origin) == Some(true)
            && self.closure_captures(origin).is_some_and(|captures| {
                !captures
                    .iter()
                    .any(|capture| matches!(capture.ty, ResolvedType::Ref(_) | ResolvedType::RefMut(_)))
            })
    }

    /// Native callback lowering passes capture-free functions as pointers and owns capturing environments in a box.
    /// The box's callable interface does not supply Copy or Clone, even if its hidden fields satisfy the bound.
    fn refuse_owned_callback_duplication(
        &mut self,
        signature: &RustFunctionSig,
        callee: &str,
        parameter: &str,
        expression: &Spanned<Expr>,
        origin: crate::ast::Span,
        checked: &ResolvedType,
    ) -> bool {
        if self.closure_has_capture_environment(origin) != Some(true)
            || self.rust_bound_callable_type(signature, parameter).is_none()
        {
            return false;
        }
        let Some(bound) = signature.bounds.iter().find(|bound| {
            bound.self_type == parameter
                && bound.type_arguments.is_empty()
                && bound.associated_type_bindings.is_empty()
                && (self.rust_copy_trait(&bound.path) || self.rust_trait_matches(&bound.path, TraitId::Clone))
        }) else {
            return false;
        };
        self.errors.push(errors::generic_bound_not_satisfied(
            callee,
            parameter,
            &bound.path,
            errors::GenericBoundTarget::Trait,
            &self.diagnostic_source_type(checked),
            errors::TypeArgumentOrigin::Inferred,
            expression.span,
        ));
        true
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

/// Whether the argument is a Callable literal itself, rather than a name for one.
fn closure_literal(expression: &Spanned<Expr>) -> bool {
    match &expression.node {
        Expr::Paren(inner) => closure_literal(inner),
        Expr::Closure(..) => true,
        _ => false,
    }
}

/// The Send and Sync obligations of a binder that needs Rust's owned box, read from the declaration: it requires an
/// auto trait, its result or another input names the binder, or its result is opaque (`impl` or `dyn`), which can keep
/// the binder without naming it. A further input of exactly the binder is one more call-scoped callback.
fn native_binder_obligations(signature: &RustFunctionSig, parameter: &str) -> Option<(bool, bool)> {
    let mut send = false;
    let mut sync = false;
    for bound in signature.bounds.iter().filter(|bound| bound.self_type == parameter) {
        match rust_auto_trait(&bound.path) {
            Some("Send") => send = true,
            Some("Sync") => sync = true,
            _ => {}
        }
    }
    let segments = |display: &str| {
        display
            .split(|character: char| !(character.is_alphanumeric() || character == '_'))
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let result = segments(&signature.return_type);
    let kept = result
        .iter()
        .any(|segment| segment == parameter || segment == "impl" || segment == "dyn")
        || signature.params.iter().any(|input| {
            input.type_display != parameter && segments(&input.type_display).iter().any(|s| s == parameter)
        });
    (send || sync || kept).then_some((send, sync))
}

#[cfg(test)]
mod tests {
    use super::{Expr, TypeChecker};
    use crate::ast::{Declaration, Statement};
    use incan_lang::interop::{RustAssociatedTypeBinding, RustFunctionSig, RustParam, RustTraitBound};

    /// Equal call signatures use different ownership evidence when one callback carries an environment.
    #[test]
    fn native_callback_ownership_checks_the_selected_environment() -> Result<(), Box<dyn std::error::Error>> {
        let source = "def read(value: int) -> int:\n    plain = () => 11\n    captured = () => value\n    return plain() + captured()\n";
        let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let mut checker = TypeChecker::new();
        checker
            .check_test_program(&program)
            .map_err(|errors| format!("{errors:?}"))?;
        let Declaration::Function(function) = &program.declarations.first().ok_or("missing read")?.node else {
            return Err("expected function".into());
        };
        let mut closures = function.body.iter().filter_map(|statement| {
            let Statement::Assignment(assignment) = &statement.node else {
                return None;
            };
            matches!(assignment.value.node, Expr::Closure(..)).then_some(&assignment.value)
        });
        let plain = closures.next().ok_or("missing capture-free callback")?;
        let captured = closures.next().ok_or("missing capturing callback")?;
        assert!(closures.next().is_none());
        for (expression, expected) in [(plain, 0), (captured, 1)] {
            let checked = checker
                .type_info
                .expr_type(expression.span)
                .cloned()
                .ok_or("missing callback type")?;
            for ownership in ["core::marker::Copy", "core::clone::Clone"] {
                let signature = RustFunctionSig {
                    receiver_contract: None,
                    type_params: vec!["F".into()],
                    bounds: vec![
                        RustTraitBound {
                            self_type: "F".into(),
                            path: "core::ops::Fn".into(),
                            type_arguments: vec!["()".into()],
                            associated_type_bindings: vec![RustAssociatedTypeBinding {
                                name: "Output".into(),
                                value_path: "i64".into(),
                            }],
                        },
                        RustTraitBound {
                            self_type: "F".into(),
                            path: ownership.into(),
                            type_arguments: Vec::new(),
                            associated_type_bindings: Vec::new(),
                        },
                    ],
                    params: Vec::new(),
                    return_type: "i64".into(),
                    is_async: false,
                    is_unsafe: false,
                };
                let checkpoint = checker.errors.len();
                checker.check_rust_callback_storage(&signature, "demo::callback", "F", expression, &checked);
                assert_eq!(checker.errors.len() - checkpoint, expected, "{ownership}");
            }
        }
        Ok(())
    }

    /// A Callable literal written at a binder its declaration keeps is Rust's box from creation, holding its captures
    /// with only the auto traits that binder asks for; at a call-scoped binder it keeps the cheaper Incan storage.
    #[test]
    fn a_callable_literal_at_a_kept_binder_is_boxed_where_written() -> Result<(), Box<dyn std::error::Error>> {
        let source = "def read(value: int) -> int:\n    captured = () => value\n    return captured()\n";
        let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let mut checker = TypeChecker::new();
        checker
            .check_test_program(&program)
            .map_err(|errors| format!("{errors:?}"))?;
        let Declaration::Function(function) = &program.declarations.first().ok_or("missing read")?.node else {
            return Err("expected function".into());
        };
        let Statement::Assignment(assignment) = &function.body[0].node else {
            return Err("missing Callable literal".into());
        };
        let literal = &assignment.value;
        let checked = checker
            .type_info
            .expr_type(literal.span)
            .cloned()
            .ok_or("missing callback type")?;
        for (return_type, boxed) in [("i64", false), ("demo::Kept<F>", true)] {
            let signature = RustFunctionSig {
                receiver_contract: None,
                type_params: vec!["F".into()],
                bounds: vec![RustTraitBound {
                    self_type: "F".into(),
                    path: "core::ops::Fn".into(),
                    type_arguments: vec!["()".into()],
                    associated_type_bindings: vec![RustAssociatedTypeBinding {
                        name: "Output".into(),
                        value_path: "i64".into(),
                    }],
                }],
                params: vec![RustParam {
                    name: Some("make".into()),
                    type_display: "F".into(),
                }],
                return_type: return_type.into(),
                is_async: false,
                is_unsafe: false,
            };
            checker.type_info.rust.closure_storage.remove(&literal.span);
            checker.check_rust_callback_storage(&signature, "demo::keep", "F", literal, &checked);
            assert!(checker.errors.is_empty(), "{:?}", checker.errors);
            let storage = checker.type_info.rust.closure_storage.get(&literal.span);
            assert_eq!(
                storage.map(|storage| (storage.move_capture, storage.send, storage.sync)),
                boxed.then_some((true, false, false)),
                "{return_type}"
            );
            assert_eq!(
                checker.native_callback_box(&signature, "F", literal),
                boxed.then_some((false, false)),
                "{return_type}"
            );
        }
        Ok(())
    }
}
