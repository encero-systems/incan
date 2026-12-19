//! Function overload selection and overload call validation.

use crate::diagnostics::CONSTRAINED_SCALAR_VALUE_CODE;

use super::{
    CallArg, CompileError, FunctionInfo, FunctionOverloadInfo, HashMap, ParamKind, ResolvedType, Span, Spanned, Type,
    TypeChecker, errors,
};

/// Facts available if a function candidate is the unique success at its conversion rank.
struct SelectedFunctionOverload {
    identity: Option<incan_semantics_core::CanonicalSymbolId>,
    result: ResolvedType,
    warnings: Vec<CompileError>,
    type_info: crate::typechecker::TypeCheckInfo,
    consumed_iterators: HashMap<String, Span>,
}

/// A recovery result with the diagnostics of the trial that checked its arguments.
struct RejectedFunctionOverload {
    result: ResolvedType,
    errors: Vec<CompileError>,
    warnings: Vec<CompileError>,
}

/// The diagnostic summary and the limited trial facts needed to explain a rejected call.
#[derive(Default)]
struct FunctionOverloadRefusals {
    signatures: Vec<(String, String)>,
    scalar: Option<RejectedFunctionOverload>,
    scalar_count: usize,
    nearest: Option<RejectedFunctionOverload>,
    nearest_matches_shape: bool,
}

impl FunctionOverloadRefusals {
    /// Retain the best non-scalar trial's own diagnostics and preserve the separate scalar-only recovery rule.
    fn retain(
        &mut self,
        candidate: RejectedFunctionOverload,
        signature: String,
        first_error: String,
        accepts_shape: impl FnOnce() -> bool,
    ) {
        self.signatures.push((signature, first_error));
        if candidate
            .errors
            .iter()
            .all(|error| error.stable_code() == Some(CONSTRAINED_SCALAR_VALUE_CODE))
        {
            self.scalar_count += 1;
            if self.scalar_count == 1 {
                self.scalar = Some(candidate);
            } else {
                self.scalar = None;
            }
        } else if !self.nearest_matches_shape {
            self.nearest_matches_shape = accepts_shape();
            if self.nearest_matches_shape || self.nearest.is_none() {
                self.nearest = Some(candidate);
            }
        }
    }

    /// Keep summary and argument diagnostics in their original order, using the checked result to suppress
    /// consequence errors after a terminal candidate refusal.
    fn publish(self, checker: &mut TypeChecker, name: &str, span: Span) -> ResolvedType {
        if let Some(scalar) = self.scalar {
            checker.errors.extend(scalar.errors);
            return scalar.result;
        }
        if self.signatures.len() > 1 {
            checker
                .errors
                .push(errors::no_overload_accepts_call(name, &self.signatures, span));
        }
        if self.scalar_count == 0
            && let Some(candidate) = self.nearest
        {
            checker.errors.extend(candidate.errors);
            checker.warnings.extend(candidate.warnings);
            return candidate.result;
        }
        ResolvedType::Unknown
    }
}

impl TypeChecker {
    /// Resolve a direct source overload call and publish only the selected declaration at the callee token.
    #[allow(clippy::too_many_arguments)] // The wrapper keeps overload inputs and the exact callee span distinct.
    pub(super) fn validate_direct_function_overload_call(
        &mut self,
        func_name: &str,
        overloads: &[FunctionOverloadInfo],
        type_args: &[Spanned<Type>],
        args: &[CallArg],
        span: Span,
        callee_span: Span,
        expected_return_ty: Option<&ResolvedType>,
    ) -> ResolvedType {
        self.validate_function_overload_call_with_callee_span(
            func_name,
            overloads,
            type_args,
            args,
            span,
            Some(callee_span),
            expected_return_ty,
        )
    }

    /// Resolve an overload call, optionally recording a direct callee reference after unique candidate selection.
    #[allow(clippy::too_many_arguments)] // Candidate selection consumes independent call and identity evidence axes.
    pub(in crate::typechecker::check_expr) fn validate_function_overload_call_with_callee_span(
        &mut self,
        func_name: &str,
        overloads: &[FunctionOverloadInfo],
        type_args: &[Spanned<Type>],
        args: &[CallArg],
        span: Span,
        callee_span: Option<Span>,
        expected_return_ty: Option<&ResolvedType>,
    ) -> ResolvedType {
        let error_start = self.errors.len();
        let warning_start = self.warnings.len();
        let baseline_type_info = self.type_info.clone();
        let baseline_consumed_iterators = self.consumed_iterator_bindings.clone();

        let mut selected = None;
        let mut match_count = 0;
        let mut best_needs_scalar_conversion = true;
        let mut refusals = FunctionOverloadRefusals::default();
        for overload in overloads {
            self.type_info = baseline_type_info.clone();
            self.consumed_iterator_bindings = baseline_consumed_iterators.clone();

            let identity = self.checked_overload_identity(overload);
            let (result, needs_scalar_conversion) = self.check_function_candidate(
                func_name,
                &overload.info,
                type_args,
                args,
                span,
                expected_return_ty,
                identity.clone(),
            );
            let warnings = self.warnings.split_off(warning_start);
            if let Some(first_error) = self.errors.get(error_start).map(|error| error.message.clone()) {
                let signature = self.overload_candidate_signature(func_name, &overload.info);
                refusals.retain(
                    RejectedFunctionOverload {
                        result,
                        errors: self.errors.split_off(error_start),
                        warnings,
                    },
                    signature,
                    first_error,
                    || Self::function_call_shape_accepts(&overload.info, type_args, args),
                );
                continue;
            }

            if !needs_scalar_conversion && best_needs_scalar_conversion {
                match_count = 0;
                best_needs_scalar_conversion = false;
            }
            if needs_scalar_conversion && !best_needs_scalar_conversion {
                continue;
            }
            match_count += 1;
            selected = (match_count == 1).then(|| SelectedFunctionOverload {
                identity,
                result,
                warnings,
                type_info: self.type_info.clone(),
                consumed_iterators: self.consumed_iterator_bindings.clone(),
            });
        }

        if let Some(candidate) = selected {
            self.type_info = candidate.type_info;
            self.consumed_iterator_bindings = candidate.consumed_iterators;
            self.warnings.extend(candidate.warnings);
            if let (Some(callee_span), Some(identity)) = (callee_span, candidate.identity) {
                self.type_info.record_resolved_identity(callee_span, identity);
            }
            return candidate.result;
        }
        self.type_info = baseline_type_info;
        self.consumed_iterator_bindings = baseline_consumed_iterators;
        if match_count == 0 {
            return refusals.publish(self, func_name, span);
        }
        self.errors.push(CompileError::type_error(
            format!("Call to overloaded function '{func_name}' is ambiguous"),
            span,
        ));
        ResolvedType::Unknown
    }

    /// Retain an overload's own provider identity, or the exact checked source declaration when it is local.
    /// An overload set's spelling never selects one member's ownership or generic contract.
    pub(super) fn checked_overload_identity(
        &self,
        candidate: &FunctionOverloadInfo,
    ) -> Option<incan_semantics_core::CanonicalSymbolId> {
        candidate.identity.clone().or_else(|| {
            self.type_info
                .declarations
                .function_bindings_by_span
                .get(&candidate.span)
                .and_then(|binding| binding.identity.clone())
        })
    }

    /// Render one overload candidate as source-shaped signature text for a rejection listing.
    ///
    /// The rendering is for diagnostics only: `name[T with Bound, U](x: int, *rest: str) -> float`. Parameter and
    /// return types use the checker's type display, and bounds use the same display the bound checker reports.
    pub(super) fn overload_candidate_signature(&self, func_name: &str, info: &FunctionInfo) -> String {
        let no_bindings = HashMap::new();
        let type_params = info
            .type_params
            .iter()
            .map(|param| {
                let bounds = info
                    .type_param_bound_details
                    .get(param)
                    .map(|bounds| {
                        bounds
                            .iter()
                            .map(|bound| self.type_bound_display(bound, &no_bindings))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                match bounds.as_slice() {
                    [] => param.clone(),
                    [single] => format!("{param} with {single}"),
                    many => format!("{param} with ({})", many.join(", ")),
                }
            })
            .collect::<Vec<_>>();
        let type_params = if type_params.is_empty() {
            String::new()
        } else {
            format!("[{}]", type_params.join(", "))
        };
        let params = info
            .params
            .iter()
            .map(|param| {
                let prefix = match param.kind {
                    ParamKind::Normal | ParamKind::PositionalOnly | ParamKind::KeywordOnly => "",
                    ParamKind::RestPositional => "*",
                    ParamKind::RestKeyword => "**",
                };
                let name = param.name.as_deref().unwrap_or("_");
                let default = if param.has_default { " = ..." } else { "" };
                format!("{prefix}{name}: {}{default}", self.diagnostic_type(&param.ty))
            })
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "{func_name}{type_params}({params}) -> {}",
            self.diagnostic_type(&info.return_type)
        )
    }

    /// Return whether one overload accepts the supplied generic and value-argument counts.
    pub(super) fn function_call_shape_accepts(
        info: &FunctionInfo,
        explicit_type_args: &[Spanned<Type>],
        args: &[CallArg],
    ) -> bool {
        if !explicit_type_args.is_empty() && explicit_type_args.len() != info.type_params.len() {
            return false;
        }
        let (fixed, required, accepts_extra) =
            info.params
                .iter()
                .fold((0, 0, false), |(fixed, required, accepts_extra), param| {
                    if param.kind.is_fixed() {
                        (fixed + 1, required + usize::from(!param.has_default), accepts_extra)
                    } else {
                        (
                            fixed,
                            required,
                            accepts_extra || matches!(param.kind, ParamKind::RestPositional | ParamKind::RestKeyword),
                        )
                    }
                });
        args.len() >= required && (accepts_extra || args.len() <= fixed)
    }
}
