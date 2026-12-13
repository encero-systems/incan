//! Close source call operands against the retained checked generic signature.

use incan_mir_plan_native::{Callee, EnumDeclaration, ExternalFunction, PlanType, SourceSpan};
use incan_semantics_core::IncanInputAccess;
use incan_semantics_core::body_ir::Body;
use internal_models_native::namespace_nominal_records::NativeOperandFacts;

use crate::call_arguments::declare_instantiated_parameter_type;
use crate::frame_native_operands::declare_parameter_operand;
use crate::function_frames::FrameSelection;
use crate::type_parameters::instantiated_signature_result;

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
    mut selected: impl FnMut(&NativeOperandFacts, &PlanType, IncanInputAccess),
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
        selected(input, &expected, parameter.input_access);
        declare_parameter_operand(
            frame,
            input,
            (&expected, parameter.input_access),
            intrinsics,
            span,
            externals,
            effects,
        )?;
    }
    Ok(())
}
