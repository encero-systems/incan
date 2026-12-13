//! Owned callable storage at generic value parameters.

use std::borrow::Cow;
use std::collections::BTreeMap;

use crate::function_frames::FrameSelection;
use incan_mir_plan_native::EnumDeclaration;
use incan_mir_plan_native::PlanType;
use incan_semantics_core::body_ir::{ArgumentBinding, ArgumentElement, Body, BoundArgument, CallableParam, Operand};
use incan_semantics_core::{BORROWING_CALLABLE_STORAGE, IncanType, generic};
use internal_models_native::namespace_nominal_records::{CheckedOperandAccess, CheckedTextInput, NativeOperandFacts};

use crate::frame::Builder;
use crate::layout_types::native_source_type;
use crate::plan_indices::{plan_index, table_position};

/// Select storage from retained generic parameters and evaluated closure facts. Method bindings exclude the receiver.
/// A borrowing callback specializes its binder to an owned environment with a loan and uses that type in the reuse key.
pub fn owned_callable_slots(
    builder: &Builder,
    original: &Body,
    closed: &Body,
    arguments: &[ArgumentElement],
    binding: &ArgumentBinding,
    receiver_slots: usize,
    type_arguments: &mut [IncanType],
) -> Result<Vec<i64>, String> {
    match binding {
        ArgumentBinding::Resolved {
            arguments: bindings, ..
        } => owned_slots_for_bindings(
            builder,
            (original, closed),
            arguments,
            bindings,
            receiver_slots,
            type_arguments,
        ),
        ArgumentBinding::ResolvedDeclarationOrder {
            arguments: bindings, ..
        } => {
            // A checked named free call keeps frozen declaration order; its records still name each argument's slot.
            for index in 1..bindings.len() {
                if bindings[index].slot <= bindings[index - 1].slot {
                    return Err("unsupported Body IR binding outside declaration order".into());
                }
            }
            owned_slots_for_bindings(
                builder,
                (original, closed),
                arguments,
                bindings,
                receiver_slots,
                type_arguments,
            )
        }
        _ => Err("unsupported Body IR generic callable without resolved slot binding".into()),
    }
}

/// Collect the generic value slots whose bound argument is an owned closure, whatever order the call evaluated in.
fn owned_slots_for_bindings(
    builder: &Builder,
    (original, closed): (&Body, &Body),
    arguments: &[ArgumentElement],
    bindings: &[BoundArgument],
    receiver_slots: usize,
    type_arguments: &mut [IncanType],
) -> Result<Vec<i64>, String> {
    if receiver_slots > 1 || bindings.len() + receiver_slots != arguments.len() {
        return Err("invalid Body IR generic callable slot binding".into());
    }
    let mut owned = Vec::new();
    let mut borrowing = Vec::new();
    for (slot, parameter) in original.params.iter().enumerate() {
        let IncanType::TypeVar(binder) = &parameter.ty else {
            continue;
        };
        for (index, bound) in bindings.iter().enumerate() {
            if bound.slot + receiver_slots != slot {
                continue;
            }
            let storage = argument_storage(builder, &arguments[index + receiver_slots]);
            match &storage {
                Some(PlanType::Closure(signature) | PlanType::BorrowingClosure(signature)) => {
                    let expected = native_source_type(
                        builder.constructors(),
                        builder.nominals(),
                        builder.enums(),
                        &builder.unions,
                        &closed.params[slot].ty,
                        &builder.intrinsics,
                        "",
                    )?;
                    if !matches!(expected, PlanType::FunctionPointer(held) | PlanType::Closure(held) | PlanType::BorrowingClosure(held)
                        if held == *signature)
                    {
                        return Err("unsupported Body IR generic callable signature mismatch".into());
                    }
                    owned.push(plan_index(slot));
                    if matches!(storage, Some(PlanType::BorrowingClosure(_))) {
                        borrowing.push(plan_index(slot));
                        let position = original
                            .type_parameters
                            .iter()
                            .position(|name| name == binder)
                            .ok_or("invalid borrowed callable binder")?;
                        let signature = type_arguments[position].callable_view_signature().clone();
                        type_arguments[position] = generic(BORROWING_CALLABLE_STORAGE.to_owned(), vec![signature]);
                    }
                }
                Some(PlanType::ClosureRef(_)) => {
                    return Err("unsupported Body IR borrowed generic callable storage".into());
                }
                _ => {}
            }
        }
    }
    validate_uniform_storage(original, &owned)?;
    validate_uniform_storage(original, &borrowing)?;
    Ok(owned)
}

/// Use the same generic function-value storage contract before a checked method instance is issued.
pub(crate) fn declared_owned_callable_slots(
    frame: &FrameSelection<'_>,
    method: &Body,
    arguments: &[IncanType],
    inputs: &[NativeOperandFacts],
    intrinsics: &[EnumDeclaration],
    carriers: Option<&BTreeMap<usize, PlanType>>,
) -> Result<Vec<i64>, String> {
    let mut owned = Vec::new();
    for input in inputs {
        let parameter = method
            .params
            .get(input.parameter)
            .ok_or("checked generic method lost its input slot")?;
        if !matches!(parameter.ty, IncanType::TypeVar(_))
            || !input.fields.is_empty()
            || input.access != CheckedOperandAccess::Direct
        {
            continue;
        }
        let CheckedTextInput::Local { slot, .. } = input.value else {
            continue;
        };
        let observed = match carriers.and_then(|selected| selected.get(&(slot + 1))) {
            Some(carrier) => Cow::Borrowed(carrier),
            None => Cow::Owned(crate::frame_collection_uses::selected_field_type(
                frame,
                slot,
                &[],
                intrinsics,
            )?),
        };
        if owns_callable_value(parameter, Some(&observed), || {
            let typed = crate::type_parameters::instantiate_declaration_parameter(method, parameter, arguments)?;
            native_source_type(
                &frame.program.constructors,
                &frame.program.nominals,
                &frame.program.enums,
                frame.unions,
                &typed.ty,
                intrinsics,
                "",
            )
        })? {
            owned.push(plan_index(input.parameter));
        }
    }
    owned.sort_unstable();
    validate_uniform_storage(method, &owned)?;
    Ok(owned)
}

/// Validate an owned callable argument against its closed parameter before choosing the storage binding.
fn owns_callable_value(
    parameter: &CallableParam,
    storage: Option<&PlanType>,
    closed: impl FnOnce() -> Result<PlanType, String>,
) -> Result<bool, String> {
    match storage {
        Some(PlanType::Closure(signature)) => {
            if parameter.mutable {
                return Err("unsupported Body IR mutable generic callable storage".into());
            }
            if !matches!(&closed()?, PlanType::FunctionPointer(checked) | PlanType::Closure(checked) if checked == signature)
            {
                return Err("unsupported Body IR generic callable signature mismatch".into());
            }
            Ok(true)
        }
        Some(PlanType::ClosureRef(_)) => Err("unsupported Body IR borrowed generic callable storage".into()),
        _ => Ok(false),
    }
}

/// Refuse one generic type variable used at incompatible callable ABIs or an unevaluated default.
fn validate_uniform_storage(original: &Body, owned: &[i64]) -> Result<(), String> {
    for owner in owned {
        let owner_type = &original.params[table_position(*owner)].ty;
        for (slot, parameter) in original.params.iter().enumerate() {
            if parameter.ty == *owner_type && !owned.contains(&plan_index(slot)) {
                return Err("unsupported Body IR mixed generic callable storage or default".into());
            }
        }
    }
    Ok(())
}

/// Borrow a checked whole-local carrier for ABI selection without evaluating the argument.
pub fn argument_storage<'a>(builder: &'a Builder, argument: &ArgumentElement) -> Option<&'a PlanType> {
    let Some(Operand::Place(read)) = argument.as_one() else {
        return None;
    };
    if !read.place.projection.is_empty() || read.place.global().is_some() {
        return None;
    }
    let local = read.place.local_id()?;
    let storage = &builder.locals[table_position(builder.plan_local(local))].ty;
    if let PlanType::ScalarMutRef(referent) = storage
        && let [owner @ PlanType::Closure(_)] = referent.as_slice()
    {
        return Some(owner);
    }
    Some(storage)
}

/// Select the returned environment's loan from its authenticated declaration metadata and concrete input carrier.
pub(crate) fn borrowed_callable_return_slot(body: &Body) -> Option<usize> {
    let slot = body.callable_result_dependency().retained_slot()?;
    matches!(&body.params.get(slot)?.ty, IncanType::Generic { base, .. } if base == BORROWING_CALLABLE_STORAGE)
        .then_some(slot)
}
