//! Declare ordinary operands using the same concrete source method as native emission.

use incan_mir_plan_native::{Callee, EnumDeclaration, ExternalFunction, PlanType, SourceSpan};
use internal_models_native::namespace_nominal_records::NativeCallFacts;

use crate::call_arguments::declare_call_parameter_type;
use crate::frame_collection_uses::selected_field_type;
use crate::frame_native_operands::declare_retained_operand;
use crate::function_frames::FrameSelection;
use crate::method_calls::{nominal_owner, selected_method_body};
use crate::owner_implementations::owner_implementation;

/// Settle ordinary argument storage only after the checked receiver selects an exact source method.
pub(crate) fn declare_method_operands(
    frame: &FrameSelection<'_>,
    call: &NativeCallFacts,
    receiver: usize,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<bool, String> {
    let source = selected_method_receiver(frame, call, receiver, intrinsics)?;
    let Some(owner) = nominal_owner(frame.module, &source) else {
        return Ok(false);
    };
    let selected = owner_implementation(
        frame.module,
        Some(&call.target),
        Some(&call.target.declaration_name),
        None,
        &owner,
    )?;
    let Some(position) = selected_method_body(frame.module, frame.program, &selected, &owner, intrinsics)? else {
        return Ok(false);
    };
    let method = &frame.module.bodies[position];
    if !method.type_parameters.is_empty() || selected.adoption.is_some() {
        return Ok(false);
    }
    for input in call.ordinary_operands() {
        let parameter = method
            .params
            .get(input.parameter)
            .ok_or("checked method lost its ordinary operand slot")?;
        let expected = declare_call_parameter_type(
            frame.program,
            method.into(),
            parameter,
            frame.unions,
            intrinsics,
            frame.file,
        )?;
        declare_retained_operand(frame, input, &expected, intrinsics, span, externals, effects)?;
    }
    Ok(true)
}

/// Read the concrete receiver carrier from its retained whole slot or canonical checked projection.
pub(crate) fn selected_method_receiver(
    frame: &FrameSelection<'_>,
    call: &NativeCallFacts,
    receiver: usize,
    intrinsics: &[EnumDeclaration],
) -> Result<PlanType, String> {
    use internal_models_native::namespace_nominal_records::CheckedOperandAccess;
    match call.receiver_operand() {
        Some(operand) if operand.access == CheckedOperandAccess::Payload => {
            crate::frame_payload_reads::selected_payload_type(frame, receiver, operand, intrinsics)
        }
        Some(operand) => selected_field_type(frame, receiver, &operand.fields, intrinsics),
        None => selected_field_type(frame, receiver, &[], intrinsics),
    }
}
