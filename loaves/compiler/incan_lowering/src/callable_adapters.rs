//! Native forwarding items for function values with authored input contracts.

use incan_mir_plan_native::{Function, Local, Parameter, PlanType, SourceSpan, place};
use incan_semantics_core::body_ir::{CallableParam, LocalId, Operand, OwnershipFact, Place};
use incan_semantics_core::{IncanInputAccess, IncanType};

use crate::call_arguments::{call_argument_operand, owned_collection};
use crate::carrier_operands::boundary_plan_operand;
use crate::closures::callable_signature;
use crate::explicit_arguments::reference_contract;
use crate::frame::{Builder, place_type, read_place, temporary, terminate_call, value_type};
use crate::function_items::{FunctionItem, function_item_callee};
use crate::hashed_collections::cloned_collection;
use crate::list_values::cloned_list;
use crate::plan_indices::{plan_index, table_position};
use crate::slice_inputs::read_only_list_slot;
use crate::statements::{finish_return, is_nominal_type, is_owned_callable};
use crate::string_input::{SyntheticFrame, synthetic_builder};

/// Forward a checked named item only when its native input frame differs from the explicit destination.
/// A matching frame keeps the original function item, including its identity and every invocation.
pub(crate) fn adapt_item(
    builder: &mut Builder,
    destination: &incan_mir_plan_native::Place,
    item: FunctionItem,
    source: &[CallableParam],
    span: &SourceSpan,
) -> Result<FunctionItem, String> {
    let Some(IncanType::Function { params, .. }) = builder
        .checked_local_types
        .get(table_position(destination.local.saturating_sub(1)))
    else {
        return Ok(item);
    };
    if !params.iter().any(|parameter| {
        matches!(
            parameter.input_access,
            IncanInputAccess::Owned | IncanInputAccess::Shared
        )
    }) {
        return Ok(item);
    }
    let wanted = callable_signature(&place_type(&builder.locals, destination))?;
    let actual = callable_signature(&item.1)?;
    if wanted == actual {
        return Ok(item);
    }
    let accesses = params
        .iter()
        .map(|parameter| parameter.input_access)
        .collect::<Vec<_>>();
    let name = format!("__incan_callable_inputs_{}_{}", builder.name, builder.synthesized.len());
    let forwarded = forward_item(builder, &name, &item.0, &wanted, &actual, &accesses, source, span)?;
    builder.synthesized.push(forwarded);
    Ok((name.clone(), PlanType::FunctionItem(name, wanted), item.2))
}

/// Invoke the original item through ordinary loan and materialization operations. The frame owns cleanup on
/// both return and unwind when a caller transfers a value that the original item only reads.
fn forward_item(
    builder: &mut Builder,
    name: &str,
    target: &str,
    wanted: &[PlanType],
    actual: &[PlanType],
    accesses: &[IncanInputAccess],
    source: &[CallableParam],
    span: &SourceSpan,
) -> Result<Function, String> {
    let Some((result, inputs)) = wanted.split_last() else {
        return Err("missing callable result".into());
    };
    let Some((actual_result, actual_inputs)) = actual.split_last() else {
        return Err("missing function result".into());
    };
    if result != actual_result
        || inputs.len() != actual_inputs.len()
        || inputs.len() != accesses.len()
        || inputs.len() != source.len()
    {
        return Err("The function's parameters and result do not match the callable type".into());
    }
    let mut locals = Vec::with_capacity(wanted.len());
    locals.push(Local {
        ty: result.clone(),
        span: span.clone(),
    });
    let mut owned = Vec::new();
    let mut parameters = Vec::with_capacity(inputs.len());
    for (index, ty) in inputs.iter().enumerate() {
        locals.push(Local {
            ty: ty.clone(),
            span: span.clone(),
        });
        parameters.push(Parameter {
            name: format!("argument_{index}"),
            ty: ty.clone(),
            span: span.clone(),
        });
        if *ty == PlanType::String || is_nominal_type(ty) || owned_collection(ty) || is_owned_callable(ty) {
            owned.push(plan_index(index) + 1);
        }
    }
    let frame = SyntheticFrame {
        locals,
        parameter_count: plan_index(inputs.len()),
        file: builder.file.clone(),
        module_identity: builder.module_identity.clone(),
        unions: Vec::new(),
        intrinsics: Vec::new(),
        name: name.to_owned(),
        owned,
    };
    let mut forwarder = synthetic_builder(builder.program.clone(), frame);
    forwarder.new_block(span);
    let mut arguments = Vec::with_capacity(inputs.len());
    for (index, (((provided, required), access), source)) in
        inputs.iter().zip(actual_inputs).zip(accesses).zip(source).enumerate()
    {
        arguments.push(forward_input(
            &mut forwarder,
            index,
            provided,
            required,
            *access,
            source.input_access,
            span,
        )?);
    }
    let output = temporary(&mut forwarder, result.clone(), span);
    let callee = function_item_callee(builder, target, span);
    terminate_call(&mut forwarder, callee.kind, arguments, output.clone(), span);
    if *result != PlanType::Never {
        finish_return(&mut forwarder, read_place(output, true, span), span)?;
    }
    builder.externals.append(&mut forwarder.externals);
    Ok(Function::new(
        name.to_owned(),
        parameters,
        result.clone(),
        forwarder.locals,
        forwarder.blocks,
        span.clone(),
    ))
}

/// Reuse the direct-call argument rules for an owned-to-shared loan or a borrowed-to-owned materialization.
fn forward_input(
    builder: &mut Builder,
    index: usize,
    provided: &PlanType,
    required: &PlanType,
    access: IncanInputAccess,
    source_access: IncanInputAccess,
    span: &SourceSpan,
) -> Result<incan_mir_plan_native::Operand, String> {
    let local = plan_index(index) + 1;
    let source = place(local, span);
    if provided == required {
        return Ok(read_place(source, builder.owned.contains(&local), span));
    }
    if let PlanType::List(leaf, depth) | PlanType::ListRef(leaf, depth) = provided
        && read_only_list_slot(PlanType::ListRef(leaf.clone(), *depth)) == *required
    {
        return crate::slice_inputs::shared_list_view(builder, source, span).map(|(operand, _)| operand);
    }
    if access == IncanInputAccess::Owned && reference_contract(required).is_ok_and(|(_, writable)| !writable) {
        let value = Operand::place(
            Place::from_local(LocalId(index.try_into().map_err(|_| "too many callable inputs")?)),
            OwnershipFact::Borrow,
            false,
        );
        return call_argument_operand(builder, &value, required, span, false, IncanInputAccess::InferredShared);
    }
    if access == IncanInputAccess::Shared
        && source_access.is_inferred()
        && reference_contract(provided).is_ok_and(|(referent, writable)| referent == *required && !writable)
    {
        let operand = match provided {
            PlanType::ListRef(..) => read_place(cloned_list(builder, source, span)?, true, span),
            PlanType::SetRef(_) | PlanType::DictRef(..) => cloned_collection(builder, source, span)?,
            _ => boundary_plan_operand(builder, read_place(source, false, span), required, span)?,
        };
        if value_type(builder, &operand)? == *required {
            return Ok(operand);
        }
    }
    Err("The function cannot accept the callable type's input access".into())
}
