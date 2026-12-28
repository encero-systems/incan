//! Refuse a concrete destination that would reinterpret an already completed absent payload.

use super::{ResolvedType, Span, TypeChecker, errors};

impl TypeChecker {
    /// A carrier built with an absent payload has its own native layout. A later concrete destination cannot
    /// change that layout or insert a value into its absent channel; the constructor needs context before completion.
    /// Scalar Never still denotes an expression that never returns and remains admissible at every destination. No
    /// read or extraction is inferred here.
    pub(in crate::typechecker) fn refuse_uninhabited_payload_destination(
        &mut self,
        source: &ResolvedType,
        destination: &ResolvedType,
        span: Span,
    ) {
        if source == destination || matches!(source, ResolvedType::Never) {
            return;
        }
        // Alias expansion owns one temporary type only at a differing destination; payload values remain borrowed.
        let destination = self.expand_type_aliases(destination.clone());
        if !carrier_retypes_absent_payload(source, &destination) {
            return;
        }
        let refusal = errors::absent_payload_needs_context(
            &self.diagnostic_type(source),
            &self.diagnostic_type(&destination),
            span,
        );
        if self
            .errors
            .last()
            .is_none_or(|error| error.span != span || error.stable_code() != refusal.stable_code())
        {
            self.errors.push(refusal);
        }
    }
}

/// Compare materialized structural slots, including carriers in callable signatures, without reclassifying a
/// scalar Never result as an inference hole. References retain the referent's layout; a destination's optional wrapper
/// can be added without changing the source carrier.
fn carrier_retypes_absent_payload(source: &ResolvedType, destination: &ResolvedType) -> bool {
    match (source, destination) {
        (ResolvedType::Ref(inner) | ResolvedType::RefMut(inner), _) => {
            carrier_retypes_absent_payload(inner, destination)
        }
        (_, ResolvedType::Ref(inner) | ResolvedType::RefMut(inner)) => carrier_retypes_absent_payload(source, inner),
        (ResolvedType::Generic(left, values), ResolvedType::Generic(right, targets))
            if left == right && values.len() == targets.len() =>
        {
            values.iter().zip(targets).any(|(value, target)| {
                ((matches!(value, ResolvedType::Never) != matches!(target, ResolvedType::Never))
                    && !value.has_inference_hole()
                    && !target.has_inference_hole())
                    || carrier_retypes_absent_payload(value, target)
            })
        }
        (ResolvedType::Function(parameters, result), ResolvedType::Function(targets, output))
            if parameters.len() == targets.len() =>
        {
            carrier_retypes_absent_payload(result, output)
                || parameters
                    .iter()
                    .zip(targets)
                    .any(|(parameter, target)| carrier_retypes_absent_payload(&parameter.ty, &target.ty))
        }
        (ResolvedType::Tuple(values), ResolvedType::Tuple(targets)) if values.len() == targets.len() => values
            .iter()
            .zip(targets)
            .any(|(value, target)| carrier_retypes_absent_payload(value, target)),
        _ => destination
            .option_inner_type()
            .is_some_and(|inner| carrier_retypes_absent_payload(source, inner)),
    }
}
