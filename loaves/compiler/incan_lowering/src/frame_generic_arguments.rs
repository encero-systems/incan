//! Close source call operands against the retained checked generic signature.

use incan_mir_plan_native::{Callee, EnumDeclaration, ExternalFunction, SourceSpan};
use incan_semantics_core::body_ir::Body;
use internal_models_native::namespace_nominal_records::{NativeCallFacts, NativeOperandFacts};

use crate::call_arguments::declare_instantiated_parameter_type;
use crate::frame_native_operands::declare_retained_operand;
use crate::function_frames::FrameSelection;
use crate::traits::close_trait_dispatch_arguments;
use crate::type_parameters::{instantiated_signature_result, substitute};

/// Determine the bound operand types once before the closed callable is available for MIR demand.
pub(crate) fn declare_generic_source_operands(
    frame: &FrameSelection<'_>,
    callee: &Body,
    call: &NativeCallFacts,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<(), String> {
    let written = close_trait_dispatch_arguments(&frame.body.trait_default_instantiation, call.arguments.clone());
    let bound = written
        .iter()
        .map(|argument| substitute(argument, &frame.body.type_parameters, frame.type_arguments))
        .collect::<Result<Vec<_>, _>>()?;
    declare_bound_operands(
        frame,
        callee,
        call.ordinary_operands(),
        &bound,
        intrinsics,
        span,
        externals,
        effects,
    )
}

/// Close only the used parameter signatures, leaving the executable instance to its declaration owner.
#[allow(clippy::too_many_arguments)] // The retained binding and the two effect inventories share one frame.
pub(crate) fn declare_bound_operands(
    frame: &FrameSelection<'_>,
    callee: &Body,
    operands: &[NativeOperandFacts],
    bound: &[incan_semantics_core::IncanType],
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<(), String> {
    if operands.is_empty() {
        return Ok(());
    }
    let result = instantiated_signature_result(callee, bound)?;
    for input in operands {
        let parameter = callee
            .params
            .get(input.parameter)
            .ok_or("checked generic source operand lost its declared slot")?;
        let expected = declare_instantiated_parameter_type(
            frame.program,
            callee,
            parameter,
            bound,
            &result,
            frame.unions,
            intrinsics,
            frame.file,
        )?;
        declare_retained_operand(frame, input, &expected, intrinsics, span, externals, effects)?;
    }
    Ok(())
}
