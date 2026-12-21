//! Preserve checked callback environments in their exact native generic argument positions.

use incan_mir_plan_native::PlanType;
use incan_semantics_core::body_ir::{
    ArgumentBinding, ArgumentElement, BoundArgument, LoafCallable, NativeCallableParameter,
};

use crate::frame::Builder;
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
        return Err("invalid Body IR native callback signature or mixed storage".into());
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
