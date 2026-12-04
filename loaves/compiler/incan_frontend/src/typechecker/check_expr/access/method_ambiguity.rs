//! The diagnostic for a method call that leaves several trait-backed candidates tied (RFC 025, "Method
//! disambiguation"): it names every candidate by its trait instantiation and offers only the fixes that can work.

use super::{CallableParam, CompileError, MethodCandidate, ResolvedType, Span, TypeChecker, errors};
use crate::typechecker::ResolvedMethodDispatch;

impl TypeChecker {
    /// The ambiguity a call to `method` on `receiver` reports when the candidates `tied` remain after its arguments and
    /// expected type were weighed. Every route that resolves a method through trait adoptions, generic bounds or a
    /// trait-typed receiver reports its ambiguity here.
    ///
    /// The candidates are named in the order of the adoptions or bounds they come from. The fixes are decided from the
    /// candidates: their arguments can select one when their parameter types differ (rule 1), an expected result type
    /// when their result types differ (rule 2), and when neither differs only a generic bound that names one
    /// instantiation can (rule 3), for a method called on a value.
    pub(super) fn ambiguous_method_call(
        &self,
        method: &str,
        tied: &[MethodCandidate],
        receiver: &ResolvedType,
        span: Span,
    ) -> CompileError {
        let mut ordered = tied.iter().collect::<Vec<_>>();
        ordered.sort_by_key(|candidate| candidate.adoption.unwrap_or(usize::MAX));
        let names = ordered
            .iter()
            .map(|candidate| self.candidate_instantiation(candidate, receiver))
            .collect::<Vec<_>>();
        let signatures = ordered
            .iter()
            .map(|candidate| self.method_types_substituting_call_site_self(&candidate.info, receiver))
            .collect::<Vec<_>>();
        let (first_params, first_result) = &signatures[0];
        let arguments = signatures
            .iter()
            .any(|(params, _)| !same_parameter_types(params, first_params));
        let expected_result = signatures.iter().any(|(_, result)| result != first_result);
        // A bound selects a method called on a value of the bounded parameter; a method without a receiver has no
        // such call, so it gets no bound hint.
        let instance_method = ordered[0].info.receiver.is_some();
        let call_args = if first_params.is_empty() { "" } else { "..." };
        let signature = format!(
            "def {}_of[T with {}](value: T) -> {}",
            method.trim_matches('_'),
            names[0],
            self.diagnostic_source_type(first_result)
        );
        let call = format!("value.{method}({call_args})");
        let bound = (!arguments && !expected_result && instance_method).then_some(errors::AmbiguousMethodBound {
            signature: &signature,
            call: &call,
            instantiation: &names[0],
        });
        let fixes = errors::AmbiguousMethodFixes {
            arguments,
            expected_result,
            bound,
        };
        errors::ambiguous_trait_method_call(method, &names, fixes, span)
    }

    /// A candidate's trait instantiation as the program spells it, such as `Tag[int]`; a method the receiver declares
    /// without a trait is named by the receiver's type.
    fn candidate_instantiation(&self, candidate: &MethodCandidate, receiver: &ResolvedType) -> String {
        match &candidate.dispatch {
            Some(ResolvedMethodDispatch::Trait {
                trait_name, type_args, ..
            }) => {
                let instantiation = if type_args.is_empty() {
                    ResolvedType::Named(trait_name.clone())
                } else {
                    ResolvedType::Generic(trait_name.clone(), type_args.clone())
                };
                self.diagnostic_source_type(&instantiation)
            }
            None => self.diagnostic_source_type(receiver),
        }
    }
}

/// Whether two candidates' parameters take the same types in the same places.
fn same_parameter_types(left: &[CallableParam], right: &[CallableParam]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .all(|(left, right)| left.kind == right.kind && left.ty == right.ty)
}
