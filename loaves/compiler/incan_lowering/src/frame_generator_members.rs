//! Close native generator calls from checked receivers, arguments, and result storage.

use incan_mir_plan_native::{Callee as NativeCallee, EnumDeclaration, ExternalFunction, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{
    ArgumentElement, Body, BuiltinFnId, CallableTarget, Callee, Constant, Operand, OwnershipFact, Statement,
    StatementKind,
};
use internal_models_native::namespace_nominal_records::{
    CheckedOperandAccess, CheckedTextInput, ClosureBranch, CollectionCallFacts, CollectionCallKind,
    GeneratorMemberFacts, NativeOperandFacts,
};

use crate::closure_evaluator::LiftedDeclaration;
use crate::frame_collection_uses::selected_field_type;
use crate::frame_native_operands::{checked_body_operand, declare_native_operands};
use crate::function_frames::FrameSelection;
use crate::generator_adapters::{AdapterAbi, adapter_declaration, is_generator_adapter};
use crate::generator_consumers::{consumer_declaration, consumer_result, is_generator_consumer};
use crate::helper_sites::HelperSite;
use crate::nominal_frames::whole_slot;

/// Retain a selected generator method and written operands at its checked lexical call site.
pub(crate) fn checked_member(
    body: &Body,
    statement: &Statement,
    position: usize,
    branches: &[ClosureBranch],
) -> Option<CollectionCallFacts> {
    let StatementKind::Call {
        callee: Callee::Method(target),
        args,
        destination,
        ..
    } = &statement.kind
    else {
        return None;
    };
    let method = target.builtin_generator().or_else(|| target.builtin_iterator())?;
    if !is_generator_consumer(method) && !is_generator_adapter(method) {
        return None;
    }
    let (source, arguments) = args.split_first()?;
    let Operand::Place(read) = source.as_one()? else {
        return None;
    };
    let local = whole_slot(&read.place)?;
    let arguments = prepare_operands(body, arguments)?;
    Some(CollectionCallFacts {
        local,
        kind: CollectionCallKind::GeneratorMember(GeneratorMemberFacts {
            method,
            arguments,
            result: destination.as_ref().and_then(whole_slot),
            statement: position,
            branches: branches.to_vec(),
        }),
        start: statement.span.start,
        text_literal: None,
    })
}

/// Retain the checked zip result and its two written inputs in source order.
pub(crate) fn checked_zip(body: &Body, statement: &Statement) -> Option<CollectionCallFacts> {
    let StatementKind::Call {
        callee: Callee::Function(CallableTarget::Named(target)),
        args,
        destination: Some(destination),
        ..
    } = &statement.kind
    else {
        return None;
    };
    if target.builtin != Some(BuiltinFnId::Zip) {
        return None;
    }
    Some(CollectionCallFacts {
        local: whole_slot(destination)?,
        kind: CollectionCallKind::GeneratorZip(prepare_operands(body, args)?.try_into().ok()?),
        start: statement.span.start,
        text_literal: None,
    })
}

/// Preserve the source slots and selected boundaries of the arguments.
fn prepare_operands(body: &Body, arguments: &[ArgumentElement]) -> Option<Vec<NativeOperandFacts>> {
    arguments
        .iter()
        .enumerate()
        .map(|(slot, argument)| prepare_operand(body, slot, argument.as_one()?))
        .collect()
}

/// Record scalar values that pass directly into the selected runtime call.
fn prepare_operand(body: &Body, parameter: usize, operand: &Operand) -> Option<NativeOperandFacts> {
    if let Some(selected) = checked_body_operand(body, parameter, operand) {
        return Some(selected);
    }
    let value = match operand {
        Operand::Place(read) if read.fact == OwnershipFact::Copy => CheckedTextInput::Local {
            slot: whole_slot(&read.place)?,
            clone: false,
        },
        Operand::Constant(Constant::Int(_) | Constant::TypedNumeric(_)) => CheckedTextInput::Other,
        _ => return None,
    };
    Some(NativeOperandFacts {
        parameter,
        value,
        fields: Vec::new(),
        access: CheckedOperandAccess::Direct,
        indexed_field: Vec::new(),
        payload_steps: Vec::new(),
    })
}

/// Close the exact native adapter or consumer selected by checked method lookup.
#[allow(clippy::too_many_arguments)] // A member's declaration carries operands, native calls, and lifted helpers.
pub(crate) fn declare_member(
    frame: &FrameSelection<'_>,
    receiver: usize,
    call: &GeneratorMemberFacts,
    pairs: &[i64],
    intrinsics: &[EnumDeclaration],
    owner: &str,
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<NativeCallee>,
    helpers: &mut Vec<LiftedDeclaration>,
) -> Result<(), String> {
    use incan_lang::lang::surface::iterator_methods::IteratorMethodId;

    let method = call.method;
    let source = selected_generator_storage(frame, receiver, &[], intrinsics, pairs)?;
    let result = if let Some(result) = call.result {
        selected_generator_storage(frame, result, &[], intrinsics, pairs)?
    } else {
        consumer_result(method, &source)
    };
    let declaration = if is_generator_consumer(method) {
        consumer_declaration(method, source, result, span)?
    } else {
        let context = if matches!(method, IteratorMethodId::Zip | IteratorMethodId::FlatMap) {
            let [argument] = call.arguments.as_slice() else {
                return Err("checked generator adapter lost its context operand".into());
            };
            Some(operand_type(frame, argument, intrinsics, pairs)?)
        } else {
            None
        };
        match adapter_declaration(method, source, context.as_ref(), result, span)? {
            AdapterAbi::Runtime(declaration) => declaration,
            AdapterAbi::ModelMap(map) => {
                return map.declare(
                    owner,
                    &HelperSite::closure_suffix(&call.branches, call.statement),
                    span,
                    externals,
                    helpers,
                );
            }
        }
    };
    declare_native_operands(
        frame,
        &call.arguments,
        &declaration.parameters[1..],
        intrinsics,
        span,
        externals,
        effects,
    )?;
    externals.push(declaration);
    Ok(())
}

/// Declare builtin zip over the two checked owned list or generator carriers.
pub(crate) fn declare_zip(
    frame: &FrameSelection<'_>,
    result: usize,
    inputs: &[NativeOperandFacts; 2],
    pairs: &[i64],
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<NativeCallee>,
) -> Result<(), String> {
    let left = operand_type(frame, &inputs[0], intrinsics, pairs)?;
    let right = operand_type(frame, &inputs[1], intrinsics, pairs)?;
    let result = selected_generator_storage(frame, result, &[], intrinsics, pairs)?;
    let declaration = match &result {
        PlanType::Generator(..) => crate::generator_adapters::zip_declaration(left, right, result, span)?,
        PlanType::ZipIterator(left_item, right_item) => crate::tuple_iterators::zip_declaration(
            "zip_lists",
            left_item,
            right_item,
            vec![left, right],
            result.clone(),
            span,
        ),
        _ => return Err("checked zip result has no pair carrier".into()),
    };
    declare_native_operands(
        frame,
        inputs,
        &declaration.parameters,
        intrinsics,
        span,
        externals,
        effects,
    )?;
    externals.push(declaration);
    Ok(())
}

/// Close an operation's source storage only after the checked frame selected its concrete types.
fn operand_type(
    frame: &FrameSelection<'_>,
    operand: &NativeOperandFacts,
    intrinsics: &[EnumDeclaration],
    pairs: &[i64],
) -> Result<PlanType, String> {
    let CheckedTextInput::Local { slot, .. } = operand.value else {
        return Err("checked generator call lost an operand slot".into());
    };
    selected_generator_storage(frame, slot, &operand.fields, intrinsics, pairs)
}

/// Close the storage of a cursor or pair-producing slot with the same shape as its native frame local.
pub(super) fn selected_generator_storage(
    frame: &FrameSelection<'_>,
    slot: usize,
    fields: &[internal_models_native::namespace_nominal_records::FrameFieldRead],
    intrinsics: &[EnumDeclaration],
    pairs: &[i64],
) -> Result<PlanType, String> {
    let ty = selected_field_type(frame, slot, fields, intrinsics)?;
    Ok(crate::pair_generators::selected_pair_storage(
        ty,
        crate::plan_indices::plan_index(slot) + 1,
        pairs,
    ))
}
