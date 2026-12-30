//! Select the native declaration of a float method.

use incan_lang::lang::surface::float_methods::{FloatMethodId, as_str};
use incan_mir_plan_native::{ExternalFunction, PlanType, SourceSpan};

/// Select the precise native member ABI, using the checked rather than the spelled carrier of a binary64 value.
pub(crate) fn select(method: FloatMethodId, receiver: &PlanType, span: &SourceSpan) -> Option<ExternalFunction> {
    let width = match receiver {
        PlanType::F32 => "f32",
        PlanType::Float | PlanType::F64 => "f64",
        _ => return None,
    };
    let predicate = matches!(
        method,
        FloatMethodId::IsFinite | FloatMethodId::IsNan | FloatMethodId::IsInfinite
    );
    let (width, input) = if predicate {
        (width, receiver.clone())
    } else {
        ("f64", PlanType::Float)
    };
    let parameters = match method {
        FloatMethodId::Powf => vec![input.clone(), input],
        FloatMethodId::Powi => vec![input, PlanType::I32],
        _ => vec![input],
    };
    let return_type = if predicate { PlanType::Bool } else { PlanType::Float };
    Some(ExternalFunction {
        loan_contract: Default::default(),
        path: format!("{width}::{}", as_str(method)),
        type_arguments: Vec::new(),
        parameters,
        return_type,
        span: span.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::{FloatMethodId, PlanType, select};

    /// Every checked float method selects a native declaration at either admitted receiver width.
    #[test]
    fn registered_float_methods_have_native_declarations() -> Result<(), String> {
        let span = incan_mir_plan_native::source_span("float_methods.incn", 1, 1);
        for method in incan_lang::lang::surface::float_methods::FLOAT_METHODS {
            for receiver in [PlanType::F32, PlanType::Float] {
                let selected = select(method.id, &receiver, &span)
                    .ok_or_else(|| format!("missing {} on {receiver:?}", method.canonical))?;
                let predicate = matches!(
                    method.id,
                    FloatMethodId::IsFinite | FloatMethodId::IsNan | FloatMethodId::IsInfinite
                );
                assert_eq!(
                    selected.return_type,
                    if predicate { PlanType::Bool } else { PlanType::Float }
                );
                assert_eq!(
                    selected.parameters.len(),
                    match method.id {
                        FloatMethodId::Powi | FloatMethodId::Powf => 2,
                        _ => 1,
                    }
                );
            }
        }
        Ok(())
    }
}
