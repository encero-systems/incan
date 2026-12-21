//! Close an aggregate's checked spread sources before preparing any of its owned entries.

use incan_lang::lang::types::collections::{self as collection_types, CollectionTypeId};
use incan_mir_plan_native::{Callee, EnumDeclaration, ExternalFunction, PlanType, SourceSpan, tuple_element_type};
use incan_semantics_core::body_ir::{
    AggregateKind, ArgumentElement, Body, Constant, DictEntry, Operand, OwnershipFact, PlaceElem, Rvalue, Statement,
    StatementKind,
};
use incan_semantics_core::{IncanPrimitiveType, IncanType};
use internal_models_native::namespace_nominal_records::{
    CheckedLiteralEntry, CheckedOperandAccess, CheckedTextInput, CollectionCallFacts, CollectionCallKind,
    NativeOperandFacts,
};

use crate::callable_item_declarations::StoredItemUses;
use crate::closure_evaluator::LiftedDeclaration;
use crate::collections::{
    collection_arguments, collection_extension, collection_insert_declaration, collection_owned,
    empty_collection_declaration,
};
use crate::frame_collection_uses::{checked_collection_fields, selected_field_type};
use crate::frame_native_operands::{
    checked_body_operand, checked_operand, declare_pointer_operand, declare_retained_operand,
};
use crate::frame_runtime::FrameRuntimeCall;
use crate::function_frames::FrameSelection;
use crate::helper_sites::HelperSite;
use crate::lists::{list_element, list_shape, list_type_for_element};
use crate::slice_inputs::{slice_element, viewed_list_shape};

/// Retain a literal with a spread or a checked hash entry that requires its own operand preparation.
pub(crate) fn checked_typed_literal(body: &Body, statement: &Statement) -> Option<CollectionCallFacts> {
    let StatementKind::Assign { place, rvalue } = &statement.kind else {
        return None;
    };
    let frozen_list = crate::nominal_frames::whole_slot(place)
        .and_then(|slot| body.locals.get(slot))
        .is_some_and(|local| local.ty.collection_arguments(CollectionTypeId::FrozenList).is_some());
    let entries = match rvalue {
        Rvalue::Aggregate(kind @ (AggregateKind::List | AggregateKind::Set), items)
            if frozen_list
                || items.iter().any(|item| {
                    matches!(item, ArgumentElement::Spread(_))
                        || item.as_one().is_some_and(|operand| {
                            if *kind == AggregateKind::List {
                                callable_entry(body, operand)
                                    || crate::frame_indexed_fields::checked_indexed_field(operand).is_some()
                                    || frozen_text_entry(body, operand)
                                    || matches!(operand, Operand::Constant(Constant::Bytes(_)))
                            } else {
                                owns_prepared_entry(body, operand)
                            }
                        })
                }) =>
        {
            items
                .iter()
                .map(|item| match item {
                    ArgumentElement::Spread(spread) => {
                        if *kind == AggregateKind::Set
                            && let Operand::Constant(Constant::FrozenAggregate(ty, _)) = &spread.source
                        {
                            return Some(CheckedLiteralEntry::FrozenSetSpread(ty.clone()));
                        }
                        Some(CheckedLiteralEntry::Spread(checked_operand(0, &spread.source)))
                    }
                    item => Some(CheckedLiteralEntry::Value(checked_body_operand(
                        body,
                        0,
                        item.as_one()?,
                    ))),
                })
                .collect::<Option<_>>()?
        }
        Rvalue::Dict(items)
            if items.iter().any(|item| match item {
                DictEntry::Spread(_) => true,
                DictEntry::Pair(key, value) => [key, value]
                    .into_iter()
                    .any(|entry| callable_entry(body, entry) || owns_prepared_entry(body, entry)),
            }) =>
        {
            items
                .iter()
                .map(|item| match item {
                    DictEntry::Spread(spread) => CheckedLiteralEntry::Spread(checked_operand(0, &spread.source)),
                    DictEntry::Pair(key, value) => CheckedLiteralEntry::Pair([
                        checked_body_operand(body, 0, key),
                        checked_body_operand(body, 1, value),
                    ]),
                })
                .collect()
        }
        _ => return None,
    };
    Some(CollectionCallFacts {
        local: place.local_id()?.index(),
        kind: CollectionCallKind::SpreadLiteral {
            fields: checked_collection_fields(place)?,
            entries,
        },
        start: statement.span.start,
        text_literal: None,
    })
}

/// A plain frozen text entry can materialize an owned string even when the list does not spread.
fn frozen_text_entry(body: &Body, operand: &Operand) -> bool {
    match operand {
        Operand::Constant(Constant::FrozenStr(_)) => true,
        Operand::Place(read) => crate::nominal_frames::whole_slot(&read.place)
            .and_then(|slot| body.locals.get(slot))
            .is_some_and(|local| local.ty == IncanType::Primitive(IncanPrimitiveType::FrozenStr)),
        _ => false,
    }
}

/// A checked callable entry can require an owning view even in a list without spreads.
fn callable_entry(body: &Body, operand: &Operand) -> bool {
    let Operand::Place(read) = operand else { return false };
    read.place.projection.is_empty()
        && read
            .place
            .local_id()
            .and_then(|slot| body.locals.get(slot.index()))
            .is_some_and(|local| matches!(local.ty.callable_view_signature(), IncanType::Function { .. }))
}

/// Identify a written hash entry whose checked projection or ownership can require a native copy.
fn owns_prepared_entry(body: &Body, operand: &Operand) -> bool {
    let Operand::Place(read) = operand else { return false };
    let Some(local) = read.place.local_id().and_then(|slot| body.locals.get(slot.index())) else {
        return false;
    };
    if !read.place.projection.is_empty() {
        return match read.fact {
            OwnershipFact::Copy => read
                .place
                .projection
                .iter()
                .any(|step| matches!(step, PlaceElem::Index(_) | PlaceElem::Slice { .. })),
            OwnershipFact::Borrow | OwnershipFact::Clone | OwnershipFact::Move => true,
            _ => false,
        };
    }
    matches!(read.fact, OwnershipFact::Borrow | OwnershipFact::Clone)
        && matches!(
            &local.ty,
            IncanType::Named(_)
                | IncanType::Generic { .. }
                | IncanType::TypeVar(_)
                | IncanType::SelfType
                | IncanType::RustInteropPath(_)
                | IncanType::Ref(_)
                | IncanType::RefMut(_)
        )
}

/// Declare one allocation and the exact inserts and splices in their checked order.
pub(crate) fn declare_literal(
    frame: &FrameSelection<'_>,
    output: PlanType,
    entries: &[CheckedLiteralEntry],
    intrinsics: &[EnumDeclaration],
    (owner, local, span): (&str, usize, &SourceSpan),
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
    (callable_storage, helpers): (&mut StoredItemUses, &mut Vec<LiftedDeclaration>),
) -> Result<(), String> {
    let freeze = if matches!(&output, PlanType::FrozenCollection(name, _)
        if collection_types::from_str(name) == Some(CollectionTypeId::FrozenList))
    {
        Some(crate::list_values::freeze_list_declaration(&output, span)?)
    } else {
        None
    };
    let output = freeze.as_ref().map_or(output, |freeze| freeze.parameters[0].clone());
    let list = list_shape(&output);
    let (initialize, insert, elements) = if let Some((leaf, depth)) = &list {
        let element = list_element(leaf, *depth);
        let empty = crate::builtins::list_declaration(
            crate::builtins::EMPTY_LIST,
            element.clone(),
            Vec::new(),
            output.clone(),
            span,
        );
        (
            empty,
            crate::list_values::append_list_declaration(leaf, *depth, span),
            vec![element],
        )
    } else {
        (
            empty_collection_declaration(&output, span)?,
            collection_insert_declaration(&output, span)?,
            collection_arguments(&output),
        )
    };
    externals.push(initialize);
    let mut insert = Some(insert);
    for (entry, literal) in entries.iter().enumerate() {
        let inputs = match literal {
            CheckedLiteralEntry::Value(value) => std::slice::from_ref(value),
            CheckedLiteralEntry::Pair(pair) => pair.as_slice(),
            CheckedLiteralEntry::Spread(source) => {
                if let Some(source) = source {
                    declare_spread(frame, &output, source, intrinsics, span, externals, effects)?;
                }
                continue;
            }
            CheckedLiteralEntry::FrozenSetSpread(source) => {
                let source =
                    crate::type_parameters::substitute(source, &frame.body.type_parameters, frame.type_arguments)?;
                let storage = crate::layout_types::native_source_type(
                    &frame.program.constructors,
                    &frame.program.nominals,
                    &frame.program.enums,
                    frame.unions,
                    &source,
                    intrinsics,
                    frame.file,
                )?;
                let snapshot = crate::list_iteration::frozen_list_snapshot_declaration(storage, span)?;
                let (_, extension) = collection_extension(&output, &snapshot.return_type, span)?;
                externals.extend([snapshot, extension]);
                continue;
            }
        };
        if inputs.len() != elements.len() {
            return Err("unsupported Body IR checked literal arity".into());
        }
        for (position, (input, expected)) in inputs.iter().zip(&elements).enumerate() {
            if let Some(input) = input {
                callable_storage.retain(input, expected, span);
                let site = HelperSite::CollectionElement {
                    local,
                    entry,
                    input: position,
                };
                declare_pointer_operand(
                    frame,
                    input,
                    expected,
                    intrinsics,
                    (owner, &site.suffix(), span),
                    (callable_storage, helpers),
                )?;
                declare_retained_operand(frame, input, expected, intrinsics, span, externals, effects)?;
            }
        }
        externals.extend(insert.take());
    }
    externals.extend(freeze);
    Ok(())
}

/// Declare a checked splice and the snapshot its source may need to supply an owned list or map.
fn declare_spread(
    frame: &FrameSelection<'_>,
    destination: &PlanType,
    source: &NativeOperandFacts,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<(), String> {
    let stored = if let CheckedTextInput::Local { slot, .. } = source.value {
        let prefix = selected_field_type(frame, slot, &source.fields, intrinsics)?;
        let Some(stored) = spread_source_type(prefix, source.access) else {
            return Ok(());
        };
        stored
    } else if matches!(source.access, CheckedOperandAccess::BytesLiteral { .. }) {
        PlanType::List(incan_mir_plan_native::ListLeaf::U8, 1)
    } else {
        return Ok(());
    };
    if source.access == CheckedOperandAccess::Direct
        && source.fields.is_empty()
        && let Some((leaf, depth)) = list_shape(destination)
        && let PlanType::Tuple(fields) | PlanType::TupleRef(fields) | PlanType::TupleMutRef(fields) = &stored
    {
        let element = list_element(&leaf, depth);
        for field in fields {
            if tuple_element_type(field) != element {
                return Err("unsupported Body IR tuple spread element type".into());
            }
            if element == PlanType::String {
                externals.push(FrameRuntimeCall::CloneText.declare(span));
            }
            externals.push(crate::list_values::append_list_declaration(&leaf, depth, span));
        }
        return Ok(());
    }
    let supplied = spread_storage(frame, source, stored, destination, intrinsics, span, externals, effects)?;
    if let Some((leaf, depth)) = list_shape(destination) {
        externals.push(crate::list_values::move_into_list_declaration(&leaf, depth, span));
    } else {
        let (_, declaration) = collection_extension(destination, &supplied, span)?;
        externals.push(declaration);
    }
    Ok(())
}

/// Distinguish the operand carrier from the storage whose element or range it selects.
fn spread_source_type(prefix: PlanType, access: CheckedOperandAccess) -> Option<PlanType> {
    match access {
        CheckedOperandAccess::Direct => Some(prefix),
        CheckedOperandAccess::Slice => viewed_list_shape(&prefix).map(|(leaf, depth)| PlanType::List(leaf, depth)),
        CheckedOperandAccess::Index { .. } => viewed_list_shape(&prefix)
            .map(|(leaf, depth)| list_element(&leaf, depth))
            .or_else(|| {
                let [_, value] = <[PlanType; 2]>::try_from(collection_arguments(&prefix)).ok()?;
                Some(value)
            }),
        CheckedOperandAccess::BytesLiteral { .. }
        | CheckedOperandAccess::IndexedField { .. }
        | CheckedOperandAccess::Payload => None,
    }
}

/// Select the same owned spread carrier the native collection extension receives.
fn spread_storage(
    frame: &FrameSelection<'_>,
    source: &NativeOperandFacts,
    stored: PlanType,
    destination: &PlanType,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<PlanType, String> {
    if matches!(destination, PlanType::Set(_)) {
        if matches!(stored, PlanType::FrozenCollection(..)) {
            let snapshot = crate::list_iteration::frozen_list_snapshot_declaration(stored, span)?;
            let supplied = snapshot.return_type.clone();
            externals.push(snapshot);
            return Ok(supplied);
        }
        if let PlanType::Generator(leaf, depth) = stored {
            return Ok(PlanType::List(leaf, depth + 1));
        }
    }
    let owned = if let Some(element) = slice_element(&stored) {
        list_type_for_element(&element)?
    } else if let Some((leaf, depth)) = list_shape(&stored) {
        PlanType::List(leaf, depth)
    } else {
        collection_owned(&stored)
    };
    declare_retained_operand(frame, source, &owned, intrinsics, span, externals, effects)?;
    Ok(owned)
}
