//! Preserve checked callback environments in their exact native generic argument positions.

use std::collections::BTreeMap;

use incan_mir_plan_native::{EnumDeclaration, ExternalFunction, PlanType};
use incan_semantics_core::body_ir::{
    ArgumentBinding, ArgumentElement, BoundArgument, LoafCallable, NativeCallableParameter,
};

use internal_models_native::namespace_nominal_records::{
    CallableArgumentFacts, CallableArgumentSource, ClosureFrameFacts, NativeCallFacts,
};

use crate::frame::Builder;
use crate::frame_collection_uses::selected_field_type;
use crate::function_frames::FrameSelection;
use crate::generic_callables::argument_storage;

/// Keep the environment representation chosen by checking at each native callback boundary.
///
/// 1. Read each callback's already evaluated storage from its checked slot.
/// 2. Replace only the generic position retained for that parameter, preserving the checked signature.
pub fn native_callable_storage(
    builder: &Builder,
    declaration: &LoafCallable,
    arguments: &[ArgumentElement],
    binding: &ArgumentBinding,
    parameters: Vec<PlanType>,
    type_arguments: Vec<PlanType>,
) -> Result<(Vec<PlanType>, Vec<PlanType>), String> {
    let mut inputs = parameters;
    let mut generics = type_arguments;
    for positions in &declaration.native_callable_parameters {
        if let Some(held) = callback_storage(builder, arguments, binding, positions.parameter_slot)? {
            refine_callback(positions, held, &mut inputs, &mut generics)?;
        }
    }
    Ok((inputs, generics))
}

/// The sources and exact native storage already chosen for this frame's callable arguments.
pub(crate) struct CheckedNativeCallbacks<'a> {
    pub(crate) arguments: &'a [CallableArgumentFacts],
    pub(crate) sites: &'a [ClosureFrameFacts],
    pub(crate) carriers: &'a BTreeMap<usize, PlanType>,
}

/// Close the retained Rust callback ABI using the same refinements as executable lowering.
pub(crate) fn declare_native_callbacks(
    frame: &FrameSelection<'_>,
    call: &NativeCallFacts,
    positions: &[NativeCallableParameter],
    mut declaration: ExternalFunction,
    checked: &CheckedNativeCallbacks<'_>,
    intrinsics: &[EnumDeclaration],
) -> Result<ExternalFunction, String> {
    for positions in positions {
        let argument = checked
            .arguments
            .iter()
            .find(|argument| {
                argument.target == call.target
                    && argument.start == call.start
                    && argument.slot == positions.parameter_slot
            })
            .ok_or_else(|| {
                format!(
                    "{} has no checked native callback at {}",
                    call.target.render_compact(),
                    call.start
                )
            })?;
        let source = selected_callback_carrier(frame, argument, checked, intrinsics)?;
        refine_callback(
            positions,
            &source,
            &mut declaration.parameters,
            &mut declaration.type_arguments,
        )?;
    }
    Ok(declaration)
}

/// Read a stored callable from its exact checked binding or its already selected lifted evaluator.
fn selected_callback_carrier<'a>(
    frame: &FrameSelection<'_>,
    argument: &CallableArgumentFacts,
    checked: &CheckedNativeCallbacks<'a>,
    intrinsics: &[EnumDeclaration],
) -> Result<std::borrow::Cow<'a, PlanType>, String> {
    use std::borrow::Cow;
    if let CallableArgumentSource::Local(local) = argument.source {
        if argument.fields.is_empty()
            && let Some(carrier) = checked.carriers.get(&(local + 1))
        {
            return Ok(Cow::Borrowed(carrier));
        }
        return selected_field_type(frame, local, &argument.fields, intrinsics).map(Cow::Owned);
    }
    let site = argument
        .closure_source(checked.sites)
        .ok_or("native callback lost its checked closure site")?;
    checked
        .carriers
        .get(&(site.destination + 1))
        .map(Cow::Borrowed)
        .ok_or_else(|| "native callback's checked closure site has no selected storage".into())
}

/// Refine only the declared generic position, preserving the signature and any previous selection of that position.
fn refine_callback(
    positions: &NativeCallableParameter,
    held: &PlanType,
    inputs: &mut [PlanType],
    generics: &mut [PlanType],
) -> Result<(), String> {
    let input = inputs
        .get_mut(positions.parameter_slot)
        .ok_or("invalid Body IR native callback parameter")?;
    let generic = generics
        .get_mut(positions.type_argument_slot)
        .ok_or("invalid Body IR native callback generic position")?;
    let Some(signature) = callback_signature(held) else {
        return Ok(());
    };
    let pointer = |carrier: &PlanType| matches!(carrier, PlanType::FunctionPointer(checked) if checked == signature);
    if !pointer(input) || (!pointer(generic) && generic != held) {
        return Err(format!(
            "invalid Body IR native callback signature or mixed storage: parameter {} is {input:?} and type argument {} \
             is {generic:?}, but the callback holds {held:?}",
            positions.parameter_slot, positions.type_argument_slot
        ));
    }
    input.clone_from(held);
    generic.clone_from(held);
    Ok(())
}

/// Lend the unchanged call signature of an owned environment.
fn callback_signature(ty: &PlanType) -> Option<&[PlanType]> {
    match ty {
        PlanType::Closure(signature)
        | PlanType::NativeClosure(signature, ..)
        | PlanType::BorrowingClosure(signature) => Some(signature),
        _ => None,
    }
}

/// Use the checked slot map rather than source argument order, including named calls.
fn callback_storage<'a>(
    builder: &'a Builder,
    arguments: &[ArgumentElement],
    binding: &ArgumentBinding,
    slot: usize,
) -> Result<Option<&'a PlanType>, String> {
    match binding {
        ArgumentBinding::Resolved { arguments: bound, .. }
        | ArgumentBinding::ResolvedDeclarationOrder { arguments: bound, .. } => {
            bound_callback_storage(builder, arguments, bound, slot)
        }
        ArgumentBinding::UnresolvedPositional => match arguments.get(slot) {
            Some(argument) => Ok(argument_storage(builder, argument)),
            None => Err("invalid Body IR native callback argument position".into()),
        },
    }
}

/// Locate the materialized value belonging to one declaration slot without evaluating it again.
fn bound_callback_storage<'a>(
    builder: &'a Builder,
    arguments: &[ArgumentElement],
    bound: &[BoundArgument],
    slot: usize,
) -> Result<Option<&'a PlanType>, String> {
    let Some(index) = bound.iter().position(|argument| argument.slot == slot) else {
        return Err("invalid Body IR missing native callback argument".into());
    };
    match arguments.get(index) {
        Some(argument) => Ok(argument_storage(builder, argument)),
        None => Err("invalid Body IR native callback binding position".into()),
    }
}
