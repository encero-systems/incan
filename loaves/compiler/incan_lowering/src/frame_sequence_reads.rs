//! Declare exact reads of checked list, slice, and dictionary storage.

use incan_mir_plan_native::{EnumDeclaration, ExternalFunction, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{
    Body, Callee, FormatPart, FormatStyle, HelperOp, Operand, OwnershipFact, PlaceElem, Rvalue, Statement,
    StatementKind,
};
use internal_models_native::namespace_nominal_records::{
    CheckedSequenceRead, CheckedTextInput, CollectionCallFacts, CollectionCallKind, FrameFieldRead,
};

use crate::collections::{collection_arguments, collection_declaration, collection_reference};
use crate::frame_collection_uses::{
    checked_collection_fields_in, checked_text_input, declare_text_input, selected_field_type,
};
use crate::frame_runtime::FrameRuntimeCall;
use crate::function_frames::FrameSelection;
use crate::hashed_collections::CollectionPoll;
use crate::lists::{list_element, list_shape};
use crate::operand_borrows::list_slice_declaration;
use crate::slice_inputs::{slice_element, slice_element_declaration, viewed_list_shape};

/// Visit operands that materialize an indexed element or slice before the statement's own operation.
pub(crate) fn visit_sequence_reads(body: &Body, statement: &Statement, mut retain: impl FnMut(CollectionCallFacts)) {
    let mut visit = |operand, text_input| {
        if let Some(read) = selected_read(operand, statement.span.start, text_input) {
            retain(read);
        }
    };
    match &statement.kind {
        StatementKind::Assign {
            rvalue: Rvalue::Use(value) | Rvalue::UnaryOp(_, value),
            ..
        } => visit(value, false),
        StatementKind::Assign {
            rvalue: Rvalue::BinaryOp(_, left, right),
            ..
        } => {
            visit(left, false);
            visit(right, false);
        }
        StatementKind::Assign {
            rvalue: Rvalue::Format(parts),
            ..
        } => {
            for part in parts {
                if let FormatPart::Expr {
                    operand,
                    style: FormatStyle::Display,
                } = part
                {
                    visit(operand, false);
                }
            }
        }
        StatementKind::Return { value: Some(value) } if body.returned_view.is_none() => visit(value, false),
        StatementKind::Call {
            callee: Callee::Helper(HelperOp::ListConcat),
            args,
            ..
        } => {
            for value in args.iter().filter_map(|argument| argument.as_one()) {
                if matches!(value, Operand::Place(read) if matches!(read.place.projection.last(), Some(PlaceElem::Slice { .. })))
                {
                    visit(value, false);
                }
            }
        }
        StatementKind::Call { callee, args, .. } => {
            if let Some(helper) = crate::strings::CheckedTextHelper::for_call(callee, args) {
                for value in args.iter().take(helper.arity()).filter_map(|arg| arg.as_one()) {
                    visit(value, true);
                }
            }
        }
        _ => {}
    }
}

/// Retain a value read with one final index or slice and a canonical nominal prefix.
fn selected_read(operand: &Operand, start: usize, text_input: bool) -> Option<CollectionCallFacts> {
    let Operand::Place(read) = operand else {
        return None;
    };
    if matches!(read.fact, OwnershipFact::MutBorrow | OwnershipFact::Unknown) {
        return None;
    }
    let (last, prefix) = read.place.projection.split_last()?;
    let operation = match last {
        PlaceElem::Index(key) => {
            // An owned vector's last-use move can swap and pop rather than copy.
            if prefix.is_empty() && read.fact == OwnershipFact::Move && read.last_use {
                return None;
            }
            let key = checked_text_input(key);
            if text_input && read.fact == OwnershipFact::Borrow {
                CheckedSequenceRead::BorrowText(key)
            } else {
                CheckedSequenceRead::Index(key)
            }
        }
        PlaceElem::Slice { .. } => CheckedSequenceRead::Slice,
        _ => return None,
    };
    Some(CollectionCallFacts {
        local: read.place.local_id()?.index(),
        kind: CollectionCallKind::Read {
            fields: checked_collection_fields_in(prefix)?,
            operation,
        },
        text_literal: None,
        start,
    })
}

/// Declare the selected read through the closed carrier of its checked receiver.
pub(crate) fn declare_sequence_read(
    frame: &FrameSelection<'_>,
    local: usize,
    fields: &[FrameFieldRead],
    operation: CheckedSequenceRead,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Result<(), String> {
    let storage = selected_field_type(frame, local, fields, intrinsics)?;
    match operation {
        CheckedSequenceRead::Slice => {
            if let Some((leaf, depth)) = viewed_list_shape(&storage) {
                let element = list_element(&leaf, depth);
                if slice_element(&storage).is_none() {
                    externals.push(list_slice_declaration(
                        PlanType::ListRef(leaf.clone(), depth),
                        std::slice::from_ref(&element),
                        false,
                        span,
                    )?);
                }
                externals.push(crate::list_values::list_range_declaration(leaf, depth, span));
            }
        }
        CheckedSequenceRead::Index(key) | CheckedSequenceRead::BorrowText(key) => {
            let borrows_text = matches!(operation, CheckedSequenceRead::BorrowText(_));
            if let Some(element) = slice_element(&storage) {
                externals.push(slice_element_declaration(&element, span)?);
                if element == PlanType::String && !borrows_text {
                    externals.push(FrameRuntimeCall::CloneText.declare(span));
                }
            } else if let Some((leaf, depth)) = list_shape(&storage) {
                let element = list_element(&leaf, depth);
                if borrows_text && element == PlanType::String {
                    externals.push(list_slice_declaration(
                        PlanType::ListRef(leaf, depth),
                        std::slice::from_ref(&element),
                        false,
                        span,
                    )?);
                    externals.push(slice_element_declaration(&element, span)?);
                } else {
                    externals.push(CollectionPoll::Item(element).declare(&storage, span)?);
                }
            } else if !borrows_text {
                declare_dictionary_read(frame, storage, key, intrinsics, span, externals)?;
            }
        }
    }
    Ok(())
}

/// Close the dictionary accessor's owned key and result after selecting the checked receiver fields.
fn declare_dictionary_read(
    frame: &FrameSelection<'_>,
    storage: PlanType,
    key: CheckedTextInput,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Result<(), String> {
    let Ok([key_type, value]) = <[PlanType; 2]>::try_from(collection_arguments(&storage)) else {
        return Ok(());
    };
    if matches!(key_type, PlanType::Unit | PlanType::Tuple(_)) {
        return Ok(());
    }
    externals.extend(declare_text_input(frame, key, &key_type, intrinsics, span)?);
    externals.push(collection_declaration(
        &storage,
        "get",
        vec![collection_reference(&storage, false), key_type],
        value,
        span,
    )?);
    Ok(())
}
