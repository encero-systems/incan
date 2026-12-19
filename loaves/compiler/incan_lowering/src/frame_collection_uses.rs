//! Select a checked collection's native operations before executable demand.

use std::collections::BTreeMap;

use incan_lang::lang::surface::dict_methods::DictMethodId;
use incan_lang::lang::types::collections::CollectionTypeId;
use incan_mir_plan_native::{Callee as NativeCallee, EnumDeclaration, ExternalFunction, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{
    AggregateKind, Body, BuiltinFnId, CallableTarget, Callee, Constant, DictEntry, HelperOp, Operand, OwnershipFact,
    Place, PlaceElem, PlaceOperand, Rvalue, Statement, StatementKind,
};
use internal_models_native::namespace_nominal_records::{
    CheckedTextInput, CollectionCallFacts, CollectionCallKind, FrameFieldRead, OwnedCloneKind, is_frozen_length_method,
};

use crate::builtins::{APPEND_LIST, EMPTY_LIST, list_declaration};
use crate::call_arguments::{lends_list_slice, stored_parameter_type_for_frame};
use crate::closures::{local_representation, parameter_representation};
use crate::collections::{
    collection_arguments, collection_declaration, collection_insert_declaration, collection_reference,
    dictionary_method_signature, empty_collection_declaration,
};
use crate::frame_runtime::FrameRuntimeCall;
use crate::function_frames::FrameSelection;
use crate::hashed_collections::CollectionPoll;
use crate::layout_types::native_source_type;
use crate::list_methods::{list_contains_declaration, list_length_declaration};
use crate::lists::{list_element, list_shape};
use crate::models::{PlaceTables, field_step_type};
use crate::nominal_frames::whole_slot;
use crate::operand_borrows::list_slice_declaration;
use crate::owned_lists::{list_iterator_next, list_iterator_start};
use crate::plan_indices::plan_index;
use crate::slice_inputs::{
    slice_copy_declaration, slice_element, slice_element_declaration, slice_length_declaration, viewed_list_shape,
};
use crate::type_parameters::substitute;

/// Retain the checked storage slot and canonical fields that determine the native collection operation.
pub(crate) fn checked_collection_call<'a>(
    body: &Body,
    statement: &'a Statement,
    taking: &[i64],
    polls: &[i64],
    cursors: &mut BTreeMap<usize, &'a PlaceOperand>,
) -> Option<CollectionCallFacts> {
    if let StatementKind::Assign {
        place,
        rvalue: Rvalue::Use(Operand::Place(read)),
    } = &statement.kind
        && matches!(read.fact, OwnershipFact::Borrow | OwnershipFact::MutBorrow)
        && let Some(cursor) = whole_slot(place)
        && polls.contains(&(plan_index(cursor) + 1))
    {
        cursors.insert(cursor, read);
        return None;
    }
    let (local, kind, text_literal) = match &statement.kind {
        StatementKind::Assign { place, rvalue } => checked_collection_assignment(body, place, rvalue, taking, polls),
        StatementKind::Call {
            callee,
            args,
            destination,
            ..
        } => checked_collection_builtin(body, callee, args, destination.as_ref()),
        StatementKind::IterNext {
            destination,
            iterator: Operand::Place(read),
            protocol,
        } if crate::lists::is_builtin_iteration(protocol) => {
            checked_collection_poll(body, destination, read, taking, cursors)
        }
        _ => None,
    }?;
    if kind.uses_iterator() {
        if !taking.contains(&(plan_index(local) + 1)) {
            return None;
        }
        body.locals
            .get(local)?
            .ty
            .collection_arguments(CollectionTypeId::List)?;
    }
    Some(CollectionCallFacts {
        local,
        kind,
        text_literal,
        start: statement.span.start,
    })
}

type CheckedCollectionOperation = (usize, CollectionCallKind, Option<usize>);

/// Identify collection constructors, stores and moves from the checked destination.
fn checked_collection_assignment(
    body: &Body,
    place: &Place,
    rvalue: &Rvalue,
    taking: &[i64],
    polls: &[i64],
) -> Option<CheckedCollectionOperation> {
    let selected = match rvalue {
        Rvalue::Aggregate(AggregateKind::List, elements)
            if elements.iter().all(|element| element.as_one().is_some()) =>
        {
            let kind = if elements.is_empty() {
                CollectionCallKind::Empty
            } else {
                CollectionCallKind::Elements
            };
            let literal = elements
                .iter()
                .position(|element| matches!(element.as_one(), Some(Operand::Constant(Constant::Str(_)))));
            (whole_slot(place)?, kind, literal)
        }
        Rvalue::Use(Operand::Constant(Constant::Bytes(bytes)))
            if let Some(slot) = whole_slot(place)
                && body.locals.get(slot).is_some_and(|local| {
                    local.ty
                        == incan_semantics_core::IncanType::Primitive(incan_semantics_core::IncanPrimitiveType::Bytes)
                }) =>
        {
            let kind = if bytes.is_empty() {
                CollectionCallKind::Empty
            } else {
                CollectionCallKind::Elements
            };
            (slot, kind, None)
        }
        _ if matches!(place.projection.last(), Some(PlaceElem::Index(_))) => {
            let (PlaceElem::Index(key), fields) = place.projection.split_last()? else {
                return None;
            };
            let input = match rvalue {
                Rvalue::Use(input) => Some(input),
                _ => None,
            };
            let fields = checked_collection_fields_in(fields)?;
            let operands = [input, Some(key)]
                .into_iter()
                .enumerate()
                .filter_map(|(slot, input)| crate::frame_native_operands::checked_operand(slot, input?))
                .collect();
            (
                place.local_id()?.index(),
                CollectionCallKind::WriteIndex {
                    fields,
                    value: input.map_or(CheckedTextInput::Other, checked_text_input),
                    index: checked_text_input(key),
                    operands,
                },
                None,
            )
        }
        Rvalue::Use(input)
            if !place.projection.is_empty()
                || copies_whole_collection(body, place, input, polls)
                || copies_nominal_loan(body, place, input)
                || converts_whole_carrier(body, place, input)
                || assigns_whole_callable(body, place, input) =>
        {
            return checked_store_operation(body, place, input);
        }
        Rvalue::Use(Operand::Place(read))
            if !taking.is_empty() && read.fact == OwnershipFact::Move && whole_slot(&read.place).is_some() =>
        {
            let local = whole_slot(place)?;
            (local, CollectionCallKind::IteratorStart, None)
        }
        _ => return None,
    };
    Some(selected)
}

/// Identify already resolved collection builtins and retain only their checked operands.
fn checked_collection_builtin(
    body: &Body,
    callee: &Callee,
    args: &[incan_semantics_core::body_ir::ArgumentElement],
    destination: Option<&Place>,
) -> Option<CheckedCollectionOperation> {
    let selected = match callee {
        Callee::Method(target)
            if target.has_valid_builtin_selection()
                && target.builtin_bytes() == Some(incan_lang::lang::surface::bytes_methods::BytesMethodId::AsSlice) =>
        {
            let [source] = args else { return None };
            let input = crate::frame_native_operands::checked_operand(0, source.as_one()?)?;
            (whole_slot(destination?)?, CollectionCallKind::BytesAsSlice(input), None)
        }
        Callee::Helper(HelperOp::ListContains | HelperOp::ListNotContains) => {
            let [haystack, needle] = args else {
                return None;
            };
            let literal = matches!(
                needle.as_one()?,
                Operand::Constant(Constant::Str(_) | Constant::FrozenStr(_))
            );
            let Operand::Place(read) = haystack.as_one()? else {
                return None;
            };
            (
                read.place.local_id()?.index(),
                CollectionCallKind::Contains(checked_collection_fields(&read.place)?),
                literal.then_some(1),
            )
        }
        Callee::Helper(HelperOp::ListRepeat | HelperOp::RangeListFill) => {
            let [value, count] = args else { return None };
            count.as_one()?;
            (
                whole_slot(destination?)?,
                CollectionCallKind::Repeat(crate::frame_native_operands::checked_operand(0, value.as_one()?)),
                None,
            )
        }
        Callee::Helper(HelperOp::ListConcat) => {
            let [left, right] = args else {
                return None;
            };
            (
                whole_slot(destination?)?,
                CollectionCallKind::Concatenate {
                    inputs: [checked_text_input(left.as_one()?), checked_text_input(right.as_one()?)],
                },
                None,
            )
        }
        _ if matches!(callee, Callee::Function(CallableTarget::Named(target)) if target.builtin == Some(BuiltinFnId::Len))
            || matches!(callee, Callee::Method(target) if target.builtin_operation().is_some_and(is_frozen_length_method)) =>
        {
            let [value] = args else {
                return None;
            };
            let Operand::Place(read) = value.as_one()? else {
                return None;
            };
            let local = read.place.local_id()?.index();
            let mut ty = &body.locals.get(local)?.ty;
            while let incan_semantics_core::IncanType::Ref(inner) | incan_semantics_core::IncanType::RefMut(inner) = ty
            {
                ty = inner;
            }
            if read.place.projection.is_empty()
                && ![
                    CollectionTypeId::List,
                    CollectionTypeId::Dict,
                    CollectionTypeId::Set,
                    CollectionTypeId::FrozenList,
                    CollectionTypeId::FrozenDict,
                    CollectionTypeId::FrozenSet,
                ]
                .into_iter()
                .any(|kind| ty.collection_arguments(kind).is_some())
                && !matches!(
                    ty,
                    incan_semantics_core::IncanType::Primitive(
                        incan_semantics_core::IncanPrimitiveType::Str
                            | incan_semantics_core::IncanPrimitiveType::FrozenStr
                            | incan_semantics_core::IncanPrimitiveType::Bytes
                            | incan_semantics_core::IncanPrimitiveType::FrozenBytes
                    )
                )
            {
                return None;
            }
            let fields = checked_collection_loan_fields(body, &read.place)?;
            (local, CollectionCallKind::Length(fields), None)
        }
        _ => return None,
    };
    Some(selected)
}

/// Identify the checked value, loan or projected source that the cursor will poll.
fn checked_collection_poll(
    body: &Body,
    destination: &Place,
    read: &PlaceOperand,
    taking: &[i64],
    cursors: &BTreeMap<usize, &PlaceOperand>,
) -> Option<CheckedCollectionOperation> {
    let cursor = whole_slot(&read.place)?;
    let generator = matches!(&body.locals.get(cursor)?.ty,
                incan_semantics_core::IncanType::Generic { base, .. } if base == "Generator");
    let selected = if generator
        || is_text_cursor(body, cursor)
        || crate::frame_sequence_builtins::is_frozen_cursor(body, cursor)
    {
        (
            cursor,
            CollectionCallKind::BorrowedCursor {
                fields: Vec::new(),
                item: whole_slot(destination)?,
            },
            None,
        )
    } else if taking.contains(&(plan_index(cursor) + 1)) {
        (cursor, CollectionCallKind::IteratorNext, None)
    } else {
        let read = cursors.get(&cursor)?;
        let item = whole_slot(destination)?;
        let source = &read.place;
        if source.global().is_some() && source.projection.is_empty() {
            // The iterator borrows its snapshot. The checked cursor has the snapshot's collection layout.
            return Some((
                cursor,
                CollectionCallKind::BorrowedCursor {
                    fields: Vec::new(),
                    item,
                },
                None,
            ));
        }
        let kind = if let Some(fields) = checked_collection_loan_fields(body, source) {
            CollectionCallKind::BorrowedCursor { fields, item }
        } else {
            crate::frame_cursor_access::checked_projected_cursor(read, item)?
        };
        (source.local_id()?.index(), kind, None)
    };
    Some(selected)
}

/// Read a local holding a checked list loan through the same collection ABI as its dereference.
fn checked_collection_loan_fields(body: &Body, source: &Place) -> Option<Vec<FrameFieldRead>> {
    use incan_semantics_core::IncanType;
    if matches!(source.projection.as_slice(), [PlaceElem::Deref])
        && let IncanType::Ref(target) | IncanType::RefMut(target) = &body.locals.get(source.local_id()?.index())?.ty
        && target.collection_arguments(CollectionTypeId::List).is_some()
    {
        return Some(Vec::new());
    }
    checked_collection_fields(source)
}

/// Keep the source of a named item that must acquire an environment when stored in a callable local.
fn assigns_whole_callable(body: &Body, place: &Place, input: &Operand) -> bool {
    let (Some(destination), Operand::Place(read)) = (whole_slot(place), input) else {
        return false;
    };
    body.locals.get(destination).is_some_and(|local| {
        matches!(
            local.ty.callable_view_signature(),
            incan_semantics_core::IncanType::Function { .. }
        )
    }) && whole_slot(&read.place)
        .and_then(|slot| body.locals.get(slot))
        .is_some_and(|local| {
            matches!(
                local.ty.callable_view_signature(),
                incan_semantics_core::IncanType::Function { .. }
            )
        })
}

/// Whether the checked slot is the source-language text that a builtin poll materializes as a string vector.
pub(crate) fn is_text_cursor(body: &Body, slot: usize) -> bool {
    body.locals.get(slot).is_some_and(|local| {
        let ty = match &local.ty {
            incan_semantics_core::IncanType::Ref(inner) => inner.as_ref(),
            ty => ty,
        };
        *ty == incan_semantics_core::IncanType::Primitive(incan_semantics_core::IncanPrimitiveType::Str)
    })
}

/// Retain a whole nominal assignment materialized from an explicit reference slot.
fn copies_nominal_loan(body: &Body, place: &Place, input: &Operand) -> bool {
    use incan_semantics_core::IncanType;

    let (Some(destination), Operand::Place(read)) = (whole_slot(place), input) else {
        return false;
    };
    if !matches!(read.place.projection.as_slice(), [] | [PlaceElem::Deref])
        || !matches!(
            read.fact,
            OwnershipFact::Clone | OwnershipFact::Borrow | OwnershipFact::Move
        )
    {
        return false;
    }
    let (Some(target), Some(source)) = (
        body.locals.get(destination),
        read.place.local_id().and_then(|local| body.locals.get(local.index())),
    ) else {
        return false;
    };
    matches!(
        &target.ty,
        IncanType::Named(_) | IncanType::TypeVar(_) | IncanType::Generic { .. }
    ) && matches!(&source.ty, IncanType::Ref(inner) | IncanType::RefMut(inner) if inner.as_ref() == &target.ty)
}

/// Retain a changed whole Option or Result so its variant payloads can be prepared for the selected destination.
fn converts_whole_carrier(body: &Body, place: &Place, input: &Operand) -> bool {
    let (Some(destination), Operand::Place(read)) = (whole_slot(place), input) else {
        return false;
    };
    let (Some(target), Some(source)) = (
        body.locals.get(destination),
        whole_slot(&read.place).and_then(|slot| body.locals.get(slot)),
    ) else {
        return false;
    };
    source.ty != target.ty
        && [CollectionTypeId::Option, CollectionTypeId::Result]
            .into_iter()
            .any(|kind| {
                source.ty.collection_arguments(kind).is_some() && target.ty.collection_arguments(kind).is_some()
            })
}

/// Retain a whole collection assignment only when the checked source may require its own storage.
fn copies_whole_collection(body: &Body, place: &Place, input: &Operand, polls: &[i64]) -> bool {
    let (Some(local), Operand::Place(read)) = (place.local_id(), input) else {
        return false;
    };
    let Some(source) = read.place.local_id() else {
        return false;
    };
    if polls.contains(&(plan_index(local.index()) + 1)) {
        return false;
    }
    let owns_collection = body.locals.get(local.index()).is_some_and(|local| {
        [CollectionTypeId::List, CollectionTypeId::Dict, CollectionTypeId::Set]
            .into_iter()
            .any(|collection| local.ty.collection_arguments(collection).is_some())
    });
    if !owns_collection {
        return false;
    }
    if !read.place.projection.is_empty() {
        // A field loan assigned to an owned collection materializes a snapshot. Explicit field clones and
        // indexed paths already have their own checked producers.
        return read.fact == OwnershipFact::Borrow && checked_collection_fields(&read.place).is_some();
    }
    match read.fact {
        OwnershipFact::Clone | OwnershipFact::Borrow => true,
        OwnershipFact::Move => body.params.iter().any(|parameter| parameter.local == source),
        _ => false,
    }
}

/// Retain the checked provenance of a whole local or a literal that an owned text destination can copy.
pub(crate) fn checked_text_input(input: &Operand) -> CheckedTextInput {
    match input {
        Operand::Constant(Constant::Str(_)) => CheckedTextInput::Literal,
        Operand::Constant(Constant::FrozenStr(_)) => CheckedTextInput::Frozen,
        Operand::Place(read) => {
            whole_slot(&read.place).map_or(CheckedTextInput::Other, |slot| CheckedTextInput::Local {
                slot,
                clone: matches!(read.fact, OwnershipFact::Clone | OwnershipFact::Borrow),
            })
        }
        _ => CheckedTextInput::Other,
    }
}

/// Retain the constructor and each plain literal insertion before its checked owner is opened.
pub(crate) fn checked_hash_literal(statement: &Statement) -> Option<CollectionCallFacts> {
    let StatementKind::Assign { place, rvalue } = &statement.kind else {
        return None;
    };
    let mut entries: Vec<_> = match rvalue {
        Rvalue::Dict(entries) => entries
            .iter()
            .filter_map(|entry| match entry {
                DictEntry::Pair(key, value) => Some((checked_text_input(key), Some(checked_text_input(value)))),
                DictEntry::Spread(_) => None,
            })
            .collect(),
        Rvalue::Aggregate(AggregateKind::Set, elements) => elements
            .iter()
            .filter_map(|element| element.as_one())
            .map(|value| (checked_text_input(value), None))
            .collect(),
        _ => return None,
    };
    entries.dedup();
    let local = place.local_id()?.index();
    let fields = checked_collection_fields(place)?;
    Some(CollectionCallFacts {
        local,
        kind: CollectionCallKind::HashLiteral { fields, entries },
        text_literal: None,
        start: statement.span.start,
    })
}

/// Keep the checked operand and destination of an assignment or a match arm's result.
pub(crate) fn checked_value_store(
    body: &Body,
    place: &Place,
    input: &Operand,
    start: usize,
) -> Option<CollectionCallFacts> {
    let (local, kind, text_literal) = checked_store_operation(body, place, input)?;
    Some(CollectionCallFacts {
        local,
        kind,
        start,
        text_literal,
    })
}

/// Select the storage operation once for ordinary assignments and match results.
fn checked_store_operation(body: &Body, place: &Place, input: &Operand) -> Option<CheckedCollectionOperation> {
    let value = checked_text_input(input);
    let operand = crate::frame_native_operands::checked_callable_operand(body, 0, input);
    if value == CheckedTextInput::Other && operand.is_none() {
        return None;
    }
    Some((
        place.local_id()?.index(),
        CollectionCallKind::StoreField {
            fields: checked_collection_fields(place)?,
            value,
            operand,
        },
        None,
    ))
}

/// Retain a selected copy through a nominal field before evaluating the argument that contains it.
pub(crate) fn checked_field_clone(input: &Operand, start: usize) -> Option<CollectionCallFacts> {
    let Operand::Place(read) = input else { return None };
    if read.fact != OwnershipFact::Clone || read.place.projection.is_empty() {
        return None;
    }
    Some(CollectionCallFacts {
        local: read.place.local_id()?.index(),
        kind: CollectionCallKind::ClonePlace(checked_collection_fields(&read.place)?),
        start,
        text_literal: None,
    })
}

/// Lend each field's checker identity in projection order, leaving other projection kinds to their owner.
pub(crate) fn checked_collection_fields(place: &Place) -> Option<Vec<FrameFieldRead>> {
    checked_collection_fields_in(&place.projection)
}

/// Retain the checked nominal prefix of a collection receiver or indexed destination.
pub(crate) fn checked_collection_fields_in(projection: &[PlaceElem]) -> Option<Vec<FrameFieldRead>> {
    projection.iter().map(checked_collection_field).collect()
}

/// Retain the identity of one explicitly checked canonical field.
pub(crate) fn checked_collection_field(projection: &PlaceElem) -> Option<FrameFieldRead> {
    match projection {
        PlaceElem::Field {
            name,
            canonical: Some(identity),
            structural: false,
        } => Some(FrameFieldRead {
            name: name.clone(),
            identity: identity.clone(),
        }),
        _ => None,
    }
}

/// Retain the declarations emitted by the selected constructor or read, with concrete element storage.
pub(crate) fn declare_collection_call(
    frame: &FrameSelection<'_>,
    call: &CollectionCallFacts,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<NativeCallee>,
    callable_storage: &mut crate::callable_item_declarations::StoredItemUses,
) -> Result<(), String> {
    match &call.kind {
        CollectionCallKind::ListGenerator { fields, may_move } => {
            let storage = selected_field_type(frame, call.local, fields, intrinsics)?;
            return crate::list_methods::declare_list_generator(storage, *may_move, span, externals);
        }
        CollectionCallKind::TupleOperand(input) => {
            return crate::frame_source_operands::declare_tuple_operand(
                frame, call.local, input, intrinsics, span, externals, effects,
            );
        }
        CollectionCallKind::ProjectedReturn(input) => {
            return crate::frame_source_operands::declare_projected_return(
                frame, input, intrinsics, span, externals, effects,
            );
        }
        CollectionCallKind::BytesAsSlice(input) => {
            return crate::frame_native_operands::declare_retained_operand(
                frame,
                input,
                &PlanType::SliceRef(vec![PlanType::U8]),
                intrinsics,
                span,
                externals,
                effects,
            );
        }
        CollectionCallKind::Compare { right, comparison } => {
            return crate::frame_comparisons::declare_comparison(
                frame,
                [(call.local, &[]), (*right, &[])],
                comparison.operator(),
                intrinsics,
                span,
                externals,
            );
        }
        CollectionCallKind::ProjectedCompare {
            right,
            comparison,
            fields,
        } => {
            return crate::frame_comparisons::declare_comparison(
                frame,
                [(call.local, &fields[0]), (*right, &fields[1])],
                comparison.operator(),
                intrinsics,
                span,
                externals,
            );
        }
        CollectionCallKind::IndexedOperand(operand) => {
            return crate::frame_indexed_fields::declare_materialized_operand(
                frame, call.local, operand, intrinsics, span, externals, effects,
            )
            .map(|_| ());
        }
        CollectionCallKind::IndexedMatch(operand) => {
            return crate::frame_indexed_fields::declare_indexed_match(
                frame, call.local, operand, intrinsics, span, externals, effects,
            );
        }
        CollectionCallKind::IndexedAssignment(operands) => {
            return crate::frame_indexed_fields::declare_indexed_assignment(
                frame, call.local, operands, intrinsics, span, externals, effects,
            );
        }
        CollectionCallKind::ProjectedCursor { source, item, writable } => {
            return declare_projected_cursor(
                frame, call.local, source, *item, *writable, intrinsics, span, externals, effects,
            );
        }
        CollectionCallKind::IndexedCompare { comparison, operands } => {
            let [left, right] = operands;
            return crate::frame_comparisons::declare_indexed_comparison(
                frame,
                ([left, right], false),
                comparison.operator(),
                intrinsics,
                span,
                externals,
                effects,
            );
        }
        CollectionCallKind::IndexedFieldValue { source, returned } => {
            return crate::frame_indexed_fields::declare_indexed_value(
                frame, call.local, source, *returned, intrinsics, span, externals, effects,
            );
        }
        CollectionCallKind::Enumerate { source } => {
            return crate::frame_sequence_builtins::declare_enumeration(
                frame, source, intrinsics, span, externals, effects,
            );
        }
        CollectionCallKind::SequenceBuiltin { fields, builtin } => {
            return crate::frame_sequence_builtins::declare_sequence_builtin(
                frame,
                call.local,
                fields,
                builtin.builtin(),
                intrinsics,
                span,
                externals,
            );
        }
        _ => {}
    }
    declare_collection_value(frame, call, intrinsics, span, externals, effects, callable_storage)
}

/// Close an indexed cursor's storage and select writable elements or its borrowed poll.
fn declare_projected_cursor(
    frame: &FrameSelection<'_>,
    local: usize,
    source: &internal_models_native::namespace_nominal_records::NativeOperandFacts,
    item: usize,
    writable: bool,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<NativeCallee>,
) -> Result<(), String> {
    if let Some(storage) = crate::frame_cursor_access::declare_projected_cursor(
        frame, local, source, writable, intrinsics, span, externals, effects,
    )? {
        if writable && let Some((leaf, depth)) = list_shape(&storage) {
            externals.push(CollectionPoll::Length.declare(&storage, span)?);
            externals.push(crate::element_borrows::mutable_list_element_declaration(
                leaf, depth, span,
            )?);
        } else {
            return declare_borrowed_cursor(frame, storage, item, intrinsics, span, externals, effects);
        }
    }
    Ok(())
}

/// Declare construction and typed carrier operations before resolving positional storage.
fn declare_collection_value(
    frame: &FrameSelection<'_>,
    call: &CollectionCallFacts,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<NativeCallee>,
    callable_storage: &mut crate::callable_item_declarations::StoredItemUses,
) -> Result<(), String> {
    if let CollectionCallKind::SpreadLiteral { fields, entries } = &call.kind {
        let output = selected_field_type(frame, call.local, fields, intrinsics)?;
        return crate::frame_literal_spreads::declare_literal(
            frame,
            output,
            entries,
            intrinsics,
            span,
            externals,
            effects,
            callable_storage,
        );
    }
    if let CollectionCallKind::CarrierRead(read) = &call.kind {
        return crate::frame_carrier_methods::declare_carrier_read(
            frame, call.local, read, intrinsics, span, externals, effects,
        );
    }
    if let CollectionCallKind::CarrierWrite {
        fields,
        variant,
        payload,
    } = &call.kind
    {
        return crate::frame_carrier_writes::declare_carrier_write(
            frame, call.local, fields, *variant, payload, intrinsics, span, externals, effects,
        );
    }
    if let CollectionCallKind::Method(method) = &call.kind {
        return crate::frame_collection_methods::declare_collection_method(
            frame, call.local, method, intrinsics, span, externals, effects,
        );
    }
    if let CollectionCallKind::Read { fields, operation } = &call.kind {
        return crate::frame_sequence_reads::declare_sequence_read(
            frame, call.local, fields, *operation, intrinsics, span, externals, effects,
        );
    }
    if let CollectionCallKind::Repeat(payload) = &call.kind {
        let output = selected_local_type(frame, call.local, intrinsics)?;
        let Some((leaf, depth)) = list_shape(&output) else {
            return Ok(());
        };
        let declaration = crate::sequence_builtins::list_repeat_declaration(leaf, depth, span);
        if let Some(payload) = payload {
            crate::frame_native_operands::declare_retained_operand(
                frame,
                payload,
                &declaration.parameters[0],
                intrinsics,
                span,
                externals,
                effects,
            )?;
        }
        externals.push(declaration);
        return Ok(());
    }
    if let CollectionCallKind::Concatenate { inputs } = call.kind {
        let output = selected_local_type(frame, call.local, intrinsics)?;
        let Some((leaf, depth)) = list_shape(&output) else {
            return Ok(());
        };
        for input in inputs {
            if let CheckedTextInput::Local { slot, .. } = input
                && let Some(element) = slice_element(&selected_field_type(frame, slot, &[], intrinsics)?)
            {
                externals.push(slice_copy_declaration(&element, span)?);
            }
        }
        externals.push(crate::sequence_builtins::list_concat_declaration(leaf, depth, span));
        return Ok(());
    }
    declare_collection_storage(frame, call, intrinsics, span, externals, effects, callable_storage)
}

/// Close storage after checking the operation families that determine their own native type.
fn declare_collection_storage(
    frame: &FrameSelection<'_>,
    call: &CollectionCallFacts,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<NativeCallee>,
    callable_storage: &mut crate::callable_item_declarations::StoredItemUses,
) -> Result<(), String> {
    let native = selected_local_type(frame, call.local, intrinsics)?;
    if let CollectionCallKind::SliceCursor { item } = call.kind {
        return declare_slice_cursor(frame, call.local, item, native, intrinsics, span, externals, effects);
    }
    if let CollectionCallKind::BorrowedCursor { ref fields, item } = call.kind {
        let stored = selected_storage_type(frame, call.local, native)?;
        let storage = close_field_path(frame, stored, fields, intrinsics)?;
        return declare_borrowed_cursor(frame, storage, item, intrinsics, span, externals, effects);
    }
    if let CollectionCallKind::Length(fields)
    | CollectionCallKind::Contains(fields)
    | CollectionCallKind::DictionaryDefault(fields)
    | CollectionCallKind::ClonePlace(fields)
    | CollectionCallKind::HashLiteral { fields, .. }
    | CollectionCallKind::StoreField { fields, .. }
    | CollectionCallKind::WriteIndex { fields, .. } = &call.kind
    {
        let native = if fields.is_empty()
            && matches!(
                call.kind,
                CollectionCallKind::Length(_) | CollectionCallKind::Contains(_) | CollectionCallKind::StoreField { .. }
            ) {
            selected_storage_type(frame, call.local, native)?
        } else {
            native
        };
        let selected = close_field_path(frame, native, fields, intrinsics)?;
        if let CollectionCallKind::StoreField {
            operand: Some(input), ..
        } = &call.kind
        {
            callable_storage.retain(input, &selected, span);
        }
        return declare_collection_access(frame, call, selected, intrinsics, span, externals, effects);
    }
    let PlanType::List(leaf, depth) = &native else {
        return Ok(());
    };
    match call.kind {
        CollectionCallKind::IteratorStart => {
            externals.push(list_iterator_start(leaf, *depth, span));
            return Ok(());
        }
        CollectionCallKind::IteratorNext => {
            externals.push(list_iterator_next(leaf, *depth, intrinsics, span)?);
            return Ok(());
        }
        _ => {}
    }
    let element = list_element(leaf, *depth);
    let literal = call.text_literal.filter(|_| element == PlanType::String);
    externals.push(list_declaration(
        EMPTY_LIST,
        element.clone(),
        Vec::new(),
        native.clone(),
        span,
    ));
    if matches!(call.kind, CollectionCallKind::Elements) {
        if literal == Some(0) {
            externals.push(FrameRuntimeCall::ConcatText.declare(span));
        }
        externals.push(list_declaration(
            APPEND_LIST,
            element.clone(),
            vec![PlanType::ListMutRef(leaf.clone(), *depth), element],
            PlanType::Unit,
            span,
        ));
        if literal.is_some_and(|position| position > 0) {
            externals.push(FrameRuntimeCall::ConcatText.declare(span));
        }
    }
    Ok(())
}

/// Close the retained local storage and canonical field path of an operand in its selected frame.
pub(crate) fn selected_field_type(
    frame: &FrameSelection<'_>,
    slot: usize,
    fields: &[FrameFieldRead],
    intrinsics: &[EnumDeclaration],
) -> Result<PlanType, String> {
    let native = selected_local_type(frame, slot, intrinsics)?;
    let stored = selected_storage_type(frame, slot, native)?;
    close_field_path(frame, stored, fields, intrinsics)
}

/// Read the same checked field layout as the body's native field projection.
pub(crate) fn close_field_path(
    frame: &FrameSelection<'_>,
    root: PlanType,
    fields: &[FrameFieldRead],
    intrinsics: &[EnumDeclaration],
) -> Result<PlanType, String> {
    let tables = PlaceTables {
        constructors: &frame.program.constructors,
        declarations: &frame.module.nominal_declarations,
        enums: &frame.module.enum_declarations,
        unions: frame.unions,
        intrinsics,
    };
    fields.iter().try_fold(root, |owner, field| {
        let projection = PlaceElem::field(field.name.clone(), Some(field.identity.clone()));
        field_step_type(tables, &owner, &projection)
    })
}

/// Close the local's declaration carrier without consulting any emitted operand.
fn selected_local_type(
    frame: &FrameSelection<'_>,
    slot: usize,
    intrinsics: &[EnumDeclaration],
) -> Result<PlanType, String> {
    let local = frame
        .body
        .locals
        .get(slot)
        .ok_or("collection declaration lost its checked local")?;
    let source = substitute(&local.ty, &frame.body.type_parameters, frame.type_arguments)?;
    native_source_type(
        &frame.program.constructors,
        &frame.module.nominal_declarations,
        &frame.module.enum_declarations,
        frame.unions,
        &source,
        intrinsics,
        frame.file,
    )
}

/// Close the parameter's storage contract separately from the value type shared by its uses.
fn selected_storage_type(frame: &FrameSelection<'_>, slot: usize, native: PlanType) -> Result<PlanType, String> {
    let Some(parameter) = frame
        .body
        .params
        .iter()
        .find(|parameter| parameter.local.index() == slot)
    else {
        return Ok(local_representation(frame.body, slot, native));
    };
    let native = parameter_representation(frame.body, slot, native)?;
    let generator = frame
        .program
        .recorded
        .is_generator_for_role(frame.body, frame.role.checked_role())?;
    stored_parameter_type_for_frame(frame.body, parameter, native, generator)
}

/// A checked cursor over a lent parameter uses the same slice ABI as the parameter's declaration.
fn declare_slice_cursor(
    frame: &FrameSelection<'_>,
    local: usize,
    item: usize,
    source: PlanType,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<NativeCallee>,
) -> Result<(), String> {
    let parameter = frame
        .body
        .params
        .iter()
        .find(|parameter| parameter.local.index() == local)
        .ok_or("slice cursor lost its checked source parameter")?;
    let generator = frame
        .program
        .recorded
        .is_generator_for_role(frame.body, frame.role.checked_role())?;
    if !lends_list_slice(frame.body, parameter, generator) {
        return Ok(());
    }
    let stored = stored_parameter_type_for_frame(frame.body, parameter, source, generator)?;
    let Some(element) = slice_element(&stored) else {
        return Ok(());
    };
    let item_type = selected_local_type(frame, item, intrinsics)?;
    declare_slice_poll(frame, element, &item_type, span, externals, effects)
}

/// Declare the loan or owned item that the cursor actually reads from its selected storage.
fn declare_borrowed_cursor(
    frame: &FrameSelection<'_>,
    storage: PlanType,
    item: usize,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<NativeCallee>,
) -> Result<(), String> {
    if let Some((leaf, depth)) = crate::generators::generator_shape(&storage) {
        externals.extend(crate::generators::generator_poll_declarations(&leaf, depth, span));
        return Ok(());
    }
    if matches!(storage, PlanType::String | PlanType::StringRef) {
        let characters = PlanType::List(incan_mir_plan_native::ListLeaf::Str, 1);
        externals.push(CollectionPoll::Length.declare(&characters, span)?);
        externals.push(CollectionPoll::Item(PlanType::String).declare(&characters, span)?);
        return Ok(());
    }
    if let PlanType::FrozenCollection(name, elements) | PlanType::FrozenCollectionRef(name, elements) = &storage {
        let length = crate::list_methods::frozen_length_declaration(&storage, span)?
            .ok_or("checked frozen cursor has no length declaration")?;
        let element = elements.first().ok_or("checked frozen cursor has no element type")?;
        let read = crate::list_iteration::frozen_cursor_item_declaration(name, elements, element, span)?;
        let item_type = selected_local_type(frame, item, intrinsics)?;
        let materialize = item_type != read.return_type;
        externals.extend([length, read]);
        if materialize {
            declare_borrowed_element_copy(frame, element, span, externals, effects)?;
            let observed = crate::frozen_plan::frozen_read_type(element);
            crate::frozen_plan::declare_frozen_read(element, &observed, span, externals, effects);
        }
        return Ok(());
    }
    if let Some(element) = slice_element(&storage) {
        let item_type = selected_local_type(frame, item, intrinsics)?;
        return declare_slice_poll(frame, element, &item_type, span, externals, effects);
    }
    let item_type = selected_local_type(frame, item, intrinsics)?;
    let shape = list_shape(&storage);
    let element = match &shape {
        Some((leaf, depth)) => list_element(leaf, *depth),
        None => {
            let Some(element) = collection_arguments(&storage).into_iter().next() else {
                return Ok(());
            };
            element
        }
    };
    externals.push(CollectionPoll::Length.declare(&storage, span)?);
    if let Some((leaf, depth)) = shape
        && crate::list_iteration::is_shared_item(&item_type, &element)
    {
        externals.push(list_slice_declaration(
            PlanType::ListRef(leaf, depth),
            std::slice::from_ref(&element),
            false,
            span,
        )?);
        externals.push(slice_element_declaration(&element, span)?);
    } else {
        externals.push(CollectionPoll::Item(element.clone()).declare(&storage, span)?);
        if element != item_type && crate::frozen_plan::frozen_read_type(&element) == item_type {
            crate::frozen_plan::declare_frozen_read(&element, &item_type, span, externals, effects);
        }
    }
    Ok(())
}

/// Declare the bounds check and the copy a slice poll takes only when its item owns the element.
fn declare_slice_poll(
    frame: &FrameSelection<'_>,
    element: PlanType,
    item: &PlanType,
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<NativeCallee>,
) -> Result<(), String> {
    externals.push(slice_length_declaration(&element, span));
    externals.push(slice_element_declaration(&element, span)?);
    if &element != item {
        return Ok(());
    }
    declare_borrowed_element_copy(frame, &element, span, externals, effects)
}

/// Declare the typed copy shared by native slices and immutable collection items.
fn declare_borrowed_element_copy(
    frame: &FrameSelection<'_>,
    element: &PlanType,
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<NativeCallee>,
) -> Result<(), String> {
    if matches!(element, PlanType::Tuple(_)) {
        return crate::frame_carrier_methods::declare_payload_copy(element, span, externals);
    }
    if crate::lists::is_owned_list(element) || crate::collections::is_owned_collection(element) {
        externals.extend(declare_collection_copy(element, span)?);
        return Ok(());
    }
    if let Some(kind) =
        crate::frame_clone_uses::declare_copy_carrier(frame, element.clone(), OwnedCloneKind::Value, span, externals)
    {
        effects.push(NativeCallee {
            kind,
            span: span.clone(),
        });
    }
    Ok(())
}

/// Declare the selected read or replacement against the receiver's checked physical storage.
fn declare_collection_access(
    frame: &FrameSelection<'_>,
    call: &CollectionCallFacts,
    selected: PlanType,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<NativeCallee>,
) -> Result<(), String> {
    let elements = collection_arguments(&selected);
    match &call.kind {
        CollectionCallKind::Contains(_) => {
            let Some((leaf, depth)) = viewed_list_shape(&selected) else {
                return Ok(());
            };
            let element = list_element(&leaf, depth);
            if call.text_literal.is_some() && element == PlanType::String {
                externals.push(FrameRuntimeCall::ConcatText.declare(span));
            }
            if slice_element(&selected).is_none() {
                externals.push(list_slice_declaration(
                    PlanType::ListRef(leaf, depth),
                    std::slice::from_ref(&element),
                    false,
                    span,
                )?);
            }
            externals.push(list_contains_declaration(element, span)?);
        }
        CollectionCallKind::Length(_) => {
            declare_collection_length(&selected, !elements.is_empty(), span, externals)?;
        }
        CollectionCallKind::DictionaryDefault(_) if elements.len() == 2 => {
            let (operation, mut parameters, result) = dictionary_method_signature(&selected, DictMethodId::Get, 3)?;
            parameters.insert(0, collection_reference(&selected, false));
            if call.text_literal.is_some() {
                externals.push(FrameRuntimeCall::ConcatText.declare(span));
            }
            externals.push(collection_declaration(&selected, &operation, parameters, result, span)?);
        }
        CollectionCallKind::WriteIndex {
            value, index, operands, ..
        } if elements.len() == 2 => {
            if operands.is_empty() {
                for (input, expected) in [(value, &elements[1]), (index, &elements[0])] {
                    externals.extend(declare_text_input(frame, *input, expected, intrinsics, span)?);
                }
            } else {
                let [key, value] =
                    <[PlanType; 2]>::try_from(elements).map_err(|_| "checked dictionary write lost its carriers")?;
                crate::frame_native_operands::declare_native_operands(
                    frame,
                    operands,
                    &[value, key],
                    intrinsics,
                    span,
                    externals,
                    effects,
                )?;
            }
            externals.push(collection_insert_declaration(&selected, span)?);
        }
        CollectionCallKind::WriteIndex { value, operands, .. } => {
            if let Some((leaf, depth)) = list_shape(&selected) {
                let element = list_element(&leaf, depth);
                if operands.is_empty() {
                    externals.extend(declare_text_input(frame, *value, &element, intrinsics, span)?);
                } else {
                    crate::frame_native_operands::declare_native_operands(
                        frame,
                        operands,
                        &[element.clone(), PlanType::Int],
                        intrinsics,
                        span,
                        externals,
                        effects,
                    )?;
                }
                externals.push(crate::list_methods::set_list_declaration(leaf, depth, span));
            }
        }
        CollectionCallKind::ClonePlace(_) => {
            externals.extend(declare_collection_copy(&selected, span)?);
        }
        CollectionCallKind::StoreField {
            operand: Some(input), ..
        } => {
            crate::frame_native_operands::declare_retained_operand(
                frame, input, &selected, intrinsics, span, externals, effects,
            )?;
        }
        CollectionCallKind::StoreField { value, .. } => {
            externals.extend(declare_text_input(frame, *value, &selected, intrinsics, span)?);
            if let CheckedTextInput::Local { slot, clone } = *value
                && matches!(selected, PlanType::List(..) | PlanType::Dict(..) | PlanType::Set(_))
            {
                let source = selected_local_type(frame, slot, intrinsics)?;
                let source = selected_storage_type(frame, slot, source)?;
                if clone || source != selected {
                    externals.extend(declare_collection_copy(&source, span)?);
                }
            }
        }
        CollectionCallKind::HashLiteral { entries, .. } if !elements.is_empty() => {
            externals.push(empty_collection_declaration(&selected, span)?);
            for (first, second) in entries {
                if elements.len() != 1 + usize::from(second.is_some()) {
                    return Err("checked collection literal does not match its stored arity".into());
                }
                for (input, expected) in std::iter::once(*first).chain(*second).zip(&elements) {
                    externals.extend(declare_text_input(frame, input, expected, intrinsics, span)?);
                }
                externals.push(collection_insert_declaration(&selected, span)?);
            }
        }
        _ => {}
    }
    Ok(())
}

/// Select the length ABI from the concrete storage admitted for the checked receiver.
fn declare_collection_length(
    selected: &PlanType,
    has_arguments: bool,
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
) -> Result<(), String> {
    if let Some(declaration) = crate::list_methods::frozen_length_declaration(selected, span)? {
        externals.push(declaration);
    } else if let Some(element) = slice_element(selected) {
        externals.push(slice_length_declaration(&element, span));
    } else if let Some((leaf, depth)) = list_shape(selected) {
        externals.push(list_length_declaration(leaf, depth, span));
    } else if has_arguments {
        externals.push(crate::hashed_collections::collection_length_declaration(
            selected, span,
        )?);
    } else if matches!(selected, PlanType::String | PlanType::StringRef | PlanType::FrozenStr) {
        if *selected == PlanType::FrozenStr {
            if let Some(formatter) = crate::frame_runtime::ScalarFormatter::for_type(selected) {
                externals.push(formatter.declare(span));
            }
        }
        let length = crate::strings::CheckedTextHelper::for_operation(HelperOp::StrLen)
            .ok_or("checked text length is absent from the borrowed text registry")?;
        externals.push(length.declare(span));
    }
    Ok(())
}

/// Declare the same owned copy that lowering takes from a slice, vector, dictionary, or set.
pub(crate) fn declare_collection_copy(ty: &PlanType, span: &SourceSpan) -> Result<Option<ExternalFunction>, String> {
    if *ty == PlanType::FrozenBytes {
        return Ok(Some(crate::frame_text_reads::copy_frozen_bytes_declaration(span)));
    }
    if let Some(element) = slice_element(ty) {
        return slice_copy_declaration(&element, span).map(Some);
    }
    if let Some((leaf, depth)) = list_shape(ty) {
        return Ok(Some(crate::list_values::clone_list_declaration(leaf, depth, span)));
    }
    if !collection_arguments(ty).is_empty() {
        let owned = crate::collections::collection_owned(ty);
        let reference = collection_reference(ty, false);
        return collection_declaration(ty, "clone", vec![reference], owned, span).map(Some);
    }
    Ok(None)
}

/// Declare the same owned text coercion as the boundary operand evaluated at the write.
pub(crate) fn declare_text_input(
    frame: &FrameSelection<'_>,
    input: CheckedTextInput,
    destination: &PlanType,
    intrinsics: &[EnumDeclaration],
    span: &SourceSpan,
) -> Result<Option<ExternalFunction>, String> {
    use crate::frame_runtime::ScalarFormatter;

    if *destination != PlanType::String {
        return Ok(None);
    }
    let formatter = || ScalarFormatter::for_type(&PlanType::FrozenStr).map(|formatter| formatter.declare(span));
    Ok(match input {
        CheckedTextInput::Other => None,
        CheckedTextInput::Literal => Some(FrameRuntimeCall::ConcatText.declare(span)),
        CheckedTextInput::Frozen => formatter(),
        CheckedTextInput::Local { slot, clone } => {
            let ty = selected_local_type(frame, slot, intrinsics)?;
            let ty = selected_storage_type(frame, slot, ty)?;
            match ty {
                PlanType::StringRef => Some(FrameRuntimeCall::CloneText.declare(span)),
                PlanType::String if clone => Some(FrameRuntimeCall::CloneText.declare(span)),
                PlanType::FrozenStr => formatter(),
                _ => None,
            }
        }
    })
}
