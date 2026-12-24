//! Signature projection for callable values whose supplier owns its optional inputs and default computations.

use incan_mir_plan_native::{Function, Operand, Place, PlanType, Projection, SourceSpan, place};

use crate::callable_optionals::{optional_slot, pack_optional_slot};
use crate::callable_values::call_closure;
use crate::closure_constructor::ClosureConstructor;
use crate::closure_lifting::{adopt_lifted, argument_parameters, lifted_frame, synthesize};
use crate::closures::{borrowed_capture, callable_signature};
use crate::collections::is_owned_collection;
use crate::frame::{Builder, read_place, temporary, terminate_call};
use crate::plan_indices::plan_index;
use crate::statements::{finish_return, is_nominal_type, is_owned_callable};

/// Project a compatible prefix view without evaluating any default or copying the supplier's environment.
/// The owned boundary transfers the supplied operand; a call-only boundary supplies its existing shared loan.
/// Each invocation lends an owned capture, packs presence only, and calls the original supplier exactly once.
pub(crate) fn adapt(
    builder: &mut Builder,
    value: Operand,
    signature: &[PlanType],
    exclusive: bool,
    span: &SourceSpan,
) -> Result<Option<Operand>, String> {
    let source = crate::frame::value_type(builder, &value)?;
    if !matches!(
        source,
        PlanType::Closure(_)
            | PlanType::ClosureRef(_)
            | PlanType::BorrowingClosure(_)
            | PlanType::BorrowingClosureRef(_)
    ) {
        return Ok(None);
    }
    let actual = callable_signature(&source)?;
    if actual == signature {
        return Ok(None);
    }
    let Some((result, inputs)) = actual.split_last() else {
        return Ok(None);
    };
    let Some((target_result, target_inputs)) = signature.split_last() else {
        return Ok(None);
    };
    if result != target_result || target_inputs.len() > inputs.len() {
        return Ok(None);
    }
    for (index, input) in inputs.iter().enumerate() {
        if target_inputs.get(index) == Some(input) {
            continue;
        }
        let Some((_, payload)) = optional_slot(builder, input) else {
            return Ok(None);
        };
        if target_inputs.get(index).is_some_and(|target| *target != payload) {
            return Ok(None);
        }
    }
    let name = format!(
        "__incan_presence_adapter_{}{}",
        builder.name,
        builder.helper_site_suffix()
    );
    let mut constructor = ClosureConstructor::new(
        &format!("{name}_new"),
        &name,
        std::slice::from_ref(&source),
        signature,
        false,
        span,
        false,
        false,
        exclusive,
    );
    if borrowed_capture(&source) && exclusive {
        constructor.retain_lending_result(signature);
    }
    let evaluator = lower_adapter(builder, &name, &source, &actual, signature, span)?;
    synthesize(builder, evaluator);
    let environment = constructor.lower();
    let output = temporary(builder, environment.return_type.clone(), span);
    let callee = environment.name.clone();
    synthesize(builder, environment);
    terminate_call(
        builder,
        incan_mir_plan_native::CalleeKind::Planned(callee),
        vec![value],
        output.clone(),
        span,
    );
    builder.owned.push(output.local);
    Ok(Some(read_place(output, true, span)))
}

/// Lend the captured supplier and forward inputs in declaration order; omissions remain absent until it runs.
fn lower_adapter(
    builder: &mut Builder,
    name: &str,
    source: &PlanType,
    actual: &[PlanType],
    target: &[PlanType],
    span: &SourceSpan,
) -> Result<Function, String> {
    let result = target.last().ok_or("invalid callable projection without a result")?;
    let owned_supplier = matches!(source, PlanType::Closure(_) | PlanType::BorrowingClosure(_));
    let capture = if owned_supplier {
        PlanType::ScalarRef(vec![source.clone()])
    } else {
        source.clone()
    };
    let arguments: Vec<_> = std::iter::once(capture)
        .chain(target[..target.len() - 1].iter().cloned())
        .collect();
    let mut lifted = lifted_frame(builder, name, arguments.iter(), result.clone(), span);
    let supplier = if !owned_supplier {
        place(1, span)
    } else {
        Place {
            local: 1,
            projection: Projection::Deref(source.clone()),
            span: span.clone(),
        }
    };
    let supplied = target[..target.len() - 1]
        .iter()
        .enumerate()
        .map(|(index, ty)| read_place(place(plan_index(index) + 2, span), owns(ty), span))
        .collect();
    let operands = project_inputs(
        &mut lifted,
        &actual[..actual.len() - 1],
        &target[..target.len() - 1],
        supplied,
        span,
    )?;
    let output = temporary(&mut lifted, result.clone(), span);
    call_closure(&mut lifted, supplier, actual, operands, output.clone(), span)?;
    finish_return(&mut lifted, read_place(output, owns(result), span), span)?;
    for nested in std::mem::take(&mut lifted.synthesized) {
        synthesize(builder, nested);
    }
    adopt_lifted(builder, &mut lifted);
    Ok(Function::new(
        name.to_owned(),
        argument_parameters(&arguments, span),
        result.clone(),
        lifted.locals,
        lifted.blocks,
        span.clone(),
    ))
}

/// Pack already evaluated view inputs into the supplier's presence ABI. A direct trait-bound call and a stored
/// signature adapter use the same projection, so neither rebinds source arguments nor evaluates a default early.
pub(crate) fn project_inputs(
    builder: &mut Builder,
    source: &[PlanType],
    view: &[PlanType],
    supplied: Vec<Operand>,
    span: &SourceSpan,
) -> Result<Vec<Operand>, String> {
    if supplied.len() != view.len() || view.len() > source.len() {
        return Err("invalid callable presence projection input count".into());
    }
    let mut supplied = supplied.into_iter();
    let mut operands = Vec::with_capacity(source.len());
    for (index, input) in source.iter().enumerate() {
        let ty = view.get(index);
        let value = ty.and_then(|_| supplied.next());
        if ty == Some(input) {
            operands.push(value.ok_or("missing callable projection argument")?);
        } else {
            let (owner, payload) = optional_slot(builder, input).ok_or("invalid callable projection omission")?;
            if ty.is_some_and(|ty| *ty != payload) {
                return Err("invalid callable projection payload".into());
            }
            operands.push(pack_optional_slot(builder, input, owner, value, span));
        }
    }
    Ok(operands)
}

/// An argument is transferred only when its carrier owns resources; shared input views remain copies.
fn owns(ty: &PlanType) -> bool {
    *ty == PlanType::String
        || is_nominal_type(ty)
        || is_owned_collection(ty)
        || is_owned_callable(ty)
        || crate::tuples::tuple_has_owners(ty)
}
