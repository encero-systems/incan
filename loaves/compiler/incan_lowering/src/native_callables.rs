//! Preserve checked callback environments in their exact native generic argument positions.

use incan_mir_plan_native::{EnumDeclaration, PlanType};
use incan_semantics_core::body_ir::{ArgumentBinding, ArgumentElement, BoundArgument, LoafCallable};

use internal_models_native::namespace_nominal_records::{FrameDemandFacts, NativeCallFacts};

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
        let slot = positions.parameter_slot;
        let generic = positions.type_argument_slot;
        if slot >= inputs.len() || generic >= generics.len() {
            return Err("invalid Body IR native callback generic position".into());
        }
        // 1. Read the callback's already evaluated storage from its checked slot.
        let Some(held) = callback_storage(builder, arguments, binding, slot)? else {
            continue;
        };
        let Some(signature) = callback_signature(held) else {
            continue;
        };
        // 2. Refine only the retained generic position; no callee or bound is inferred here.
        let pointer = |carrier: &PlanType| matches!(carrier, PlanType::FunctionPointer(checked) if checked.as_slice() == signature);
        if !pointer(&inputs[slot]) || (!pointer(&generics[generic]) && &generics[generic] != held) {
            return Err("invalid Body IR native callback signature or mixed storage".into());
        }
        inputs[slot].clone_from(held);
        generics[generic].clone_from(held);
    }
    Ok((inputs, generics))
}

/// Verify a metadata-selected callback uses its declared function-pointer ABI.
pub(crate) fn declares_pointer_callbacks(
    frame: &FrameSelection<'_>,
    call: &NativeCallFacts,
    declaration: &LoafCallable,
    facts: Option<&FrameDemandFacts>,
    parameters: &[PlanType],
    type_arguments: &[PlanType],
    intrinsics: &[EnumDeclaration],
) -> Result<bool, String> {
    let Some(facts) = facts else {
        return Ok(false);
    };
    for positions in &declaration.native_callable_parameters {
        let parameter = positions.parameter_slot;
        let argument = facts.callable_arguments.iter().find(|argument| {
            argument.target == call.target && argument.start == call.start && argument.slot == parameter
        });
        let Some(argument) = argument else {
            return Ok(false);
        };
        let site = facts
            .closures
            .iter()
            .find(|site| site.branches.is_empty() && site.statement == argument.source);
        let Some(site) = site else {
            return Ok(false);
        };
        if !site.captures.is_empty()
            || site.requires_owned_environment()
            || frame
                .body
                .callable_representation
                .as_ref()
                .is_some_and(|representation| {
                    representation
                        .closure_holding_locals
                        .iter()
                        .any(|local| local.index() == site.destination)
                })
        {
            return Ok(false);
        }
        let source = selected_field_type(frame, site.destination, &[], intrinsics)?;
        let Some(destination @ PlanType::FunctionPointer(signature)) = parameters.get(parameter) else {
            return Ok(false);
        };
        if crate::closures::callable_signature(&source)? != *signature
            || type_arguments.get(positions.type_argument_slot) != Some(destination)
            || crate::statements::is_owned_callable(&source)
        {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Lend the unchanged call signature of an owned environment.
fn callback_signature(ty: &PlanType) -> Option<&[PlanType]> {
    match ty {
        PlanType::Closure(signature) | PlanType::NativeClosure(signature, ..) => Some(signature),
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
