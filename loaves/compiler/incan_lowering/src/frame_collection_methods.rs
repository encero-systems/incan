//! Declare checker-selected collection methods before opening a frame's executable.

use incan_lang::lang::surface::dict_methods::DictMethodId;
use incan_lang::lang::surface::list_methods::ListMethodId;
use incan_lang::lang::surface::set_methods::SetMethodId;
use incan_mir_plan_native::{Callee as NativeCallee, EnumDeclaration, ExternalFunction, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{Callee, HelperOp, Operand, OwnershipFact, PlaceElem, Statement, StatementKind};
use internal_models_native::namespace_nominal_records::{
    CheckedCollectionMethod, CheckedOperandAccess, CheckedTextInput, CollectionCallFacts, CollectionCallKind,
    CollectionMethodFacts, NativeOperandFacts,
};

use crate::collections::{
    collection_arguments, collection_declaration, collection_insert_declaration, collection_reference,
    dictionary_method_signature,
};
use crate::frame_collection_uses::{
    checked_collection_fields_in, checked_text_input, declare_collection_copy, declare_text_input, selected_field_type,
};
use crate::function_frames::FrameSelection;
use crate::lists::list_shape;
use crate::nominal_frames::whole_slot;
use crate::plan_indices::plan_index;

/// Retain the checked method, receiver and arguments independently of their emitted operand types.
pub(crate) fn checked_collection_method(statement: &Statement) -> Option<CollectionCallFacts> {
    let StatementKind::Call {
        callee,
        args,
        destination,
        ..
    } = &statement.kind
    else {
        return None;
    };
    let method = match callee {
        Callee::Method(target) => {
            if let Some(method) = target.builtin_list() {
                if matches!(
                    method,
                    ListMethodId::Contains | ListMethodId::Reserve | ListMethodId::ReserveExact
                ) {
                    return None;
                }
                CheckedCollectionMethod::List(method)
            } else if let Some(method) = target.builtin_dict() {
                CheckedCollectionMethod::Dictionary(method)
            } else {
                CheckedCollectionMethod::Set(target.builtin_set()?)
            }
        }
        Callee::Helper(HelperOp::DictContainsKey | HelperOp::DictNotContainsKey) => {
            CheckedCollectionMethod::Dictionary(DictMethodId::ContainsKey)
        }
        Callee::Helper(HelperOp::SetContains | HelperOp::SetNotContains) => {
            CheckedCollectionMethod::Set(SetMethodId::Contains)
        }
        _ => return None,
    };
    let (receiver, inputs) = args.split_first()?;
    let Operand::Place(read) = receiver.as_one()? else {
        return None;
    };
    let projected_inputs = inputs
        .iter()
        .enumerate()
        .filter_map(|(slot, input)| {
            let operand = input.as_one()?;
            let facts = crate::frame_native_operands::checked_operand(slot, operand)?;
            (facts.access != CheckedOperandAccess::Direct
                || !facts.fields.is_empty()
                || facts.value != checked_text_input(operand))
            .then_some(facts)
        })
        .collect();
    let inputs = inputs
        .iter()
        .map(|input| input.as_one().map(checked_text_input))
        .collect::<Option<_>>()?;
    let (receiver_index, fields) = match read.place.projection.split_last() {
        Some((PlaceElem::Index(key), fields))
            if read.fact == OwnershipFact::MutBorrow && method.mutates_indexed_list() =>
        {
            (Some(checked_text_input(key)), fields)
        }
        _ => (None, read.place.projection.as_slice()),
    };
    let result = destination.as_ref().and_then(whole_slot);
    Some(CollectionCallFacts {
        local: read.place.local_id()?.index(),
        kind: CollectionCallKind::Method(CollectionMethodFacts {
            fields: checked_collection_fields_in(fields)?,
            receiver_index,
            method,
            inputs,
            projected_inputs,
            result,
        }),
        start: statement.span.start,
        text_literal: None,
    })
}

/// Declare the selected method and the conversions its checked input carriers perform.
pub(crate) fn declare_collection_method(
    frame: &FrameSelection<'_>,
    slot: usize,
    call: &CollectionMethodFacts,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<NativeCallee>,
) -> Result<(), String> {
    let container = selected_field_type(frame, slot, &call.fields, intrinsics)?;
    let storage = match call.receiver_index {
        Some(_) if let Some((leaf, depth)) = list_shape(&container) => crate::lists::list_element(&leaf, depth),
        Some(_) => {
            let Ok([_, value]) = <[PlanType; 2]>::try_from(collection_arguments(&container)) else {
                return Ok(());
            };
            value
        }
        None => container.clone(),
    };
    let (declaration, lent_receiver) = match call.method {
        CheckedCollectionMethod::List(method) => {
            let count = call.inputs.len() + 1;
            if let Some(element) = crate::slice_inputs::slice_element(&storage) {
                (
                    crate::slice_inputs::declare_slice_method(method, count, &element, span)?,
                    true,
                )
            } else {
                let Some((leaf, depth)) = list_shape(&storage) else {
                    return Ok(());
                };
                (
                    Some(crate::list_methods::declare_list_method(
                        method, &leaf, depth, count, span,
                    )?),
                    false,
                )
            }
        }
        CheckedCollectionMethod::Set(_) | CheckedCollectionMethod::Dictionary(_) => {
            (declare_hashed_method(frame, &storage, call, intrinsics, span)?, false)
        }
    };
    if let Some(declaration) = declaration {
        let parameters = &declaration.parameters[1..];
        let mut projected = call.projected_inputs.iter().peekable();
        for (slot, (&input, expected)) in call.inputs.iter().zip(parameters).enumerate() {
            if projected.peek().is_some_and(|input| input.parameter == slot) {
                if let Some(input) = projected.next() {
                    crate::frame_native_operands::declare_retained_operand(
                        frame, input, expected, intrinsics, span, externals, effects,
                    )?;
                }
            } else if matches!(expected, PlanType::Model(..) | PlanType::Enum(..))
                && matches!(input, CheckedTextInput::Local { .. })
            {
                let operand = NativeOperandFacts {
                    parameter: slot,
                    value: input,
                    fields: Vec::new(),
                    access: CheckedOperandAccess::Direct,
                    indexed_field: Vec::new(),
                    payload_steps: Vec::new(),
                };
                crate::frame_native_operands::declare_retained_operand(
                    frame, &operand, expected, intrinsics, span, externals, effects,
                )?;
            } else if lent_receiver && *expected == PlanType::StringRef {
                if matches!(input, CheckedTextInput::Literal | CheckedTextInput::Frozen) {
                    externals.push(crate::frame_runtime::FrameRuntimeCall::ConcatText.declare(span));
                }
            } else {
                externals.extend(declare_text_input(frame, input, expected, intrinsics, span)?);
                if let CheckedTextInput::Local { slot, clone } = input
                    && (crate::call_arguments::owned_collection(expected) || matches!(expected, PlanType::ListRef(..)))
                {
                    let source = selected_field_type(frame, slot, &[], intrinsics)?;
                    if (crate::call_arguments::owned_collection(expected) && (clone || source != *expected))
                        || crate::slice_inputs::slice_element(&source).is_some()
                    {
                        externals.extend(declare_collection_copy(&source, span)?);
                    }
                }
            }
        }
        if let Some(key) = call.receiver_index {
            crate::frame_projected_aliases::declare_exclusive_index(
                frame, &container, key, intrinsics, span, externals,
            )?;
        }
        externals.push(declaration);
    }
    Ok(())
}

/// Select the checked hash access, using the result slot for an optional dictionary lookup.
fn declare_hashed_method(
    frame: &FrameSelection<'_>,
    storage: &PlanType,
    call: &CollectionMethodFacts,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
) -> Result<Option<ExternalFunction>, String> {
    let elements = collection_arguments(storage);
    let Some(key) = elements.first() else {
        return Ok(None);
    };
    let signature = |operation: &str, mutable, arguments, result| {
        let parameters = std::iter::once(collection_reference(storage, mutable))
            .chain(arguments)
            .collect();
        collection_declaration(storage, operation, parameters, result, span)
    };
    match (call.method, call.inputs.len()) {
        (
            CheckedCollectionMethod::Set(SetMethodId::Contains)
            | CheckedCollectionMethod::Dictionary(DictMethodId::ContainsKey),
            1,
        ) => signature("contains", false, vec![key.clone()], PlanType::Bool).map(Some),
        (
            CheckedCollectionMethod::Set(SetMethodId::Clear) | CheckedCollectionMethod::Dictionary(DictMethodId::Clear),
            0,
        ) => signature(
            incan_lang::lang::surface::methods::CLEAR,
            true,
            Vec::new(),
            PlanType::Unit,
        )
        .map(Some),
        (
            CheckedCollectionMethod::Set(SetMethodId::Add) | CheckedCollectionMethod::Dictionary(DictMethodId::Insert),
            arity,
        ) if arity == elements.len() => collection_insert_declaration(storage, span).map(Some),
        (CheckedCollectionMethod::Dictionary(DictMethodId::Get), 1) => {
            let Some(result) = call.result else {
                return Ok(None);
            };
            let result = selected_field_type(frame, result, &[], intrinsics)?;
            signature("optional", false, vec![key.clone()], result).map(Some)
        }
        (
            CheckedCollectionMethod::Dictionary(
                method @ (DictMethodId::Get | DictMethodId::Keys | DictMethodId::Values),
            ),
            arity,
        ) => {
            let (operation, inputs, result) = dictionary_method_signature(storage, method, plan_index(arity + 1))?;
            signature(&operation, false, inputs, result).map(Some)
        }
        _ => Ok(None),
    }
}
