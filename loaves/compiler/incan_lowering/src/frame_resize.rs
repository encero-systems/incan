//! Declare the exact native resize selected by the checked scalar source and output carrier.

use incan_lang::lang::builtins::BuiltinMethodId;
use incan_lang::lang::types::numerics::{NumericResizeMethodId, NumericTypeId};
use incan_mir_plan_native::{EnumDeclaration, ExternalFunction, SourceSpan};
use incan_semantics_core::body_ir::{ArgumentElement, Body, Callee, Constant, Operand, Place, TypedNumericConstant};
use incan_semantics_core::{IncanPrimitiveType, IncanType};
use internal_models_native::namespace_nominal_records::NativeCallFacts;

use crate::frame_collection_uses::selected_field_type;
use crate::frame_native_operands::checked_operand;
use crate::function_frames::FrameSelection;
use crate::nominal_frames::whole_slot;
use crate::{options::retained_carrier_layout, resize, types::primitive_type};

/// Retain the checked registry operation, exact scalar representation and whole result slot.
pub(crate) fn checked_resize(
    body: &Body,
    callee: &Callee,
    arguments: &[ArgumentElement],
    destination: Option<&Place>,
    start: usize,
) -> Option<NativeCallFacts> {
    let (Callee::Method(method), [receiver]) = (callee, arguments) else {
        return None;
    };
    let BuiltinMethodId::NumericResize(number, _) = method.builtin_operation()? else {
        return None;
    };
    if !method.has_valid_builtin_selection() {
        return None;
    }
    let receiver = receiver.as_one()?;
    let source = if number == NumericTypeId::F64 {
        exact_f64_source(body, receiver)?
    } else {
        IncanPrimitiveType::Numeric(number)
    };
    let call = NativeCallFacts {
        target: method.canonical.as_ref()?.clone(),
        arguments: vec![IncanType::Primitive(source)],
        receiver: None,
        trait_arguments: None,
        future_site: None,
        result: Some(whole_slot(destination?)?),
        operands: checked_operand(0, receiver).into_iter().collect(),
        defaults: Vec::new(),
        native_constructor: false,
        start,
    };
    call.numeric_resize()?;
    Some(call)
}

/// A source float and a sized f64 retain distinct native carriers at this boundary.
fn exact_f64_source(body: &Body, receiver: &Operand) -> Option<IncanPrimitiveType> {
    match receiver {
        Operand::Constant(Constant::Float(_) | Constant::TypedNumeric(TypedNumericConstant::F64 { .. })) => {
            Some(IncanPrimitiveType::Float)
        }
        Operand::Place(read) => {
            let IncanType::Primitive(source) = &body.locals.get(whole_slot(&read.place)?)?.ty else {
                return None;
            };
            Some(source.clone())
        }
        _ => None,
    }
}

/// Close the checked output and share the native helper signature with the emitter.
pub(crate) fn declare_resize(
    frame: &FrameSelection<'_>,
    call: &NativeCallFacts,
    policy: NumericResizeMethodId,
    source: &IncanPrimitiveType,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
) -> Result<ExternalFunction, String> {
    let slot = call.result.ok_or("checked resize lost its result slot")?;
    let result = selected_field_type(frame, slot, &[], intrinsics)?;
    let carrier =
        retained_carrier_layout(frame.program.enums.len(), intrinsics, &result).map(|(_, declaration)| declaration);
    let target = resize::resize_destination(policy, &result, carrier)?;
    resize::resize_declaration(policy, primitive_type(source)?, target, result, span)
}
