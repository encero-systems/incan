//! Emit a value invocation through its declaration-selected signature and argument binding.

use crate::call_arguments::{call_argument_operand, has_defaulted_slots};
use crate::callable_calls::lower_callable_result;
use crate::checked_values::{place_read, scalar_place};
use crate::frame::{Builder, drop_owned, place_type, read_place, temporary};
use crate::helper_sites::HelperSite;
use crate::nominal_frames::whole_slot;
use crate::operation_cursor::OperationClaim;
use incan_mir_plan_native::operation_recipe::{
    CallOperation, DynamicReceiver, OperandAccess, OperandSource, OperationResult, OperationRoute,
};
use incan_mir_plan_native::{CalleeKind, Operand, PlanType, SourceSpan};
use incan_semantics_core::IncanInputAccess;
use incan_semantics_core::body_ir::{ArgumentBinding, ArgumentElement, LocalCallableTarget, OwnershipFact, Place};

/// Identify the stable stored binding when its exact value ABI has not been admitted.
pub(super) fn expects_recipe(
    carrier: Option<&PlanType>,
    binding: &ArgumentBinding,
    arguments: &[ArgumentElement],
) -> bool {
    matches!(
        carrier,
        Some(
            PlanType::FunctionPointer(_)
                | PlanType::Closure(_)
                | PlanType::BorrowingClosure(_)
                | PlanType::ExclusiveClosure(_)
        )
    ) && binding.slot_arguments().is_some()
        && !has_defaulted_slots(binding)
        && arguments.iter().all(|argument| argument.as_one().is_some())
}

/// Verify all written positions and the retained callee before materializing any argument.
pub(super) fn lower(
    builder: &mut Builder,
    target: &LocalCallableTarget,
    arguments: &[ArgumentElement],
    destination: &Option<Place>,
    claim: &OperationClaim,
    span: &SourceSpan,
) -> Result<(), String> {
    let recipe = claim.recipe();
    let OperationRoute::Call(CallOperation::Dynamic {
        callee: 0,
        signature,
        receiver,
    }) = &recipe.route
    else {
        return Err("callable value has another native operation recipe".into());
    };
    let (result, inputs) = signature.split_last().ok_or("checked callable has no native result")?;
    let (callee, prepared) = recipe
        .operands
        .split_first()
        .ok_or("checked callable has no callee operand")?;
    let OperandSource::Local(expected) = callee.source else {
        return Err("checked callable has another callee position".into());
    };
    let checked = &target.operand;
    let access = match receiver {
        DynamicReceiver::Value => OperandAccess::Copy,
        DynamicReceiver::OwnedClosure | DynamicReceiver::BorrowingClosure => OperandAccess::Shared,
        DynamicReceiver::ExclusiveClosure => OperandAccess::Exclusive,
    };
    if callee.access != access || whole_slot(&checked.place) != Some(expected) || checked.fact == OwnershipFact::Unknown
    {
        return Err("checked callable disagrees with its callee input".into());
    }
    if let OperationResult::Local(expected) = recipe.result
        && destination.as_ref().and_then(whole_slot) != Some(expected)
    {
        return Err("checked callable disagrees with its result position".into());
    }
    let Some(bindings) = target.binding.slot_arguments() else {
        return Err("unsupported Body IR unresolved ArgumentBinding".into());
    };
    if has_defaulted_slots(&target.binding)
        || arguments.len() != bindings.len()
        || arguments.len() != prepared.len()
        || arguments.len() != inputs.len()
    {
        return Err("checked callable has an incompatible argument binding".into());
    }
    for (written, (bound, argument)) in bindings.iter().zip(arguments).enumerate() {
        if !prepared.get(bound.slot).is_some_and(|operand| {
            operand.source == OperandSource::Written(written) && operand.access == OperandAccess::Materialize
        }) || argument.as_one().is_none()
        {
            return Err("checked callable has a mismatched written argument".into());
        }
    }
    let source = scalar_place(builder, &checked.place, span)?;
    if !matches!((receiver, place_type(&builder.locals, &source)),
        (DynamicReceiver::Value, PlanType::FunctionPointer(actual) | PlanType::FunctionItem(_, actual))
        | (DynamicReceiver::OwnedClosure, PlanType::Closure(actual))
        | (DynamicReceiver::BorrowingClosure, PlanType::BorrowingClosure(actual))
        | (DynamicReceiver::ExclusiveClosure, PlanType::ExclusiveClosure(actual)) if actual == *signature)
    {
        return Err("checked callable disagrees with the declared callable ABI".into());
    }
    let mut operands: Vec<Option<Operand>> = std::iter::repeat_with(|| None).take(inputs.len()).collect();
    for (bound, argument) in bindings.iter().zip(arguments) {
        let value = argument.as_one().ok_or("checked callable lost its written argument")?;
        let slot = bound.slot;
        operands[slot] = Some(builder.at_helper_site(HelperSite::CallInput(slot), |builder| {
            call_argument_operand(builder, value, &inputs[slot], span, false, IncanInputAccess::Inferred)
        })?);
    }
    let operands = operands
        .into_iter()
        .collect::<Option<Vec<_>>>()
        .ok_or("checked callable left a slot empty")?;
    let output = match destination {
        Some(place) => scalar_place(builder, place, span)?,
        None => temporary(builder, result.clone(), span),
    };
    if *receiver != DynamicReceiver::Value {
        return invoke_environment(
            builder,
            *receiver,
            source,
            checked.last_use,
            signature,
            operands,
            output,
            span,
        );
    }
    let fact = if checked.fact == OwnershipFact::MutBorrow {
        OwnershipFact::Borrow
    } else {
        checked.fact
    };
    let value = place_read(builder, &checked.place, fact, span)?;
    lower_callable_result(
        builder,
        CalleeKind::Value(value),
        operands,
        output,
        result.clone(),
        span,
    )
}

/// Invoke the issued object route without selecting the receiver's native access again.
fn invoke_environment(
    builder: &mut Builder,
    receiver: DynamicReceiver,
    source: incan_mir_plan_native::Place,
    last_use: bool,
    signature: &[PlanType],
    operands: Vec<Operand>,
    output: incan_mir_plan_native::Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let packed = super::packed_arguments(builder, signature, operands, span)?;
    let (callee, view) = match receiver {
        DynamicReceiver::OwnedClosure => (
            CalleeKind::CallClosure(signature.to_vec()),
            PlanType::ClosureRef(signature.to_vec()),
        ),
        DynamicReceiver::BorrowingClosure => (
            CalleeKind::CallBorrowingClosure(signature.to_vec()),
            PlanType::BorrowingClosureRef(signature.to_vec()),
        ),
        DynamicReceiver::ExclusiveClosure => (
            CalleeKind::CallExclusiveClosure(signature.to_vec()),
            PlanType::ExclusiveClosureRef(signature.to_vec()),
        ),
        DynamicReceiver::Value => return Err("callable value has no borrowed environment".into()),
    };
    let local = source.local;
    let environment = super::CallableView::Borrow(view).emit(builder, source, span);
    let result = signature.last().ok_or("checked callable has no result carrier")?;
    lower_callable_result(
        builder,
        callee,
        vec![environment, read_place(packed, true, span)],
        output,
        result.clone(),
        span,
    )?;
    if receiver != DynamicReceiver::OwnedClosure
        && last_use
        && local > builder.parameter_count
        && builder.closure_releases_only_storage(local)
    {
        drop_owned(builder, local, span);
    }
    Ok(())
}
