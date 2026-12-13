//! Share the selected native float method's declaration between checked projection and emission.

use incan_lang::lang::builtins::{BuiltinMethodId, method_from_parts};
use incan_lang::lang::surface::float_methods::{FloatMethodId, as_str};
use incan_lang::lang::types::numerics::NumericTypeId;
use incan_mir_plan_native::{ExternalFunction, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{ArgumentElement, Body, Callee};
use incan_semantics_core::{
    HirSourceSpan, IncanPrimitiveType, IncanType, SemanticSourceTargetKind, SymbolNamespace, SymbolOrigin,
};
use internal_models_native::namespace_nominal_records::NativeCallFacts;

/// Retain the checked method identity and exact scalar storage selected by the receiver.
pub(crate) fn checked_call(
    body: &Body,
    callee: &Callee,
    arguments: &[ArgumentElement],
    start: usize,
) -> Option<NativeCallFacts> {
    let Callee::Method(target) = callee else { return None };
    let method = target.builtin_float()?;
    if !target.has_valid_builtin_selection() || method == FloatMethodId::Sqrt {
        return None;
    }
    let receiver = arguments.first()?.as_one()?;
    let source = match crate::runtime_calls::checked_scalar_type(body, receiver)? {
        PlanType::F32 => IncanPrimitiveType::Numeric(NumericTypeId::F32),
        PlanType::F64 => IncanPrimitiveType::Numeric(NumericTypeId::F64),
        PlanType::Float => IncanPrimitiveType::Float,
        _ => return None,
    };
    Some(NativeCallFacts {
        target: target.canonical.as_ref()?.clone(),
        arguments: vec![IncanType::Primitive(source)],
        receiver: None,
        trait_arguments: None,
        future_site: None,
        result: None,
        operands: Vec::new(),
        defaults: Vec::new(),
        native_constructor: false,
        start,
    })
}

/// Authenticate a retained builtin operation and resolve the same native ABI as the executable reader.
pub(crate) fn declare_call(call: &NativeCallFacts, span: &SourceSpan) -> Result<Option<ExternalFunction>, String> {
    let target = &call.target;
    if target.origin != SymbolOrigin::Builtin
        || target.namespace != SymbolNamespace::Member
        || target.kind != SemanticSourceTargetKind::Method
        || target.scope_discriminant.is_some()
        || target.declaration_span != HirSourceSpan::new(0, 0)
    {
        return Ok(None);
    }
    let Some((owner, member)) = target.declaration_name.split_once('.') else {
        return Ok(None);
    };
    let Some(BuiltinMethodId::Float(width, method)) = method_from_parts(owner, member) else {
        return Ok(None);
    };
    if method == FloatMethodId::Sqrt {
        return Ok(None);
    }
    let [IncanType::Primitive(source)] = call.arguments.as_slice() else {
        return Err("checked float method omitted its scalar storage".into());
    };
    let width_matches = match source {
        IncanPrimitiveType::Float => width == NumericTypeId::F64,
        IncanPrimitiveType::Numeric(kind) => *kind == width,
        _ => false,
    };
    if !width_matches {
        return Err("checked float method storage differs from its registry owner".into());
    }
    Ok(select(method, &crate::types::primitive_type(source)?, span))
}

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
