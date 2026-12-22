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
    let (parameters, return_type) = match method {
        FloatMethodId::Powf if width == "f64" => (vec![receiver.clone(), receiver.clone()], receiver.clone()),
        FloatMethodId::Abs if width == "f64" => (vec![receiver.clone()], PlanType::Float),
        FloatMethodId::IsFinite | FloatMethodId::IsNan => (vec![receiver.clone()], PlanType::Bool),
        _ => return None,
    };
    Some(ExternalFunction {
        path: format!("{width}::{}", as_str(method)),
        type_arguments: Vec::new(),
        parameters,
        return_type,
        span: span.clone(),
    })
}
