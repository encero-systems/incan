//! Declare ordinary operands using the same concrete source method as native emission.

use std::collections::BTreeMap;

use incan_mir_plan_native::{Callee, EnumDeclaration, ExternalFunction, PlanType, SourceSpan};
use incan_semantics_core::{
    IncanInputAccess, IncanType,
    body_ir::{Body, BodyIrModule, LocalOrigin},
};
use internal_models_native::namespace_nominal_records::{CheckedOperandAccess, CheckedTextInput, NativeCallFacts};

use crate::call_arguments::declare_call_parameter_type;
use crate::frame_call_types::close_arguments;
use crate::frame_collection_uses::selected_field_type;
use crate::frame_native_operands::declare_parameter_operand;
use crate::function_frames::FrameSelection;
use crate::method_calls::selected_method_abi;
use crate::owner_implementations::{SelectedImplementation, owner_implementation};
use crate::program_context::ProgramContext;

/// Close the exact checked trait selection in the caller before resolving the receiving implementation.
pub(crate) fn selected_implementation(
    frame: &FrameSelection<'_>,
    call: &NativeCallFacts,
    owner: &PlanType,
) -> Result<SelectedImplementation, String> {
    let arguments = call
        .trait_arguments
        .as_deref()
        .map(|types| close_arguments(frame, types))
        .transpose()?;
    owner_implementation(
        frame.module,
        Some(&call.target),
        Some(&call.target.declaration_name),
        arguments.as_deref(),
        owner,
    )
}

/// One source declaration or closed instance required by a reached checked call.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct CheckedCallableRequest {
    /// Position of the selected declaration in the prepared module.
    pub(crate) position: usize,
    /// Exact arguments of the remaining callable binders.
    pub(crate) arguments: Vec<IncanType>,
    /// Generic input slots that own their selected callable values.
    pub(crate) owned_callable_slots: Vec<i64>,
    /// Checked default-supplier authority, including witnesses for slots that currently omit no arguments.
    pub(crate) callable_defaults: Vec<crate::generic_callable_defaults::GenericCallableDefault>,
    /// Eager lowering inherits this already selected application when it has no separate scheduler.
    #[serde(skip)]
    pub(crate) invocation_issued: bool,
}

/// A generic method receiving a checked callable temporary needs the carrier fixed by its lifted declaration.
pub(crate) fn uses_lifted_argument(frame: &FrameSelection<'_>, call: &NativeCallFacts) -> bool {
    !call.arguments.is_empty()
        && call.ordinary_operands().iter().any(|operand| {
            let CheckedTextInput::Local { slot, .. } = operand.value else {
                return false;
            };
            operand.access == CheckedOperandAccess::Direct
                && operand.fields.is_empty()
                && frame.body.locals.get(slot).is_some_and(|local| {
                    local.origin == LocalOrigin::Temporary && matches!(local.ty, IncanType::Function { .. })
                })
        })
}

/// Identify the selected retained declaration and close its remaining method arguments in the caller's scope.
pub(crate) fn selected_method_request(
    frame: &FrameSelection<'_>,
    call: &NativeCallFacts,
    owner: &PlanType,
    selected: &SelectedImplementation,
    intrinsics: &[EnumDeclaration],
    carriers: Option<&BTreeMap<usize, PlanType>>,
) -> Result<Option<(CheckedCallableRequest, PlanType)>, String> {
    let Some((position, receiver)) = selected_method_abi(frame.module, frame.program, selected, owner, intrinsics)?
    else {
        return Ok(None);
    };
    let arguments = close_arguments(frame, &call.arguments)?;
    let method = &frame.module.bodies[position];
    if method.type_parameters.len() != arguments.len() {
        return Ok(None);
    }
    let owned_callable_slots = if arguments.is_empty() {
        Vec::new()
    } else {
        crate::generic_callables::declared_owned_callable_slots(
            frame,
            method,
            &arguments,
            call.ordinary_operands(),
            intrinsics,
            carriers,
        )?
    };
    Ok(Some((
        CheckedCallableRequest {
            position,
            arguments,
            owned_callable_slots,
            callable_defaults: Vec::new(),
            invocation_issued: false,
        },
        receiver,
    )))
}

/// Whether the caller can use the prepared receiver and complete binding for this ordinary source method.
pub(crate) fn supports_positioned_method(
    module: &BodyIrModule,
    program: &ProgramContext,
    body: &Body,
    arity: usize,
) -> Result<bool, String> {
    let Some(identity) = &body.canonical else {
        return Ok(false);
    };
    Ok(body.params.len() == arity
        && body.type_parameters.is_empty()
        && !body.is_async
        && !body.span.is_generated()
        && !module.body_is_trait_default(body)
        && !crate::callable_calls::retained_trait_slot(module, identity)
        && matches!(body.return_type, IncanType::Primitive(_))
        && body.explicit_result_dependency().is_none()
        && body.params.iter().all(|parameter| {
            matches!(
                parameter.input_access,
                IncanInputAccess::Inferred | IncanInputAccess::InferredShared
            )
        })
        && !program.constructors.open_callees.contains_key(identity)
        && !program.recorded.is_generator(body)?)
}

/// Settle ordinary argument storage only after the checked receiver selects an exact source method.
pub(crate) fn declare_method_operands(
    frame: &FrameSelection<'_>,
    call: &NativeCallFacts,
    (owner, selected): (&PlanType, &CheckedCallableRequest),
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
    retain_invocation: bool,
) -> Result<Vec<(PlanType, IncanInputAccess)>, String> {
    let method = &frame.module.bodies[selected.position];
    let arguments = &selected.arguments;
    let writable = method
        .locals
        .first()
        .and_then(|local| crate::classes::receiver_mode(&local.origin))
        == Some(true);
    declare_indexed_receiver(
        frame, call, owner, writable, false, intrinsics, span, externals, effects,
    )?;
    if !arguments.is_empty() {
        let storage =
            crate::type_parameters::callable_storage_arguments(method, arguments, &selected.owned_callable_slots)?;
        crate::frame_generic_arguments::declare_bound_operands(
            frame,
            method,
            call.ordinary_operands(),
            &storage,
            intrinsics,
            span,
            externals,
            effects,
            |_, _, _| {},
        )?;
        return Ok(Vec::new());
    }
    let mut parameters = if retain_invocation {
        Vec::with_capacity(call.ordinary_operands().len())
    } else {
        Vec::new()
    };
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
        declare_parameter_operand(
            frame,
            input,
            (&expected, parameter.input_access),
            intrinsics,
            span,
            externals,
            effects,
        )?;
        if retain_invocation {
            parameters.push((expected, parameter.input_access));
        }
    }
    Ok(parameters)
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
        Some(operand) if matches!(operand.access, CheckedOperandAccess::IndexedField { .. }) => {
            crate::frame_indexed_fields::indexed_method_owner(frame, receiver, operand, intrinsics)
        }
        Some(operand) if matches!(operand.access, CheckedOperandAccess::Index { .. }) => {
            let storage = selected_field_type(frame, receiver, &operand.fields, intrinsics)?;
            indexed_receiver_carrier(&storage)
        }
        Some(operand) => selected_field_type(frame, receiver, &operand.fields, intrinsics),
        None => selected_field_type(frame, receiver, &[], intrinsics),
    }
}

/// Close the receiver selected from a sequence or dictionary without reading its elements.
fn indexed_receiver_carrier(storage: &PlanType) -> Result<PlanType, String> {
    if let Some(element) = crate::slice_inputs::slice_element(storage) {
        return Ok(element);
    }
    if let Some((leaf, depth)) = crate::lists::list_shape(storage) {
        return Ok(crate::lists::list_element(&leaf, depth));
    }
    if let Ok([_, value]) = <[PlanType; 2]>::try_from(crate::collections::collection_arguments(storage)) {
        return Ok(value);
    }
    Err("checked indexed method receiver lost its element type".into())
}

/// Declare the element access chosen by the exact ordinary or linked receiver contract.
#[allow(clippy::too_many_arguments)] // The owner and receiver mode come from the selected declaration.
pub(crate) fn declare_indexed_receiver(
    frame: &FrameSelection<'_>,
    call: &NativeCallFacts,
    expected: &PlanType,
    writable: bool,
    compiled: bool,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<(), String> {
    use internal_models_native::namespace_nominal_records::CheckedOperandAccess;
    let Some((slot, input)) = call.receiver.zip(call.receiver_operand()) else {
        return Ok(());
    };
    if matches!(input.access, CheckedOperandAccess::Index { .. }) {
        crate::frame_argument_reads::declare_argument_read(
            frame,
            slot,
            input,
            input.access,
            expected,
            intrinsics,
            span,
            externals,
            effects,
        )?;
    } else if matches!(input.access, CheckedOperandAccess::IndexedField { .. }) {
        crate::frame_indexed_fields::declare_indexed_method_receiver(
            frame, slot, input, writable, compiled, intrinsics, span, externals, effects,
        )?;
    }
    Ok(())
}
