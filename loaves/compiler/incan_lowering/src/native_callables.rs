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
/// A parameter or type argument the call's own checked type arguments already close at the held storage, such as a
/// Callable input forwarded to the callback slot, is that selection.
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
    let selectable = |carrier: &PlanType| {
        carrier == held || matches!(carrier, PlanType::FunctionPointer(checked) if checked == signature)
    };
    if !selectable(input) || !selectable(generic) {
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

#[cfg(test)]
mod tests {
    use super::{NativeCallableParameter, PlanType, refine_callback};

    /// A callback slot whose parameter and type argument are still the declared function pointer take the held
    /// storage, a slot the call's type arguments already closed at the held storage keeps it, and a slot of another
    /// signature is refused.
    #[test]
    fn a_callback_slot_takes_or_keeps_the_held_storage() {
        let signature = vec![PlanType::String, PlanType::String];
        let held = PlanType::Closure(signature.clone());
        let positions = NativeCallableParameter {
            parameter_slot: 1,
            type_argument_slot: 0,
        };
        let refined = |input: PlanType, generic: PlanType| {
            let mut inputs = vec![PlanType::Int, input];
            let mut generics = vec![generic];
            refine_callback(&positions, &held, &mut inputs, &mut generics).map(|()| (inputs, generics))
        };
        let pointer = PlanType::FunctionPointer(signature);
        for (input, generic) in [
            (pointer.clone(), pointer.clone()),
            (held.clone(), held.clone()),
            (pointer.clone(), held.clone()),
        ] {
            assert_eq!(
                refined(input, generic),
                Ok((vec![PlanType::Int, held.clone()], vec![held.clone()]))
            );
        }
        let other = PlanType::FunctionPointer(vec![PlanType::Int, PlanType::String]);
        assert!(refined(other.clone(), other).is_err());
    }
}
