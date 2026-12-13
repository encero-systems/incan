//! Close the checked associated serde default with its concrete owner and native Result.

use incan_mir_plan_native::{
    Callee, EnumDeclaration, ExternalFunction, PlanType, SourceSpan, carrier_position, is_carrier_index,
};
use incan_semantics_core::body_ir::{ArgumentElement, NamedCallableTarget, Place};
use internal_models_native::namespace_nominal_records::NativeCallFacts;

use crate::frame_collection_uses::selected_field_type;
use crate::frame_native_operands::{checked_operand, declare_retained_operand};
use crate::function_frames::FrameSelection;
use crate::model_values::{deserialize_model_declaration, is_deserialize_result};
use crate::nominal_frames::whole_slot;
use crate::plan_indices::table_position;

/// Retain the checked static owner, one written text argument, and its result slot.
pub(crate) fn checked_call(
    target: &NamedCallableTarget,
    args: &[ArgumentElement],
    destination: Option<&Place>,
    start: usize,
) -> Option<NativeCallFacts> {
    let [argument] = args else { return None };
    if !target.type_args.is_empty() {
        return None;
    }
    Some(NativeCallFacts {
        target: target.canonical.as_ref()?.clone(),
        arguments: vec![target.receiver_type.as_ref()?.clone()],
        receiver: None,
        trait_arguments: None,
        future_site: None,
        result: Some(whole_slot(destination?)?),
        operands: vec![checked_operand(0, argument.as_one()?)?],
        defaults: Vec::new(),
        native_constructor: false,
        start,
    })
}

/// Publish the parser and the text it lends only after validating its concrete Result and model owner.
pub(crate) fn declare_call(
    frame: &FrameSelection<'_>,
    call: &NativeCallFacts,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<(), String> {
    let slot = call.result.ok_or("checked JSON parser lost its result slot")?;
    let arguments = crate::frame_call_types::close_arguments(frame, &call.arguments)?;
    let ([model], [input]) = (arguments.as_slice(), call.operands.as_slice()) else {
        return Err("invalid checked JSON parser owner or input".into());
    };
    let model = crate::layout_types::native_source_type(
        &frame.program.constructors,
        &frame.program.nominals,
        &frame.program.enums,
        frame.unions,
        model,
        intrinsics,
        frame.file,
    )?;
    let result = selected_field_type(frame, slot, &[], intrinsics)?;
    if !matches!(model, PlanType::Model(..))
        || !result_layout(&result, intrinsics).is_some_and(|layout| is_deserialize_result(layout, &model))
    {
        // The native body owns the diagnostic for an unsupported checked receiver or destination.
        return Ok(());
    }
    declare_retained_operand(frame, input, &PlanType::StringRef, intrinsics, span, externals, effects)?;
    externals.push(deserialize_model_declaration(model, result, span));
    Ok(())
}

/// Lend the exact carrier for the selected destination, without touching the executable.
fn result_layout<'a>(result: &PlanType, intrinsics: &'a [EnumDeclaration]) -> Option<&'a EnumDeclaration> {
    let PlanType::Enum(owner, _) = result else { return None };
    if !is_carrier_index(*owner) {
        return None;
    }
    intrinsics.get(table_position(carrier_position(*owner)))
}
