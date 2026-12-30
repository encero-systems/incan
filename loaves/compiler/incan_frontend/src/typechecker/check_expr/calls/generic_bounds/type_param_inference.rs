//! Type parameter inference from source callables and bounds, written type arguments, and bound errors.

use super::{
    CallArg, CallableParam, CompileError, ResolvedType, Span, Spanned, TraitId, Type, TypeArgumentOrigin, TypeChecker,
    builtin_traits, derives, errors, is_hash_key_bound, substitute_resolved_type,
};
use crate::typechecker::hash_key_inference::{comparison_requirement, inferred_operator, operator_requirement_refusal};
use incan_lang::interop::capabilities::is_rust_callable_capability_bound;

impl TypeChecker {
    /// Project a callable bound into the contextual function type used to check a callback argument.
    pub(super) fn contextualize_source_callable_params(
        &mut self,
        params: &[CallableParam],
        args: &[CallArg],
        bound_details: &std::collections::HashMap<String, Vec<crate::symbols::TypeBoundInfo>>,
        bindings: &std::collections::HashMap<String, ResolvedType>,
    ) -> Vec<CallableParam> {
        let closure_params = Self::closure_argument_param_indexes(args, params);
        params
            .iter()
            .enumerate()
            .map(|(index, param)| {
                let generic_name = match &param.ty {
                    ResolvedType::TypeVar(name) | ResolvedType::Named(name) => Some(name.as_str()),
                    _ => None,
                };
                let ty = if closure_params.contains_key(&index)
                    && let Some(signature) = generic_name
                        .and_then(|name| bound_details.get(name))
                        .and_then(|bounds| self.source_callable_signature(bounds, bindings))
                {
                    signature
                } else {
                    param.ty.clone()
                };
                CallableParam {
                    name: param.name.clone(),
                    ty,
                    surface_type_name: param.surface_type_name.clone(),
                    kind: param.kind,
                    has_default: param.has_default,
                    is_partial_preset: param.is_partial_preset,
                    is_mut: param.is_mut,
                }
            })
            .collect()
    }

    /// Map direct closure arguments to their bound normal parameter indexes.
    pub(super) fn closure_argument_param_indexes(
        args: &[CallArg],
        params: &[CallableParam],
    ) -> std::collections::HashMap<usize, Span> {
        let normal_indexes = params
            .iter()
            .enumerate()
            .filter_map(|(index, param)| (param.kind.accepts_position() && !param.is_partial_preset).then_some(index))
            .collect::<Vec<_>>();
        let mut positional_index = 0usize;
        let mut closure_params = std::collections::HashMap::new();
        for arg in args {
            match arg {
                CallArg::Positional(expr) => {
                    if matches!(expr.node, crate::ast::Expr::Closure(_, _))
                        && let Some(param_index) = normal_indexes.get(positional_index)
                    {
                        closure_params.insert(*param_index, expr.span);
                    }
                    positional_index += 1;
                }
                CallArg::Named(name, expr) if matches!(expr.node, crate::ast::Expr::Closure(_, _)) => {
                    if let Some((index, _)) = params
                        .iter()
                        .enumerate()
                        .find(|(_, param)| param.kind.accepts_keyword() && param.name() == Some(name.node.as_str()))
                    {
                        closure_params.insert(index, expr.span);
                    }
                }
                CallArg::Named(_, _) | CallArg::PositionalUnpack(_) | CallArg::KeywordUnpack(_) => {}
            }
        }
        closure_params
    }

    /// Bind a contextualized callback's owning type parameter to the concrete closure type inferred for the argument.
    pub(super) fn seed_contextual_callable_type_param_bindings(
        &self,
        params: &[CallableParam],
        args: &[CallArg],
        arg_types: &[ResolvedType],
        bindings: &mut std::collections::HashMap<String, ResolvedType>,
    ) {
        let normal_params = params
            .iter()
            .filter(|param| param.kind.accepts_position() && !param.is_partial_preset)
            .collect::<Vec<_>>();
        let mut positional_index = 0usize;
        for (arg, arg_type) in args.iter().zip(arg_types) {
            let param = match arg {
                CallArg::Positional(_) => {
                    let param = normal_params.get(positional_index).copied();
                    positional_index += 1;
                    param
                }
                CallArg::Named(name, _) => params
                    .iter()
                    .find(|param| param.kind.accepts_keyword() && param.name() == Some(name.node.as_str())),
                CallArg::PositionalUnpack(_) | CallArg::KeywordUnpack(_) => None,
            };
            let Some(param) = param else {
                continue;
            };
            if matches!(Self::call_arg_expr(arg).node, crate::ast::Expr::Closure(_, _))
                && let ResolvedType::TypeVar(name) | ResolvedType::Named(name) = &param.ty
            {
                bindings.insert(name.clone(), arg_type.clone());
            }
        }
    }

    /// Resolve a binder's callable bound to the contextual signature for checking a supplied value.
    pub(in crate::typechecker::check_expr) fn source_callable_signature(
        &self,
        bounds: &[crate::symbols::TypeBoundInfo],
        bindings: &std::collections::HashMap<String, ResolvedType>,
    ) -> Option<ResolvedType> {
        if let Some(bound) = bounds.iter().find(|bound| self.is_callable_bound(bound)) {
            let [signature @ ResolvedType::Function(..)] = bound.type_args.as_slice() else {
                return None;
            };
            return Some(substitute_resolved_type(signature, bindings));
        }
        let marker = bounds
            .iter()
            .find(|bound| is_rust_callable_capability_bound(&bound.name))?;
        let parameters = marker
            .type_args
            .iter()
            .map(|ty| CallableParam::positional(substitute_resolved_type(ty, bindings)))
            .collect();
        Some(ResolvedType::Function(parameters, Box::new(ResolvedType::Unknown)))
    }

    /// Return the concrete callable signature arguments represented by one function or nominal callable object.
    pub(super) fn source_callable_signature_args(
        &self,
        actual: &ResolvedType,
        bound: &crate::symbols::TypeBoundInfo,
    ) -> Option<Vec<ResolvedType>> {
        let args = match actual {
            ResolvedType::Function(..) => vec![actual.clone()],
            ResolvedType::Named(type_name) => self.unique_nominal_trait_arguments(type_name, &[], bound)?,
            ResolvedType::Generic(type_name, type_args) => {
                self.unique_nominal_trait_arguments(type_name, type_args, bound)?
            }
            ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) => {
                return self.source_callable_signature_args(inner, bound);
            }
            _ => return None,
        };
        matches!(args.as_slice(), [ResolvedType::Function(..)]).then_some(args)
    }

    /// Close dependent binders from checked callable signatures, iterable elements and nominal trait adoptions.
    /// A bound can depend on a binder another bound just closed; the finite pass count follows that dependency set.
    /// An unresolved seed does not substitute away its declaration binder before the bound's checked arguments can
    /// close it.
    pub(in crate::typechecker) fn infer_type_param_bindings_from_source_bounds(
        &self,
        bound_details: &std::collections::HashMap<String, Vec<crate::symbols::TypeBoundInfo>>,
        bindings: &mut std::collections::HashMap<String, ResolvedType>,
    ) {
        for _ in 0..=bound_details.len() {
            let previous = bindings.clone();
            for (type_param, bounds) in bound_details {
                let Some(actual) = bindings.get(type_param).cloned() else {
                    continue;
                };
                for bound in bounds {
                    let Some(arguments) = self.source_bound_arguments(&actual, bound) else {
                        continue;
                    };
                    if bound.type_args.len() != arguments.len() {
                        continue;
                    }
                    for (expected, actual) in bound.type_args.iter().zip(&arguments) {
                        let settled = bindings
                            .iter()
                            .filter(|(_, ty)| !matches!(ty, ResolvedType::Unknown | ResolvedType::CallSiteInfer))
                            .map(|(name, ty)| (name.clone(), ty.clone()))
                            .collect();
                        let expected = substitute_resolved_type(expected, &settled);
                        self.infer_type_param_bindings(&expected, actual, bindings);
                    }
                }
            }
            if *bindings == previous {
                break;
            }
        }
    }

    /// Read a bound's actual arguments from its existing semantic relation, preserving standard protocol identity.
    /// An active generic placeholder contributes only the arguments of its canonically matching declared bound.
    pub(super) fn source_bound_arguments(
        &self,
        actual: &ResolvedType,
        bound: &crate::symbols::TypeBoundInfo,
    ) -> Option<Vec<ResolvedType>> {
        if let Some(placeholder) = self.active_type_param_name(actual)
            && let Some(arguments) = self.innermost_type_param_bounds(placeholder).and_then(|bounds| {
                bounds
                    .iter()
                    .find(|active| self.type_bound_names_match(active, bound))
                    .map(|active| active.type_args.clone())
            })
        {
            return Some(arguments);
        }
        if self.is_callable_bound(bound) {
            return self.source_callable_signature_args(actual, bound);
        }
        if self.bound_is_builtin_trait(bound, TraitId::Iterable) {
            return self.iterable_protocol_element_type(actual).map(|element| vec![element]);
        }
        match actual {
            ResolvedType::Named(name) => self.unique_nominal_trait_arguments(name, &[], bound),
            ResolvedType::Generic(name, arguments) => self.unique_nominal_trait_arguments(name, arguments, bound),
            ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) => self.source_bound_arguments(inner, bound),
            ResolvedType::SelfType => self.unique_trait_self_bound_arguments(bound),
            _ => None,
        }
    }

    /// Infer concrete type bindings for generic type parameters from a parameter/argument type pair.
    ///
    /// This walks matching container structure recursively so constructor field checks and function calls can recover
    /// bindings such as `T -> String` from shapes like `Boxed[T]` versus `Boxed[String]`. Public-package aliases,
    /// provider-qualified spellings and the declaration carrier an imported module's signature names (`Box[T]` from
    /// `helpers`, against the caller's `Box[int]`) share that structure even when their names differ.
    /// Native re-exports compare by their shared identity; a source collection expands only when the native template
    /// needs its metadata-defaulted owner slots. Whole type parameters still bind the source argument unchanged, and
    /// a provisional unresolved seed can be closed by later structural evidence. Compatible arguments fill its open
    /// container slots while preserving every concrete checked leaf. An erased callable view and its
    /// supplier bind through the same keyword and positional slots used to check their compatibility.
    pub(in crate::typechecker) fn infer_type_param_bindings(
        &self,
        expected: &ResolvedType,
        actual: &ResolvedType,
        bindings: &mut std::collections::HashMap<String, ResolvedType>,
    ) {
        let expected_view = expected.stored_callable_signature();
        let actual_view = actual.stored_callable_signature();
        if (expected_view.is_some() || actual_view.is_some())
            && let (ResolvedType::Function(required, result), ResolvedType::Function(supplied, supplied_result)) =
                (expected_view.unwrap_or(expected), actual_view.unwrap_or(actual))
        {
            if let Some(slots) = crate::symbols::callable_slot_projection(supplied, required) {
                for (parameter, slot) in required.iter().zip(slots) {
                    self.infer_type_param_bindings(&parameter.ty, &supplied[slot].ty, bindings);
                }
                self.infer_type_param_bindings(result, supplied_result, bindings);
            }
            return;
        }
        match expected {
            ResolvedType::TypeVar(name) => {
                bindings
                    .entry(name.clone())
                    .and_modify(|existing| {
                        if matches!(existing, ResolvedType::Unknown | ResolvedType::CallSiteInfer) {
                            *existing = actual.clone();
                        } else if !self.types_compatible(actual, existing) {
                            *existing = ResolvedType::Unknown;
                        } else if existing.has_inference_hole() {
                            crate::typechecker::check_expr::fill_open_result_parts(existing, actual, true);
                        }
                    })
                    .or_insert_with(|| actual.clone());
            }
            ResolvedType::Generic(name, expected_args) => {
                if let ResolvedType::Generic(actual_name, actual_args) = actual
                    && (self.source_type_names_same_declaration(name, actual_name)
                        || (name.contains("::")
                            && actual_name.contains("::")
                            && self.rust_native_type_identity_path(name)
                                == self.rust_native_type_identity_path(actual_name))
                        || self
                            .module_qualified_nominals_compatible(
                                &ResolvedType::Named(name.clone()),
                                &ResolvedType::Named(actual_name.clone()),
                            )
                            .unwrap_or(false))
                {
                    for (e, a) in expected_args.iter().zip(actual_args.iter()) {
                        self.infer_type_param_bindings(e, a, bindings);
                    }
                } else if let Some(canonical) = self.rust_template_canonical_path(name)
                    && let Some(expanded) = self.rust_inference_owner_for_template(&canonical, actual)
                {
                    let template = ResolvedType::Generic(canonical, expected_args.clone());
                    self.infer_type_param_bindings(&template, &expanded, bindings);
                }
            }
            ResolvedType::Function(expected_params, expected_ret) => {
                if let ResolvedType::Function(actual_params, actual_ret) = actual {
                    for (e, a) in expected_params.iter().zip(actual_params.iter()) {
                        self.infer_type_param_bindings(&e.ty, &a.ty, bindings);
                    }
                    self.infer_type_param_bindings(expected_ret, actual_ret, bindings);
                }
            }
            ResolvedType::TypeToken(expected_inner) => {
                if let ResolvedType::TypeToken(actual_inner) = actual {
                    self.infer_type_param_bindings(expected_inner, actual_inner, bindings);
                }
            }
            ResolvedType::Tuple(expected_items) => {
                if let ResolvedType::Tuple(actual_items) = actual {
                    for (e, a) in expected_items.iter().zip(actual_items.iter()) {
                        self.infer_type_param_bindings(e, a, bindings);
                    }
                }
            }
            ResolvedType::FrozenList(inner) => {
                if let ResolvedType::FrozenList(actual_inner) = actual {
                    self.infer_type_param_bindings(inner, actual_inner, bindings);
                }
            }
            ResolvedType::FrozenSet(inner) => {
                if let ResolvedType::FrozenSet(actual_inner) = actual {
                    self.infer_type_param_bindings(inner, actual_inner, bindings);
                }
            }
            ResolvedType::FrozenDict(k, v) => {
                if let ResolvedType::FrozenDict(actual_k, actual_v) = actual {
                    self.infer_type_param_bindings(k, actual_k, bindings);
                    self.infer_type_param_bindings(v, actual_v, bindings);
                }
            }
            ResolvedType::Ref(inner) => {
                if let ResolvedType::Ref(actual_inner) = actual {
                    self.infer_type_param_bindings(inner, actual_inner, bindings);
                } else if let ResolvedType::RefMut(actual_inner) = actual {
                    self.infer_type_param_bindings(inner, actual_inner, bindings);
                }
            }
            ResolvedType::RefMut(inner) => {
                if let ResolvedType::RefMut(actual_inner) = actual {
                    self.infer_type_param_bindings(inner, actual_inner, bindings);
                }
            }
            _ => {}
        }
    }

    /// Render explicit call-site type arguments as the call spelled them, for arity diagnostics.
    pub(in crate::typechecker::check_expr) fn written_type_args(explicit_type_args: &[Spanned<Type>]) -> Vec<String> {
        explicit_type_args
            .iter()
            .map(|type_arg| type_arg.node.to_string())
            .collect()
    }

    /// Enclose the written type arguments for a call-site diagnostic, falling back to the call when none were written.
    pub(in crate::typechecker::check_expr) fn explicit_type_argument_span(
        explicit_type_args: &[Spanned<Type>],
        call_span: Span,
    ) -> Span {
        match explicit_type_args {
            [] => call_span,
            [only] => only.span,
            [first, .., last] => first.span.merge(last.span),
        }
    }

    /// Classify where the bindings a bound check sees came from: an explicit bracket list or inference.
    pub(in crate::typechecker::check_expr) fn type_argument_origin(
        explicit_type_args: &[Spanned<Type>],
    ) -> TypeArgumentOrigin {
        if explicit_type_args.is_empty() {
            TypeArgumentOrigin::Inferred
        } else {
            TypeArgumentOrigin::Explicit
        }
    }

    /// Return the display rule's refusal for a type argument that fails a `Display` bound, or `None` for any other
    /// bound or for a type argument the ordinary bound refusal describes (#1748).
    pub(super) fn unsatisfied_display_bound(
        &self,
        func_name: &str,
        type_param: &str,
        bound: &str,
        actual_ty: &ResolvedType,
        call_span: Span,
    ) -> Option<CompileError> {
        if builtin_traits::from_str(bound) != Some(TraitId::Display) {
            return None;
        }
        self.display_bound_refusal(func_name, type_param, actual_ty, call_span)
    }

    /// Return the refusal for a type argument that is the caller's own type parameter, declared with a bound of the
    /// required name that names another declaration. Its hint names the declaration to bound it with, never the
    /// bound it already declares.
    fn bound_naming_another_declaration(
        &self,
        func_name: &str,
        type_param: &str,
        bound: &crate::symbols::TypeBoundInfo,
        bindings: &std::collections::HashMap<String, ResolvedType>,
        actual_ty: &ResolvedType,
        call_span: Span,
    ) -> Option<CompileError> {
        let actual = self.active_type_param_name(actual_ty)?;
        let required = Self::type_bound_source_name(bound);
        let declared = self
            .innermost_type_param_bounds(actual)?
            .iter()
            .any(|declared| Self::type_bound_source_name(declared) == required);
        declared.then(|| {
            errors::generic_bound_names_another_declaration(
                func_name,
                type_param,
                &self.type_bound_display(bound, bindings),
                actual,
                bound.module_path.as_ref().map(|path| path.join(".")).as_deref(),
                call_span,
            )
        })
    }

    /// Check resolved type arguments against the callee's requirements. A project's own calls may use body
    /// inference, and a compiled package needs a bound established by the caller's declaration.
    ///
    /// An `Eq` or `Hash` bound the provider inferred from its body (a compiled library's hashed type parameter, #1758)
    /// is refused with `INCAN-T0114`: a concrete type argument only when it is known to lack the derive, as for a
    /// callee of this checker's own modules, and the caller's own type parameter unless its declaration carries the
    /// bound.
    pub(in crate::typechecker::check_expr) fn emit_explicit_bound_errors(
        &mut self,
        (func_name, project_source): (&str, bool),
        bounds_by_param: &std::collections::HashMap<String, Vec<String>>,
        bound_details_by_param: &std::collections::HashMap<String, Vec<crate::symbols::TypeBoundInfo>>,
        bindings: &std::collections::HashMap<String, ResolvedType>,
        arguments: &[(&Spanned<crate::ast::Expr>, &ResolvedType)],
        actual_origin: TypeArgumentOrigin,
        call_span: Span,
    ) {
        for (type_param, bounds) in bounds_by_param {
            let Some(actual_ty) = bindings.get(type_param) else {
                continue;
            };
            if let Some(details) = bound_details_by_param.get(type_param)
                && !details.is_empty()
            {
                self.emit_inferred_hash_bound_errors(
                    (func_name, project_source),
                    type_param,
                    actual_ty,
                    details,
                    bindings,
                    call_span,
                );
                for bound in details
                    .iter()
                    .filter(|bound| !(bound.inferred && is_hash_key_bound(bound)))
                {
                    if bound.type_args.is_empty()
                        && let Some(marker) = self.native_thread_marker(&bound.name)
                        && self.native_thread_safety_evidence(actual_ty, marker).1
                    {
                        self.errors.push(errors::rust_thread_safety_evidence_missing(
                            &self.diagnostic_type(actual_ty),
                            marker,
                            call_span,
                        ));
                        continue;
                    }
                    let value_evidence =
                        match self.checked_native_bound_argument(type_param, actual_ty, bound, bindings, arguments) {
                            Ok(proof) => proof,
                            Err(missing) => {
                                self.errors.push(errors::rust_trait_evidence_missing(
                                    &self.diagnostic_source_type(actual_ty),
                                    &self.type_bound_display(bound, bindings),
                                    &missing,
                                    call_span,
                                ));
                                continue;
                            }
                        };
                    let satisfies = if let Some(satisfies) = value_evidence {
                        satisfies
                    } else if project_source {
                        self.type_satisfies_explicit_bound_info(actual_ty, bound, bindings)
                    } else {
                        self.type_argument_satisfies_declared_bound_info(actual_ty, bound, bindings)
                    };
                    if satisfies && inferred_operator(bound) == Some(incan_lang::lang::operators::OperatorId::In) {
                        self.note_membership_operand(actual_ty, call_span);
                    }
                    if !satisfies {
                        if let Some(operator) = inferred_operator(bound) {
                            let error = operator_requirement_refusal(
                                func_name,
                                type_param,
                                &self.diagnostic_type(actual_ty),
                                operator,
                                call_span,
                            );
                            let error = if let Some(derive) = comparison_requirement(operator) {
                                self.explain_comparison_bound(error, actual_ty, derives::as_str(derive))
                            } else {
                                error
                            };
                            self.errors.push(error);
                            continue;
                        }
                        let error = self
                            .bound_naming_another_declaration(
                                func_name, type_param, bound, bindings, actual_ty, call_span,
                            )
                            .or_else(|| {
                                self.unsatisfied_display_bound(func_name, type_param, &bound.name, actual_ty, call_span)
                            })
                            .unwrap_or_else(|| {
                                errors::generic_bound_not_satisfied(
                                    func_name,
                                    type_param,
                                    &self.type_bound_display(bound, bindings),
                                    self.generic_bound_target(&bound.name),
                                    &self.diagnostic_callable_argument(
                                        actual_ty,
                                        self.bound_has_callable_parameter_shape(bound),
                                    ),
                                    actual_origin,
                                    call_span,
                                )
                            });
                        let error = self.explain_comparison_bound(error, actual_ty, &bound.name);
                        let error = match bound.type_args.as_slice() {
                            [signature] if self.is_callable_bound(bound) => {
                                // The argument bound to the type parameter: the one of its type, or else the one
                                // closure whose inferred shape it took.
                                let closures = arguments
                                    .iter()
                                    .filter(|(value, _)| matches!(value.node, crate::ast::Expr::Closure(..)))
                                    .collect::<Vec<_>>();
                                let value = arguments
                                    .iter()
                                    .find(|(_, argument_ty)| *argument_ty == actual_ty)
                                    .or_else(|| (closures.len() == 1).then(|| closures[0]))
                                    .map(|(value, _)| *value);
                                let promised = substitute_resolved_type(signature, bindings);
                                self.explain_callable_default(error, &promised, actual_ty, value)
                            }
                            _ => error,
                        };
                        self.errors
                            .push(self.explain_stored_protocol_bound(error, actual_ty, bound));
                    }
                }
                continue;
            }
            for bound in bounds {
                if !self.type_satisfies_explicit_bound(actual_ty, bound) {
                    let error = self
                        .unsatisfied_display_bound(func_name, type_param, bound, actual_ty, call_span)
                        .unwrap_or_else(|| {
                            errors::generic_bound_not_satisfied(
                                func_name,
                                type_param,
                                bound,
                                self.generic_bound_target(bound),
                                &self.diagnostic_type(actual_ty),
                                actual_origin,
                                call_span,
                            )
                        });
                    self.errors.push(self.explain_comparison_bound(error, actual_ty, bound));
                }
            }
        }
    }

    /// Report inferred hash requirements with their original binder or concrete derive diagnostics.
    fn emit_inferred_hash_bound_errors(
        &mut self,
        (func_name, project_source): (&str, bool),
        type_param: &str,
        actual_ty: &ResolvedType,
        details: &[crate::symbols::TypeBoundInfo],
        bindings: &std::collections::HashMap<String, ResolvedType>,
        call_span: Span,
    ) {
        // Inferred hash requirements retain the hash-key diagnostic (#1758). A callable can carry either
        // bound individually when it forwards a written requirement from another source callable.
        let inferred_hash = details
            .iter()
            .filter(|bound| bound.inferred && is_hash_key_bound(bound))
            .collect::<Vec<_>>();
        if !inferred_hash.is_empty() {
            match self.active_type_param_name(actual_ty) {
                Some(placeholder) => self.refuse_type_parameter_without_hash_bounds(
                    (func_name, project_source),
                    type_param,
                    placeholder,
                    &inferred_hash,
                    bindings,
                    call_span,
                ),
                None => {
                    let required = inferred_hash
                        .iter()
                        .filter_map(|bound| derives::from_str(&bound.name))
                        .collect::<Vec<_>>();
                    self.refuse_type_argument_missing_hash_derives(
                        func_name, type_param, actual_ty, &required, call_span,
                    );
                }
            }
        }
    }

    /// Evaluate a native bound on the actual value at each direct parameter slot. A generic callable argument keeps
    /// its own environment here, even when other arguments have the same source function type.
    fn checked_native_bound_argument(
        &self,
        parameter: &str,
        ty: &ResolvedType,
        bound: &crate::symbols::TypeBoundInfo,
        bindings: &std::collections::HashMap<String, ResolvedType>,
        arguments: &[(&Spanned<crate::ast::Expr>, &ResolvedType)],
    ) -> Result<Option<bool>, String> {
        let Some((path, true)) = self.imported_native_bound(&bound.name) else {
            return Ok(None);
        };
        let mut values = arguments.iter().filter_map(|(value, template)| {
            let template = match *template {
                ResolvedType::Ref(inner) | ResolvedType::RefMut(inner) => inner.as_ref(),
                other => other,
            };
            matches!(template, ResolvedType::TypeVar(name) | ResolvedType::Named(name) if name == parameter)
                .then_some(*value)
        });
        let arguments = bound
            .type_args
            .iter()
            .map(|arg| substitute_resolved_type(arg, bindings))
            .collect::<Vec<_>>();
        let first = values.next();
        let mut proof = self.native_trait_value_proof(ty, path, &arguments, first);
        for value in values {
            if proof == Ok(Some(false)) {
                break;
            }
            let next = self.native_trait_value_proof(ty, path, &arguments, Some(value));
            proof = match (proof, next) {
                (_, Ok(Some(false))) => Ok(Some(false)),
                (Err(missing), _) | (_, Err(missing)) => Err(missing),
                (Ok(Some(true)), Ok(Some(true))) => Ok(Some(true)),
                _ => Ok(None),
            };
        }
        proof
    }
}
