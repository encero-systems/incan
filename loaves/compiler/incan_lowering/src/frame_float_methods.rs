//! Share the selected native float method's declaration between checked projection and emission.

use incan_lang::lang::builtins::{BuiltinMethodId, method_from_parts};
use incan_lang::lang::surface::float_methods::{FloatMethodId, as_str};
use incan_lang::lang::types::numerics::NumericTypeId;
use incan_mir_plan_native::{EnumDeclaration, ExternalFunction, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{ArgumentElement, Body, Callee};
use incan_semantics_core::{
    HirSourceSpan, IncanPrimitiveType, IncanType, SemanticSourceTargetKind, SymbolNamespace, SymbolOrigin,
};
use internal_models_native::namespace_nominal_records::{CheckedTextInput, NativeCallFacts};

use crate::function_frames::FrameSelection;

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
    let (arguments, operands) = match crate::runtime_calls::checked_scalar_type(body, receiver) {
        Some(ty) => {
            let source = match ty {
                PlanType::F32 => IncanPrimitiveType::Numeric(NumericTypeId::F32),
                PlanType::F64 => IncanPrimitiveType::Numeric(NumericTypeId::F64),
                PlanType::Float => IncanPrimitiveType::Float,
                _ => return None,
            };
            (vec![IncanType::Primitive(source)], Vec::new())
        }
        None => (
            Vec::new(),
            vec![crate::frame_indexed_fields::checked_indexed_method_receiver(receiver)?],
        ),
    };
    Some(NativeCallFacts {
        target: target.canonical.as_ref()?.clone(),
        arguments,
        receiver: None,
        trait_arguments: None,
        future_site: None,
        result: None,
        operands,
        defaults: Vec::new(),
        native_constructor: false,
        start,
    })
}

/// Authenticate a retained builtin operation and resolve the same native ABI as the executable reader.
pub(crate) fn declare_call(
    frame: &FrameSelection<'_>,
    call: &NativeCallFacts,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
) -> Result<Option<ExternalFunction>, String> {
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
    let source = match (call.arguments.as_slice(), call.operands.as_slice()) {
        ([IncanType::Primitive(source)], []) => crate::types::primitive_type(source)?,
        ([], [receiver]) => {
            let CheckedTextInput::Local { slot, .. } = receiver.value else {
                return Err("checked float method lost its projected storage".into());
            };
            crate::frame_indexed_fields::indexed_method_owner(frame, slot, receiver, intrinsics)?
        }
        _ => return Err("checked float method omitted its scalar storage".into()),
    };
    let width_matches = matches!(
        (width, &source),
        (NumericTypeId::F64, PlanType::Float | PlanType::F64) | (NumericTypeId::F32, PlanType::F32)
    );
    if !width_matches {
        return Err("checked float method storage differs from its registry owner".into());
    }
    Ok(select(method, &source, span))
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
