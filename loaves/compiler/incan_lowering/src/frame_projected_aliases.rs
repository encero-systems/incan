//! Declare the native accessor that evaluates a checked indexed alias once.

use incan_mir_plan_native::{EnumDeclaration, ExternalFunction, PlanType, SourceSpan};
use incan_semantics_core::IncanType;
use incan_semantics_core::body_ir::{
    Body, Operand, OwnershipFact, PlaceElem, PlaceOperand, Rvalue, Statement, StatementKind,
};
use internal_models_native::namespace_nominal_records::{
    CheckedSequenceRead, CheckedTextInput, CollectionCallFacts, CollectionCallKind,
};

use crate::collections::{collection_arguments, collection_reference};
use crate::frame_collection_uses::{checked_collection_fields_in, checked_text_input, declare_text_input};
use crate::function_frames::FrameSelection;
use crate::lists::{list_element, list_shape};
use crate::nominal_frames::whole_slot;
use crate::operand_borrows::list_slice_declaration;
use crate::slice_inputs::{slice_element, slice_element_declaration};

/// Keep only indexed assignments whose checked destination is the selected reference's own slot.
pub(crate) fn checked_index_alias(body: &Body, statement: &Statement) -> Option<CollectionCallFacts> {
    let StatementKind::Assign {
        place,
        rvalue: Rvalue::Use(Operand::Place(read)),
    } = &statement.kind
    else {
        return None;
    };
    let slot = whole_slot(place)?;
    let mutable = match (read.fact, &body.locals.get(slot)?.ty) {
        (OwnershipFact::Borrow, IncanType::Ref(_)) => false,
        (OwnershipFact::MutBorrow, IncanType::RefMut(_)) => true,
        _ => return None,
    };
    checked_borrow_element(read, mutable, statement.span.start)
}

/// Retain the checked final index where a receiving input borrows the element in place.
pub(crate) fn checked_borrow_element(read: &PlaceOperand, mutable: bool, start: usize) -> Option<CollectionCallFacts> {
    let (PlaceElem::Index(key), prefix) = read.place.projection.split_last()? else {
        return None;
    };
    Some(CollectionCallFacts {
        local: read.place.local_id()?.index(),
        kind: CollectionCallKind::Read {
            fields: checked_collection_fields_in(prefix)?,
            operation: CheckedSequenceRead::BorrowElement {
                key: checked_text_input(key),
                mutable,
            },
        },
        start,
        text_literal: None,
    })
}

/// Declare the same shared signed index or dictionary value loan as the selected alias.
pub(crate) fn declare_shared_index(
    frame: &FrameSelection<'_>,
    storage: &PlanType,
    key: CheckedTextInput,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Result<Option<PlanType>, String> {
    if let Some(declaration) = crate::display_projections::frozen_list_borrow_declaration(storage, span)? {
        let [element] = declaration.type_arguments.as_slice() else {
            return Err("checked frozen list loan has no element type".into());
        };
        let element = element.clone();
        externals.push(declaration);
        return Ok(Some(element));
    }
    if let PlanType::FrozenCollection(name, fields) | PlanType::FrozenCollectionRef(name, fields) = storage
        && incan_lang::lang::types::collections::from_str(name)
            == Some(incan_lang::lang::types::collections::CollectionTypeId::FrozenDict)
        && let [key_type, value] = fields.as_slice()
    {
        if let Some(declaration) = crate::frozen_key_probes::frozen_dictionary_predicate_declaration(
            storage,
            crate::frozen_key_probes::FrozenDictionaryProbe::Entry,
            span,
        )? {
            externals.push(declaration);
            return Ok(Some(value.clone()));
        }
        let (probe_type, probe) = if crate::frozen_key_probes::frozen_dictionary_text_key(key_type) {
            crate::frame_argument_reads::declare_string_probe(frame, key, intrinsics, span, externals)?;
            (PlanType::NativeStr, PlanType::StrRef)
        } else {
            (
                key_type.clone(),
                crate::layout_types::shared_receiver_type(key_type.clone())?,
            )
        };
        let reference = PlanType::FrozenCollectionRef(name.clone(), fields.clone());
        externals.push(crate::display_projections::dictionary_element_declaration(
            reference,
            key_type.clone(),
            probe_type,
            probe,
            value.clone(),
            true,
            span,
        )?);
        return Ok(Some(value.clone()));
    }
    if let Some(element) = slice_element(storage) {
        externals.push(slice_element_declaration(&element, span)?);
        return Ok(Some(element));
    }
    if let Some((leaf, depth)) = list_shape(storage) {
        let element = list_element(&leaf, depth);
        externals.push(list_slice_declaration(
            PlanType::ListRef(leaf, depth),
            std::slice::from_ref(&element),
            false,
            span,
        )?);
        externals.push(slice_element_declaration(&element, span)?);
        return Ok(Some(element));
    }
    if let Ok([key_type, value]) = <[PlanType; 2]>::try_from(collection_arguments(storage)) {
        if matches!(key_type, PlanType::Tuple(_) | PlanType::Unit) {
            return Ok(None);
        }
        let (probe_type, probe) = if key_type == PlanType::String {
            crate::frame_argument_reads::declare_string_probe(frame, key, intrinsics, span, externals)?;
            (PlanType::NativeStr, PlanType::StrRef)
        } else {
            let probe = crate::layout_types::shared_receiver_type(key_type.clone())?;
            (key_type.clone(), probe)
        };
        externals.push(crate::display_projections::dictionary_element_declaration(
            collection_reference(storage, false),
            key_type,
            probe_type,
            probe,
            value.clone(),
            false,
            span,
        )?);
        return Ok(Some(value));
    }
    Ok(None)
}

/// Close an indexed reborrow with the checked key's ownership and the element's exact exclusive carrier.
pub(crate) fn declare_exclusive_index(
    frame: &FrameSelection<'_>,
    storage: &PlanType,
    key: CheckedTextInput,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Result<(), String> {
    if let Some((leaf, depth)) = list_shape(storage) {
        let declaration = match crate::element_borrows::stored_list_reborrow_declaration(leaf.clone(), depth, span) {
            Some(declaration) => declaration,
            None => crate::element_borrows::mutable_list_element_declaration(leaf, depth, span)?,
        };
        externals.push(declaration);
    } else if let Ok([key_type, value]) = <[PlanType; 2]>::try_from(collection_arguments(storage))
        && !matches!(key_type, PlanType::Tuple(_) | PlanType::Unit)
    {
        externals.extend(declare_text_input(frame, key, &key_type, intrinsics, span)?);
        externals.push(crate::element_borrows::mutable_dictionary_element_declaration(
            storage, key_type, value, span,
        )?);
    }
    Ok(())
}
