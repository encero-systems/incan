//! Preserve checked callback environments in their exact native generic argument positions.

use incan_mir_plan_native::{Operand, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{
    ArgumentBinding, ArgumentElement, BoundArgument, LoafCallable, NativeCallableParameter, Operand as SourceOperand,
    OwnershipFact,
};

use crate::callable_values::{owned_callable_value, unsize_callable};
use crate::frame::{Builder, value_type};
use crate::generic_callables::argument_storage;
use crate::list_values::value_operand;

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
/// A native template keeps its required auto traits when the held consuming box satisfies them; the actual FnOnce
/// carrier replaces the template without a conversion to Fn. A parameter or type argument already closed at the held
/// storage, such as a Callable input forwarded to the callback slot, is that selection.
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
    // A reusable view stays the caller's value; the call boxes it for a binder checking selected as Rust's own box.
    let boxed_at_call = |carrier: &PlanType| match (carrier, held) {
        (PlanType::NativeClosure(boxed, ..), PlanType::Closure(_)) => boxed == signature,
        _ => false,
    };
    if boxed_at_call(input) && boxed_at_call(generic) && input == generic {
        return Ok(());
    }
    let selectable = |carrier: &PlanType| {
        carrier == held
            || matches!(carrier, PlanType::FunctionPointer(checked) if checked == signature)
            || matches!((carrier, held),
                (PlanType::NativeClosure(checked, send, sync), PlanType::NativeClosureOnce(_, actual_send, actual_sync))
                    if checked == signature && (!send || *actual_send) && (!sync || *actual_sync))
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

/// Box a reusable Callable where it is passed to a native binder that checking selected as Rust's own box. The
/// caller's value keeps its storage, so a named Callable stays copyable: the call takes the value as checking read it,
/// moved or cloned, and converts that view or function into the boxed object. A value already in that box passes on.
pub(crate) fn boxed_callback_argument(
    builder: &mut Builder,
    value: &SourceOperand,
    target: &PlanType,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let PlanType::NativeClosure(signature, ..) = target else {
        return Err("invalid Body IR native callback box".into());
    };
    // A box owns its environment, so a value checking only lends to the call is boxed from its own clone.
    let mut value = value.clone();
    if let SourceOperand::Place(read) = &mut value
        && read.fact == OwnershipFact::Borrow
    {
        read.fact = OwnershipFact::Clone;
    }
    let operand = value_operand(builder, &value, span)?;
    let source = value_type(builder, &operand)?;
    if source == *target {
        return Ok(operand);
    }
    let view = match source {
        PlanType::Closure(held) if held == *signature => operand,
        PlanType::FunctionItem(..) | PlanType::FunctionPointer(_) => {
            owned_callable_value(builder, operand, signature, span)?
        }
        _ => {
            return Err(format!(
                "unsupported Body IR native callback box from {source:?} to {target:?}"
            ));
        }
    };
    unsize_callable(
        builder,
        view,
        PlanType::Closure(signature.clone()),
        target.clone(),
        span,
    )
}

/// Lend the unchanged call signature of an owned environment.
fn callback_signature(ty: &PlanType) -> Option<&[PlanType]> {
    match ty {
        PlanType::Closure(signature)
        | PlanType::NativeClosure(signature, ..)
        | PlanType::NativeClosureOnce(signature, ..)
        | PlanType::BorrowingClosure(signature)
        | PlanType::ExclusiveClosure(signature)
        | PlanType::LendingClosure(signature)
        | PlanType::ClosureOnce(signature)
        | PlanType::BorrowingClosureOnce(signature) => Some(signature),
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
    fn a_callback_slot_takes_or_keeps_the_held_storage() -> Result<(), String> {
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
        // A consuming or mutable environment retains its own invocation carrier, never a pointer or shared view.
        for signature in [
            vec![PlanType::Unit],
            vec![PlanType::Int],
            vec![PlanType::Enum(0, "Result".into())],
        ] {
            for held in [
                PlanType::Closure(signature.clone()),
                PlanType::NativeClosure(signature.clone(), false, false),
                PlanType::BorrowingClosure(signature.clone()),
                PlanType::ExclusiveClosure(signature.clone()),
                PlanType::LendingClosure(signature.clone()),
                PlanType::ClosureOnce(signature.clone()),
                PlanType::BorrowingClosureOnce(signature.clone()),
            ] {
                let mut inputs = vec![PlanType::Int, PlanType::FunctionPointer(signature.clone())];
                let mut generics = vec![PlanType::FunctionPointer(signature.clone())];
                assert_eq!(refine_callback(&positions, &held, &mut inputs, &mut generics), Ok(()));
                assert_eq!(inputs[1], held);
                assert_eq!(generics[0], held);
            }
        }
        for (send, sync) in [(false, false), (true, false), (false, true), (true, true)] {
            let signature = vec![PlanType::Int];
            let held = PlanType::NativeClosureOnce(signature.clone(), send, sync);
            let span = incan_mir_plan_native::source_span("native_once.incn", 1, 1);
            let mut constructor = crate::ClosureConstructor::new(
                "new",
                "body",
                &[PlanType::String],
                &signature,
                true,
                &span,
                send,
                sync,
                false,
            );
            constructor.retain_native_result(send, sync);
            let constructor = constructor.lower();
            assert_eq!(constructor.return_type, held);
            let incan_mir_plan_native::TerminatorKind::Call(callee, operands, ..) =
                &constructor.blocks[0].terminator.kind
            else {
                return Err("constructor must contain its capture transfer".into());
            };
            assert!(matches!(
                callee.kind,
                incan_mir_plan_native::CalleeKind::ClosureBodyOnce(..)
            ));
            assert!(matches!(operands[0].kind, incan_mir_plan_native::OperandKind::Move(_)));
            assert!(crate::closures::owned_capture(&held));
            assert!(crate::closures::closure_capture_type(&held, true));
            assert!(!crate::closures::closure_capture_type(&held, false));
            for (required_send, required_sync) in [(false, false), (true, false), (false, true), (true, true)] {
                let template = PlanType::NativeClosure(signature.clone(), required_send, required_sync);
                let mut inputs = vec![PlanType::Int, template.clone()];
                let mut generics = vec![template];
                let selected = refine_callback(&positions, &held, &mut inputs, &mut generics);
                assert_eq!(selected.is_ok(), (!required_send || send) && (!required_sync || sync));
                if selected.is_ok() {
                    assert_eq!(inputs[1], held);
                    assert_eq!(generics[0], held);
                }
            }
        }
        let other = PlanType::FunctionPointer(vec![PlanType::Int, PlanType::String]);
        assert!(refined(other.clone(), other).is_err());
        Ok(())
    }
}
