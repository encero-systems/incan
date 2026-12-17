//! Generic function call validation, type binding seeds, and checked function call completion.

use super::{
    CallArg, CanonicalSymbolId, CompileError, FunctionCallCompletion, FunctionInfo, HashMap, MethodInfo,
    OpenTypeParamCall, ResolvedType, Span, Spanned, Type, TypeChecker, errors, first_open_type_param,
    substitute_resolved_type, type_param_subst_map_call_site,
};
use crate::typechecker::ResolvedMethodDispatch;

impl TypeChecker {
    /// Check one method call after overload/trait resolution proved the selected declaration.
    ///
    /// Diagnostic fallback paths must call [`Self::check_generic_method_call`] directly: they may borrow a candidate
    /// merely to explain why no overload is viable and therefore must not publish a false reference identity.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::typechecker::check_expr) fn check_resolved_generic_method_call(
        &mut self,
        method: &str,
        method_info: MethodInfo,
        explicit_type_args: &[Spanned<Type>],
        args: &[CallArg],
        arg_types: &[ResolvedType],
        call_site_span: Span,
        receiver_ty: &ResolvedType,
        source_trait: Option<&str>,
        expected_return_ty: Option<&ResolvedType>,
    ) -> ResolvedType {
        let identity = method_info.identity.clone();
        let is_async = method_info.is_async;
        let receiver = method_info.receiver;
        let declared_params = method_info.params.clone();
        let generic_result_source = if receiver.is_some() {
            let bindings = self.receiver_type_param_bindings(receiver_ty);
            let binders = bindings.keys().cloned().collect::<Vec<_>>();
            self.generic_result_source(&method_info.return_type, &declared_params, &binders, &bindings)
        } else {
            None
        };
        let returns_receiver = method_info.receiver.is_some() && method_info.return_type == ResolvedType::SelfType;
        if let Some(identity) = identity.clone() {
            self.record_selected_method_identity(&method_info, receiver_ty, source_trait, call_site_span, identity);
        }
        let first_error = self.errors.len();
        self.refuse_inaccessible_method(method, &method_info, receiver_ty, call_site_span);
        let declaring_receiver = match (&identity, receiver) {
            (Some(member), None) => self.inherited_associated_receiver(receiver_ty, member),
            _ => None,
        };
        let result = self.check_generic_method_call(
            method,
            method_info,
            explicit_type_args,
            args,
            arg_types,
            call_site_span,
            declaring_receiver.as_ref().unwrap_or(receiver_ty),
            expected_return_ty,
        );
        let site = call_site_span;
        self.type_info.calls.body_ir_async_call_targets.remove(&site);
        if self.errors.len() == first_error {
            if is_async && let Some(target) = self.type_info.resolved_identity(site).or(identity.as_ref()).cloned() {
                self.type_info.calls.body_ir_async_call_targets.insert(site, target);
            }
            self.record_selected_method_input_call(
                identity.as_ref(),
                receiver,
                &declared_params,
                generic_result_source,
                call_site_span,
            );
        }
        self.type_info.calls.body_ir_self_result_methods.remove(&site);
        if returns_receiver
            && self.errors.len() == first_error
            && let Some(identity) = &identity
        {
            self.type_info
                .calls
                .body_ir_self_result_methods
                .insert(site, identity.clone());
        }
        if let Some(identity) = identity {
            self.attach_related_declaration_to_new_errors(first_error, &identity);
        }
        result
    }

    /// Record the checked method under its source declaration. A trait dispatch can select a supertrait of the
    /// receiver, so references to the same method must share the declaring trait's identity.
    fn record_selected_method_identity(
        &mut self,
        method: &MethodInfo,
        receiver: &ResolvedType,
        source_trait: Option<&str>,
        span: Span,
        identity: CanonicalSymbolId,
    ) {
        let mut receiver = receiver;
        while let ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) = receiver {
            receiver = inner;
        }
        let declaring_trait = source_trait.or_else(|| {
            if method.owner.is_some() {
                return None;
            }
            let ResolvedMethodDispatch::Trait { trait_name, .. } = &self.type_info.resolved_method_call(span)?.dispatch;
            Some(trait_name.as_str())
        });
        let owner = declaring_trait.or(match receiver {
            ResolvedType::Named(owner) | ResolvedType::Generic(owner, _) => Some(owner.as_str()),
            _ => None,
        });
        if let Some(owner) = owner.map(str::to_owned) {
            self.record_nominal_member_identity(&owner, span, identity);
        } else {
            self.type_info.record_resolved_identity(span, identity);
        }
    }

    /// Attach one already-resolved declaration to errors produced while validating its call surface.
    ///
    /// An error that already points at a place inside a declaration of this module, such as the type parameter an
    /// undetermined call leaves open, shows that declaration's line already and keeps its own label alone.
    pub(in crate::typechecker::check_expr::calls) fn attach_related_declaration_to_new_errors(
        &mut self,
        first_error: usize,
        identity: &CanonicalSymbolId,
    ) {
        let declared_here = identity.origin == self.symbols.declaration_origin();
        let declaration = identity.declaration_span;
        for error in &mut self.errors[first_error..] {
            let shows_declaration = declared_here
                && error
                    .related_spans()
                    .iter()
                    .any(|related| declaration.start <= related.span.start && related.span.end <= declaration.end);
            if shows_declaration
                || error
                    .related_declarations()
                    .iter()
                    .any(|related| related.identity == *identity)
            {
                continue;
            }
            *error = error.clone().with_related_declaration(
                identity.clone(),
                format!("declaration of `{}`", identity.declaration_name),
            );
        }
    }

    /// Validate generic function call type arguments, contextual return bindings, value arguments, and explicit
    /// type-parameter bounds.
    ///
    /// Bounds and hashed type parameters (#1758) are checked against what the call instantiates the callee with: the
    /// inferred bindings, with any binding a literal argument leaves open closed from the literal's elements, and the
    /// side an `Ok(...)` or `Err(...)` argument leaves open settled. The arguments that bind one type parameter bind it
    /// to one type, and a type parameter that no argument or expected type fixes is refused (#1561, #2762).
    /// Successful calls share the fully checked native result with enclosing expressions and Body IR, preserving
    /// associated outputs inferred from future and callable bounds.
    pub(in crate::typechecker::check_expr::calls) fn validate_function_call(
        &mut self,
        func_name: &str,
        info: &FunctionInfo,
        explicit_type_args: &[Spanned<Type>],
        args: &[CallArg],
        call_span: Span,
        expected_return_ty: Option<&ResolvedType>,
    ) -> ResolvedType {
        let callee_identity = self.called_function_identity(func_name);
        self.validate_function_call_with_identity(
            func_name,
            info,
            explicit_type_args,
            args,
            call_span,
            expected_return_ty,
            callee_identity,
        )
    }

    /// Validate against one exact callable identity, including a tentative overload candidate. Explicit ownership
    /// changes the call's value-type view without changing the declaration's published mode contract.
    #[allow(clippy::too_many_arguments)] // Call syntax, expected type and selected declaration are independent inputs.
    pub(in crate::typechecker::check_expr) fn validate_function_call_with_identity(
        &mut self,
        func_name: &str,
        info: &FunctionInfo,
        explicit_type_args: &[Spanned<Type>],
        args: &[CallArg],
        call_span: Span,
        expected_return_ty: Option<&ResolvedType>,
        callee_identity: Option<CanonicalSymbolId>,
    ) -> ResolvedType {
        let projected = match self.ownership_value_function_info(info, callee_identity.as_ref(), call_span) {
            Ok(projected) => projected,
            Err(error) => {
                self.errors.push(error);
                return ResolvedType::Unknown;
            }
        };
        let info = projected.as_ref().unwrap_or(info);
        let errors_before_call = self.errors.len();
        let seeded_type_bindings =
            self.seed_function_type_bindings(func_name, info, explicit_type_args, expected_return_ty, call_span);
        let params_with_explicit = Self::substitute_callable_params(&info.params, &seeded_type_bindings);
        let params_with_explicit = self
            .forwarding_declaration_parameters(&params_with_explicit)
            .unwrap_or(params_with_explicit);
        let contextual_params = self.contextualize_source_callable_params(
            &params_with_explicit,
            args,
            &info.type_param_bound_details,
            &seeded_type_bindings,
        );
        let queued = self.scoped_callback_argument(callee_identity.as_ref(), &contextual_params, args);
        let previous_queue = self.scoped_callback_invocation;
        if queued.is_some() {
            self.scoped_callback_invocation = queued;
        }
        let arg_types =
            self.check_call_arg_types_binding_closures_last(args, &contextual_params, &seeded_type_bindings);
        self.validate_queued_callback(queued, errors_before_call);
        let arg_types = self
            .view_argument_types(callee_identity.as_ref(), &contextual_params, args, &arg_types)
            .unwrap_or(arg_types);
        let mut type_bindings = seeded_type_bindings;
        self.seed_contextual_callable_type_param_bindings(&params_with_explicit, args, &arg_types, &mut type_bindings);
        self.validate_declared_callable_arg_bindings(
            (func_name, callee_identity.as_ref()),
            &contextual_params,
            args,
            &arg_types,
            &mut type_bindings,
            call_span,
        );
        self.refuse_non_task_arguments(
            func_name,
            &contextual_params,
            args,
            &arg_types,
            &info.type_param_bound_details,
            &mut type_bindings,
        );
        self.infer_type_param_bindings_from_source_bounds(&info.type_param_bound_details, &mut type_bindings);
        let arguments = Self::arguments_with_parameter_types(&params_with_explicit, args);
        self.unify_argument_type_bindings(&info.type_params, &arguments, &mut type_bindings);
        let mut instantiation =
            self.bindings_closed_by_literal_arguments(&info.type_params, &params_with_explicit, args, &type_bindings);
        if self.errors.len() == errors_before_call {
            self.close_bindings_from_literal_arguments(
                func_name,
                &info.type_params,
                &params_with_explicit,
                args,
                &instantiation,
                &mut type_bindings,
            );
        }
        self.settle_constructor_argument_sides(&info.type_params, &params_with_explicit, args, &mut type_bindings);
        Self::close_instantiation_from_bindings(&mut instantiation, &type_bindings, &info.type_params);
        if self.errors.len() == errors_before_call {
            self.settle_native_call_arguments_at_instantiation(
                &info.type_params,
                &params_with_explicit,
                args,
                &type_bindings,
            );
        }
        if self.errors.len() == errors_before_call {
            self.refuse_conflicting_type_arguments(func_name, &info.type_params, &arguments, &type_bindings);
        }
        if self.errors.len() == errors_before_call {
            self.record_argument_destinations_at_bindings(&info.type_params, &arguments, &type_bindings);
        }
        if self.errors.len() == errors_before_call && explicit_type_args.is_empty() {
            self.refuse_type_params_left_open(OpenTypeParamCall {
                callee: func_name,
                method: false,
                declaration: callee_identity.as_ref(),
                type_params: &info.type_params,
                bound_details: &info.type_param_bound_details,
                params: &params_with_explicit,
                return_type: &info.return_type,
                args,
                bindings: &instantiation,
                span: call_span,
            });
        }
        self.refuse_unhashable_type_arguments(
            func_name,
            callee_identity.as_ref(),
            &info.type_params,
            &instantiation,
            call_span,
        );
        let result = self.finish_checked_function_call(FunctionCallCompletion {
            func_name,
            info,
            explicit_type_args,
            args,
            call_span,
            errors_before_call,
            callee_identity,
            contextual_params,
            type_bindings,
            instantiation,
            arguments,
        });
        self.scoped_callback_invocation = previous_queue;
        result
    }

    /// The function's signature with any ownership contract's value types in place of its declared modes, or `None`
    /// when the contract changes neither its parameters nor its result.
    fn ownership_value_function_info(
        &self,
        info: &FunctionInfo,
        callee_identity: Option<&CanonicalSymbolId>,
        call_span: Span,
    ) -> Result<Option<FunctionInfo>, CompileError> {
        let params = self.ownership_call_value_parameters(callee_identity, &info.params, None, call_span);
        let return_type = self.ownership_call_value_result(callee_identity, &info.return_type, call_span);
        Ok(match (params?, return_type?) {
            (None, None) => None,
            (params, return_type) => Some(FunctionInfo {
                result_dependency: Default::default(),
                params: params.unwrap_or_else(|| info.params.clone()),
                return_type: return_type.unwrap_or_else(|| info.return_type.clone()),
                ..info.clone()
            }),
        })
    }

    /// Seed a selected function's binders from written type arguments and the contextual result, before argument
    /// checking may refine them. Arity errors retain their original call anchor and diagnostic ordering.
    pub(super) fn seed_function_type_bindings(
        &mut self,
        func_name: &str,
        info: &FunctionInfo,
        explicit_type_args: &[Spanned<Type>],
        expected_return_ty: Option<&ResolvedType>,
        span: Span,
    ) -> HashMap<String, ResolvedType> {
        let mut bindings = HashMap::new();
        if !explicit_type_args.is_empty() {
            if explicit_type_args.len() != info.type_params.len() {
                self.errors.push(errors::explicit_type_arg_arity(
                    func_name,
                    &info.type_params,
                    &Self::written_type_args(explicit_type_args),
                    Self::explicit_type_argument_span(explicit_type_args, span),
                ));
            } else {
                let resolved: Vec<_> = explicit_type_args
                    .iter()
                    .map(|ty| self.resolve_type_checked(ty))
                    .collect();
                for (written, resolved) in explicit_type_args.iter().zip(&resolved) {
                    self.refuse_trait_type_argument(written, resolved);
                }
                bindings = type_param_subst_map_call_site(&info.type_params, &resolved);
            }
        }
        if let Some(expected) = expected_return_ty {
            self.infer_type_param_bindings(&info.return_type, expected, &mut bindings);
        }
        bindings
    }

    /// Refuse a trait written as an explicit type argument. A type parameter stands for one type, so `f[Trait]()` has
    /// no instantiation; the trait's value form is its `Type[Trait]` token.
    fn refuse_trait_type_argument(&mut self, written: &Spanned<Type>, resolved: &ResolvedType) {
        let trait_name = match resolved {
            ResolvedType::Trait(identity) => Some(identity.declaration_name.to_string()),
            ResolvedType::Named(name)
                if self.lookup_semantic_trait_info(name).is_some()
                    && self.lookup_semantic_type_info(name).is_none() =>
            {
                Some(self.diagnostic_nominal_name(name).to_owned())
            }
            _ => None,
        };
        if let Some(trait_name) = trait_name {
            self.errors
                .push(errors::trait_used_as_type_argument(&trait_name, written.span));
        }
    }

    /// Keep a projection's callable source before argument conversion discards its declaration identity.
    fn retain_checked_argument_projections(
        &mut self,
        info: &FunctionInfo,
        args: &[CallArg],
        bindings: &std::collections::HashMap<String, ResolvedType>,
        span: Span,
    ) {
        use crate::typechecker::signature_projections::{argument_model_bound_key, demands_argument_projection};

        for binder in &info.type_params {
            let bounds = info.type_param_bound_details.get(&argument_model_bound_key(binder));
            let forwarding_binder = matches!(
                Self::forwarding_parameter_source(&info.params),
                Some(ResolvedType::Named(name) | ResolvedType::TypeVar(name)) if name == binder
            );
            if bounds.is_none() && !forwarding_binder && !demands_argument_projection(&info.return_type, binder) {
                continue;
            }
            let Some(source) = bindings.get(binder) else { continue };
            let args = Self::arguments_with_parameter_types(&info.params, args);
            let expression = args.iter().find_map(|(expression, parameter)| {
                matches!(parameter, ResolvedType::Named(name) | ResolvedType::TypeVar(name) if name == binder)
                    .then_some(*expression)
            });
            let bounds: &[crate::symbols::TypeBoundInfo] = bounds.map_or(&[], Vec::as_slice);
            if forwarding_binder {
                self.retain_argument_model_signature(binder, source, None, bounds, span);
            } else if let Some(expression) = expression {
                self.retain_argument_model_binding(binder, expression, source, bounds, span);
            }
        }
    }

    /// Publish a checked function call's parameter, bound, constructor and result facts in their established order.
    /// Conditional facts use the validator's original diagnostic checkpoint, including explicit arity refusals.
    pub(super) fn finish_checked_function_call(&mut self, completion: FunctionCallCompletion<'_>) -> ResolvedType {
        let FunctionCallCompletion {
            func_name,
            info,
            explicit_type_args,
            args,
            call_span,
            errors_before_call,
            callee_identity,
            contextual_params,
            type_bindings,
            instantiation,
            arguments,
        } = completion;
        let resolved_params = Self::substitute_callable_params(&contextual_params, &type_bindings);
        if self.literal_argument_spells_a_type_param(&info.type_params, &info.params, args)
            && resolved_params
                .iter()
                .all(|param| first_open_type_param(&param.ty, &info.type_params).is_none())
        {
            // A collection or `None` literal, or an `Ok(...)`/`Err(...)` constructor, is written with its parameter's
            // type, and the declared `list[T]` or `Result[T, E]` would spell the callee's own `T` at the call site, so
            // the call carries its instantiated parameter types (#1862, #1561).
            self.type_info
                .record_call_site_callable_params_exact(call_span, &resolved_params);
        } else {
            self.type_info
                .record_call_site_callable_params(call_span, &resolved_params);
        }
        let project_source = callee_identity
            .as_ref()
            .is_some_and(|identity| self.callable_source_is_in_current_project(identity));
        let written_arguments =
            (!explicit_type_args.is_empty()).then(|| Self::arguments_with_parameter_types(&info.params, args));
        self.emit_explicit_bound_errors(
            (func_name, project_source),
            &info.type_param_bounds,
            &info.type_param_bound_details,
            &instantiation,
            written_arguments.as_deref().unwrap_or(&arguments),
            Self::type_argument_origin(explicit_type_args),
            call_span,
        );
        self.check_argument_model_obligations(
            &info.type_params,
            &info.type_param_bound_details,
            &type_bindings,
            call_span,
        );
        if info.is_async {
            self.warn_if_unawaited_async_call(func_name, call_span);
        }

        let explicit_arity_ok = explicit_type_args.is_empty() || explicit_type_args.len() == info.type_params.len();
        if !explicit_type_args.is_empty() && explicit_arity_ok {
            self.assert_call_site_type_params_inferred(func_name, &info.type_params, &type_bindings, call_span);
        }
        if explicit_arity_ok {
            self.record_call_site_monomorph_if_complete(call_span, &info.type_params, &type_bindings);
            if explicit_type_args.is_empty() {
                self.retain_constructor_call_instantiation(
                    call_span,
                    &info.type_params,
                    &arguments,
                    &type_bindings,
                    &info.return_type,
                );
                self.retain_body_ir_constructor_call_instantiation(
                    call_span,
                    &info.type_params,
                    &arguments,
                    &type_bindings,
                    &info.return_type,
                    &info.type_param_bound_details,
                );
            }
        }

        // Written type arguments seed the same bindings inference closes, and their call publishes the same closed
        // executable result: a native template such as `FrozenList<T>` is substituted only here (#2447).
        if explicit_arity_ok && self.errors.len() == errors_before_call {
            self.retain_checked_argument_projections(info, args, &type_bindings, call_span);
            self.retain_body_ir_call_arguments(
                info,
                args,
                &type_bindings,
                call_span,
                callee_identity.as_ref(),
                !explicit_type_args.is_empty(),
            );
        }
        if explicit_type_args.is_empty() && self.errors.len() == errors_before_call {
            self.refuse_unsettled_call_type_params(
                OpenTypeParamCall {
                    callee: func_name,
                    method: false,
                    declaration: callee_identity.as_ref(),
                    type_params: &info.type_params,
                    bound_details: &info.type_param_bound_details,
                    params: &info.params,
                    return_type: &info.return_type,
                    args,
                    bindings: &type_bindings,
                    span: call_span,
                },
                false,
            );
        }
        if explicit_arity_ok && self.errors.len() == errors_before_call {
            self.retain_body_ir_parameter_requirements(&resolved_params, args, callee_identity.as_ref());
            let templates =
                self.contextual_parameter_templates(&resolved_params, callee_identity.as_ref(), &info.params);
            for ((expression, expected), (_, template)) in Self::arguments_with_parameter_types(&resolved_params, args)
                .into_iter()
                .zip(Self::arguments_with_parameter_types(&templates, args))
            {
                self.retain_contextual_literal_type(expression, expected, callee_identity.as_ref(), Some(template));
            }
            self.retain_declared_nominal_result(call_span, &info.return_type, &type_bindings, callee_identity.as_ref());
            let source = self.generic_result_source(&info.return_type, &info.params, &[], &type_bindings);
            self.record_explicit_input_call(callee_identity.as_ref(), &resolved_params, None, source, call_span);
        }
        // Expression checking reads a closed native frozen result through its source frozen view.
        if info.type_params.iter().any(|binder| {
            crate::typechecker::signature_projections::demands_argument_projection(&info.return_type, binder)
        }) {
            // The projected header is the public result contract. Inferred body storage can still describe a
            // wrapper's deferred lexical parameter, which has no place in the caller's frame.
            let result = self.close_argument_model_result(&info.return_type, &type_bindings, call_span);
            self.type_info
                .calls
                .inferred_call_result_types
                .insert(call_span, result.clone());
            self.type_info
                .calls
                .body_ir_call_result_types
                .insert(call_span, result.clone());
            return result;
        }
        let result = self
            .type_info
            .calls
            .body_ir_call_result_types
            .get(&call_span)
            .or_else(|| self.type_info.calls.inferred_call_result_types.get(&call_span))
            .map(crate::typechecker::native_storage::source_frozen_view)
            .unwrap_or_else(|| substitute_resolved_type(&info.return_type, &type_bindings));
        self.expand_type_aliases(result)
    }
}
