//! Iterate lists, text, and frozen collections.

use incan_lang::lang::types::collections::{self, CollectionTypeId};
use incan_mir_plan_native::frozen_keys::key_is_indexed;
use incan_mir_plan_native::{
    BinaryOp, Constant, ExternalFunction, ListLeaf, Operand, OperandKind, Place, PlanType, Projection, RvalueKind,
    SourceSpan, TerminatorKind, UnaryOp, assign as plan_assign, place as plan_place, tuple_element_type,
};
use incan_semantics_core::body_ir::{
    ArgumentElement, Constant as SourceConstant, IterProtocol, Operand as SourceOperand, OwnershipFact,
    Place as SourcePlace, PlaceElem, Rvalue,
};

use crate::builtins::list_call;
use crate::calls::{emit_instantiated_external, instantiated_external_call};
use crate::checked_values::scalar_place;
use crate::collections::{collection_arguments, is_owned_collection};
use crate::element_borrows::{mutable_element_place, shared_iteration_place, shared_list_element};
use crate::element_places::is_element_place;
use crate::frame::{
    Builder, drop_owned, exhaust_loop, forget_owned, literal, place_type, read_place, temporary, value_type,
};
use crate::frozen_key_probes::{
    borrow_dictionary_value, borrow_frozen_receiver, borrow_key_probe, contains_dictionary_key, needs_key_predicate,
};
use crate::frozen_plan::{frozen_collection_literal, frozen_read_type};
use crate::generators::{generator_collect, generator_next, generator_shape};
use crate::hashed_collections::{CollectionPoll, iterable_call};
use crate::layout_types::{collection_leaf, shared_receiver_type};
use crate::list_methods::frozen_length;
use crate::list_methods::{argument_value, call_destination, materialized_receiver, shared_receiver_place};
use crate::list_values::{collection_read_storage, list_base_place, list_borrow, owned_slice_element, value_operand};
use crate::lists::{
    exclusive_reference, is_builtin_iteration, is_list, is_mutable_list_reference, list_element, list_shape,
    require_list_shape,
};
use crate::models::field_step_type;
use crate::operand_borrows::{borrow_str_operand, borrow_text_operand};
use crate::owned_lists::{is_owned_list_iterator, owned_list_next};
use crate::plan_indices::table_position;
use crate::sequence_builtins::argument_type;
use crate::slice_inputs::{slice_element, slice_element_place, slice_length, slice_view};
use crate::statements::{drop_loop_owners, is_nominal_type};
use crate::static_storage::{computed_static_root, snapshot_owns};
use crate::tuple_iterators::{zip_next, zip_shape};
use crate::tuples::{is_tuple_type, owned_carrier, tuple_has_owners};

/// Require the checked bare list root before preparing an iterator or receiver borrow.
pub fn operand_list_place(builder: &mut Builder, value: &SourceOperand, span: &SourceSpan) -> Result<Place, String> {
    match value {
        SourceOperand::Place(read) => list_root_place(builder, &read.place, span),
        SourceOperand::Constant(_) => Err("unsupported Body IR constant list place".into()),
    }
}

/// Refuse later changes to an iteration item that is only a snapshot of storage the source program changes.
pub fn borrow_iteration_item(builder: &mut Builder, local: i64) {
    if !builder.borrowed_items.contains(&local) {
        builder.borrowed_items.push(local);
    }
}

/// Report whether a polled pair carries a list, directly or in a nested tuple.
fn pair_holds_list(ty: &PlanType) -> bool {
    match ty {
        PlanType::Tuple(elements) => elements
            .iter()
            .any(|element| pair_holds_list(&tuple_element_type(element))),
        _ => is_list(ty),
    }
}

/// A list bound out of a snapshot iteration item is part of that snapshot, so it stays unchangeable too.
pub fn inherit_borrowed_item(builder: &mut Builder, target: &Place, value: &Rvalue) {
    if target.projection != Projection::Whole || !is_list(&place_type(&builder.locals, target)) {
        return;
    }
    let Rvalue::Use(SourceOperand::Place(read)) = value else {
        return;
    };
    if read.place.projection.is_empty() {
        return;
    }
    if let Some(local) = read.place.local_id() {
        let root = builder.plan_local(local);
        if builder.borrowed_items.contains(&root) {
            borrow_iteration_item(builder, target.local);
        }
    }
}

/// Materialize a text iterable's characters once, before its loop, as the one-character strings legacy's loop draws.
///
/// The checked iterator slot then holds that list and is polled through the ordinary list cursor.
pub fn initialize_text_iterator(
    builder: &mut Builder,
    target: Place,
    value: &Rvalue,
    span: &SourceSpan,
) -> Result<(), String> {
    let Rvalue::Use(operand) = value else {
        return Err("unsupported Body IR text iterator initialization".into());
    };
    let reference = borrow_text_operand(builder, operand, span)?;
    let items = PlanType::List(ListLeaf::Str, 1);
    builder.locals[table_position(target.local)].ty = items.clone();
    let local = target.local;
    crate::frame_runtime::FrameRuntimeCall::TextItems.emit(builder, vec![reference], target, span);
    builder.owned.push(local);
    let cursor = temporary(builder, PlanType::Int, span);
    builder.emit(plan_assign(
        cursor.clone(),
        RvalueKind::Use(literal(Constant::Int(0), span)),
        span,
    ));
    builder.iterators.push((local, cursor.local));
    Ok(())
}

/// Read a shared collection receiver, taking an owned sequence only where the builtin requires one.
pub fn shared_sequence_receiver(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    span: &SourceSpan,
) -> Result<Place, String> {
    match argument_type(builder, arguments, 0, span)? {
        PlanType::FrozenCollection(..) | PlanType::FrozenCollectionRef(..) => match arguments[0].as_one() {
            Some(SourceOperand::Place(_)) => {
                let receiver = shared_receiver_place(builder, arguments, 0, span)?;
                let storage = collection_read_storage(builder, receiver, span)?;
                frozen_list_snapshot(builder, read_place(storage, false, span), span)
            }
            Some(_) => {
                let value = argument_value(builder, arguments, 0, span)?;
                frozen_list_snapshot(builder, value, span)
            }
            None => Err("unsupported Body IR spread frozen sequence receiver".into()),
        },
        _ => shared_receiver_place(builder, arguments, 0, span),
    }
}

/// Read one baked dictionary value using its retained storage arguments, then apply legacy's owned read conversion.
pub fn frozen_dictionary_element(
    builder: &mut Builder,
    receiver: Place,
    source: &SourcePlace,
    slot: usize,
    span: &SourceSpan,
) -> Result<Place, String> {
    let PlanType::FrozenCollection(name, elements) = place_type(&builder.locals, &receiver) else {
        return Err("unsupported Body IR nonfrozen dictionary read".into());
    };
    if name != "FrozenDict" || elements.len() != 2 {
        return Err("unsupported Body IR frozen dictionary shape".into());
    }
    let PlaceElem::Index(value) = &source.projection[slot] else {
        return Err("unsupported Body IR frozen dictionary nonindex projection".into());
    };
    if needs_key_predicate(&elements[0]) {
        let key = borrow_key_probe(builder, value, &elements[0], span)?;
        let receiver = borrow_frozen_receiver(builder, receiver, span)?;
        let borrowed = borrow_dictionary_value(builder, receiver, &elements, key, span)?;
        let raw = owned_slice_element(builder, borrowed, span)?;
        return own_frozen_read(builder, raw, span);
    }
    let key = frozen_dictionary_key(builder, &elements[0], value, span)?;
    frozen_dictionary_value(builder, receiver, elements, key, span)
}

/// Convert only the selected stored value to its source read representation; other entries stay untouched.
fn frozen_dictionary_value(
    builder: &mut Builder,
    receiver: Place,
    elements: Vec<PlanType>,
    probe: (Operand, PlanType, bool),
    span: &SourceSpan,
) -> Result<Place, String> {
    let ty = place_type(&builder.locals, &receiver);
    let (key, key_type, text) = probe;
    let path = if text {
        "incan_native_runtime::frozen_dict_str_get"
    } else if key_is_indexed(&elements[0]) {
        "incan_native_runtime::frozen_dict_indexed_get"
    } else {
        "incan_native_runtime::frozen_dict_get"
    };
    let value_type = elements[1].clone();
    let raw = temporary(builder, value_type.clone(), span);
    instantiated_external_call(
        builder,
        path,
        elements,
        vec![ty, key_type],
        value_type.clone(),
        vec![read_place(receiver, false, span), key],
        raw.clone(),
        span,
    )?;
    if snapshot_owns(&value_type) {
        builder.owned.push(raw.local);
    }
    own_frozen_read(builder, raw, span)
}

/// A tuple selected from frozen storage converts at the ordinary tuple boundary.
pub(crate) fn own_frozen_read(builder: &mut Builder, raw: Place, span: &SourceSpan) -> Result<Place, String> {
    let storage = place_type(&builder.locals, &raw);
    let observed = frozen_read_type(&storage);
    if storage == observed {
        return Ok(raw);
    }
    let operand = crate::carrier_operands::boundary_plan_operand(
        builder,
        read_place(raw, tuple_has_owners(&storage), span),
        &observed,
        span,
    )?;
    match operand.kind {
        OperandKind::Copy(place) | OperandKind::Move(place) => Ok(place),
        _ => Err("invalid Body IR frozen read lacks a place".into()),
    }
}

/// Use text probes for static text/FrozenStr keys and the exact checked carrier for other keys.
fn frozen_dictionary_key(
    builder: &mut Builder,
    storage: &PlanType,
    value: &SourceOperand,
    span: &SourceSpan,
) -> Result<(Operand, PlanType, bool), String> {
    if matches!(storage, PlanType::StaticText | PlanType::FrozenStr) {
        let key = borrow_str_operand(builder, value, span)?;
        return Ok((key, PlanType::StrRef, true));
    }
    let key = value_operand(builder, value, span)?;
    if value_type(builder, &key)? != *storage {
        return Err("unsupported Body IR frozen dictionary key type".into());
    }
    Ok((key, storage.clone(), false))
}

/// Check frozen-key membership without reading or cloning any values.
pub fn frozen_dictionary_contains(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    negated: bool,
    span: &SourceSpan,
) -> Result<(), String> {
    if arguments.len() != 2 {
        return Err("unsupported Body IR frozen dictionary membership arity".into());
    }
    let ty = argument_type(builder, arguments, 0, span)?;
    let (PlanType::FrozenCollection(name, elements) | PlanType::FrozenCollectionRef(name, elements)) = &ty else {
        return Err("unsupported Body IR nonfrozen dictionary membership".into());
    };
    if collections::from_str(name) != Some(CollectionTypeId::FrozenDict) || elements.len() != 2 {
        return Err("unsupported Body IR frozen dictionary membership shape".into());
    }
    let Some(value) = arguments[1].as_one() else {
        return Err("unsupported Body IR spread frozen dictionary membership".into());
    };
    if needs_key_predicate(&elements[0]) {
        let key = borrow_key_probe(builder, value, &elements[0], span)?;
        let (OperandKind::Copy(receiver) | OperandKind::Move(receiver)) =
            argument_value(builder, arguments, 0, span)?.kind
        else {
            return Err("invalid frozen dictionary receiver storage".into());
        };
        let receiver = borrow_frozen_receiver(builder, receiver, span)?;
        let output = call_destination(builder, destination, PlanType::Bool, span)?;
        contains_dictionary_key(builder, receiver, elements, key, output.clone(), span)?;
        if negated {
            negate(builder, output, span);
        }
        return Ok(());
    }
    let (key, key_type, text) = frozen_dictionary_key(builder, &elements[0], value, span)?;
    let path = if text {
        "incan_native_runtime::frozen_dict_str_contains"
    } else if key_is_indexed(&elements[0]) {
        "incan_native_runtime::frozen_dict_indexed_contains"
    } else {
        "incan_native_runtime::frozen_dict_contains"
    };
    let (OperandKind::Copy(receiver) | OperandKind::Move(receiver)) = argument_value(builder, arguments, 0, span)?.kind
    else {
        return Err("invalid frozen dictionary receiver storage".into());
    };
    let receiver = collection_read_storage(builder, receiver, span)?;
    let output = call_destination(builder, destination, PlanType::Bool, span)?;
    instantiated_external_call(
        builder,
        path,
        elements.clone(),
        vec![PlanType::FrozenCollection(name.clone(), elements.clone()), key_type],
        PlanType::Bool,
        vec![read_place(receiver, false, span), key],
        output.clone(),
        span,
    )?;
    if negated {
        negate(builder, output, span);
    }
    Ok(())
}

/// Replace a boolean result with its negation, as the source's `not in` reads it.
fn negate(builder: &mut Builder, output: Place, span: &SourceSpan) {
    let value = read_place(output.clone(), false, span);
    builder.emit(plan_assign(output, RvalueKind::Unary(UnaryOp::Not, value), span));
}

/// Select the owned sequence type for an operation that needs an independent frozen collection snapshot.
pub fn frozen_list_snapshot_type(ty: &PlanType) -> Result<PlanType, String> {
    let PlanType::FrozenCollection(name, elements) = ty else {
        return Err("unsupported Body IR nonfrozen snapshot".into());
    };
    if !matches!(name.as_str(), "FrozenList" | "FrozenSet" | "FrozenDict") || elements.is_empty() {
        return Err("unsupported Body IR frozen collection snapshot".into());
    }
    let element = &elements[0];
    if *element == PlanType::StaticText {
        return Ok(PlanType::List(ListLeaf::Str, 1));
    }
    if *element == PlanType::StaticBytes {
        return Ok(PlanType::List(ListLeaf::U8, 2));
    }
    Ok(PlanType::List(collection_leaf(element)?, 1))
}

/// Materialize an ordered owned snapshot, converting static text and bytes to their owned representations.
pub fn frozen_list_snapshot(builder: &mut Builder, value: Operand, span: &SourceSpan) -> Result<Place, String> {
    let ty = value_type(builder, &value)?;
    let declaration = frozen_list_snapshot_declaration(ty, span)?;
    let output = temporary(builder, declaration.return_type.clone(), span);
    emit_instantiated_external(builder, declaration, vec![value], output.clone())?;
    builder.owned.push(output.local);
    Ok(output)
}

/// Declare the snapshot which converts a frozen iterable to the vector its consumers read.
pub(crate) fn frozen_list_snapshot_declaration(ty: PlanType, span: &SourceSpan) -> Result<ExternalFunction, String> {
    let snapshot = frozen_list_snapshot_type(&ty)?;
    let PlanType::FrozenCollection(name, elements) = &ty else {
        return Err("unsupported Body IR nonfrozen snapshot".into());
    };
    let text = elements[0] == PlanType::StaticText;
    let path = match (name.as_str(), text) {
        ("FrozenSet", true) => "incan_native_runtime::frozen_set_text_items",
        ("FrozenDict", true) => "incan_native_runtime::frozen_dict_text_keys",
        (_, true) => "incan_native_runtime::frozen_list_text_items",
        ("FrozenSet", false) if elements[0] == PlanType::StaticBytes => "incan_native_runtime::frozen_set_byte_items",
        ("FrozenDict", false) if elements[0] == PlanType::StaticBytes => "incan_native_runtime::frozen_dict_byte_keys",
        _ if elements[0] == PlanType::StaticBytes => "incan_native_runtime::frozen_list_byte_items",
        ("FrozenSet", false) => "incan_native_runtime::frozen_set_items",
        ("FrozenDict", false) => "incan_native_runtime::frozen_dict_keys",
        _ => "incan_native_runtime::frozen_list_items",
    };
    Ok(ExternalFunction {
        path: path.into(),
        type_arguments: elements.clone(),
        parameters: vec![ty],
        return_type: snapshot,
        span: span.clone(),
    })
}

/// Snapshot frozen source items or consume an owned generator once before constructing the canonical set.
pub fn set_constructor_source(
    builder: &mut Builder,
    source: &SourceOperand,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let value = value_operand(builder, source, span)?;
    match value_type(builder, &value)? {
        PlanType::FrozenCollection(..) => {
            let snapshot = frozen_list_snapshot(builder, value, span)?;
            Ok(read_place(snapshot, true, span))
        }
        PlanType::Generator(leaf, depth) => {
            let OperandKind::Move(receiver) = value.kind else {
                return Err("unsupported Body IR set constructor without an owned generator".into());
            };
            let snapshot = temporary(builder, PlanType::List(leaf, depth + 1), span);
            generator_collect(builder, receiver, snapshot.clone(), span)?;
            builder.owned.push(snapshot.local);
            Ok(read_place(snapshot, true, span))
        }
        _ => Ok(value),
    }
}

/// Start a fresh cursor at the first element of the selected iterable storage.
fn initialize_cursor(builder: &mut Builder, iterator: &Place, span: &SourceSpan) {
    let cursor = temporary(builder, PlanType::Int, span);
    builder.emit(plan_assign(
        cursor.clone(),
        RvalueKind::Use(literal(Constant::Int(0), span)),
        span,
    ));
    builder.iterators.push((iterator.local, cursor.local));
}

/// Retain cursor storage for Body IR's borrowed builtin iterable materialization, shared or exclusive.
fn initialize_list_iterator(builder: &mut Builder, iterator: &Place, source: &SourceOperand, span: &SourceSpan) {
    if let SourceOperand::Place(read) = source
        && (read.fact == OwnershipFact::Borrow || read.fact == OwnershipFact::MutBorrow)
    {
        initialize_cursor(builder, iterator, span);
    }
}

/// Poll a retained builtin collection cursor, branching to the loop exit on exhaustion.
pub fn list_next(
    builder: &mut Builder,
    destination: &SourcePlace,
    iterator: &SourceOperand,
    protocol: &IterProtocol,
    span: &SourceSpan,
) -> Result<(), String> {
    if !is_builtin_iteration(protocol) || builder.loops.is_empty() {
        return Err("unsupported Body IR non-builtin list IterNext".into());
    }
    if let SourceOperand::Place(read) = iterator {
        let candidate = scalar_place(builder, &read.place, span)?;
        if is_owned_list_iterator(&place_type(&builder.locals, &candidate)) {
            if read.fact != OwnershipFact::MutBorrow {
                return Err("unsupported Body IR consuming iterator poll ownership".into());
            }
            let target = list_root_place(builder, destination, span)?;
            return owned_list_next(builder, &candidate, &target, span);
        }
    }
    let receiver = operand_list_place(builder, iterator, span)?;
    let ty = place_type(&builder.locals, &receiver);
    if zip_shape(&ty).is_some() {
        let target = list_root_place(builder, destination, span)?;
        zip_next(builder, receiver, &target, span)?;
        // Legacy changes a zipped operand's list items in place; a pair here holds only snapshots of them.
        if pair_holds_list(&place_type(&builder.locals, &target)) {
            borrow_iteration_item(builder, target.local);
        }
        return Ok(());
    }
    if generator_shape(&ty).is_some() {
        let target = list_root_place(builder, destination, span)?;
        return generator_next(builder, receiver, &target, span);
    }
    let element = match (list_shape(&ty), slice_element(&ty)) {
        (Some((leaf, depth)), _) => list_element(&leaf, depth),
        (None, Some(element)) => element,
        (None, None) => match &ty {
            PlanType::FrozenCollection(_, arguments) => arguments.first().cloned(),
            _ => collection_arguments(&ty).into_iter().next(),
        }
        .ok_or("unsupported Body IR noncollection IterNext")?,
    };
    let cursor = builder
        .iterators
        .iter()
        .rev()
        .find(|(iterator, _)| *iterator == receiver.local)
        .map(|(_, cursor)| *cursor);
    let Some(cursor) = cursor else {
        return Err("unsupported Body IR list iterator without retained materialization".into());
    };
    let position = read_place(plan_place(cursor, span), false, span);
    poll_cursor(builder, &receiver, &ty, &position, span)?;
    let target = list_root_place(builder, destination, span)?;
    bind_item(builder, receiver, &ty, target, element, position.clone(), span)?;
    // The cursor cannot overflow: a successful poll is bounded by the native collection length.
    let pair = temporary(builder, PlanType::CheckedInt, span);
    let one = literal(Constant::Int(1), span);
    builder.emit(plan_assign(
        pair.clone(),
        RvalueKind::Binary(BinaryOp::Add, position, one),
        span,
    ));
    let result = Place {
        local: pair.local,
        projection: Projection::Value,
        span: span.clone(),
    };
    builder.emit(plan_assign(
        plan_place(cursor, span),
        RvalueKind::Use(read_place(result, false, span)),
        span,
    ));
    Ok(())
}

/// Compare the cursor with the collection's length, leaving the loop on exhaustion and selecting the item block.
fn poll_cursor(
    builder: &mut Builder,
    receiver: &Place,
    ty: &PlanType,
    position: &Operand,
    span: &SourceSpan,
) -> Result<(), String> {
    let length = temporary(builder, PlanType::Int, span);
    if let Some((view, element)) = slice_view(builder, receiver, span) {
        slice_length(builder, view, &element, length.clone(), span)?;
    } else if let PlanType::FrozenCollection(name, elements) = ty {
        let value = borrow_frozen_receiver(builder, receiver.clone(), span)?;
        let reference = value_type(builder, &value)?;
        frozen_length(builder, name, elements.clone(), reference, value, length.clone(), span)?;
    } else {
        let reference = list_borrow(builder, receiver.clone(), false, span)?;
        iterable_call(
            builder,
            ty,
            CollectionPoll::Length,
            vec![reference],
            length.clone(),
            span,
        )?;
    }
    let condition = temporary(builder, PlanType::Bool, span);
    builder.emit(plan_assign(
        condition.clone(),
        RvalueKind::Binary(BinaryOp::Less, position.clone(), read_place(length, false, span)),
        span,
    ));
    let next_block = builder.new_block(span);
    let exhausted = builder.new_block(span);
    // The item block resumes from the owners live before the exhausted branch releases the loop's owners.
    let owners = builder.owned.clone();
    builder.finish(
        TerminatorKind::SwitchBool(read_place(condition, false, span), exhausted, next_block),
        span,
    );
    builder.select(exhausted);
    drop_loop_owners(builder, span)?;
    exhaust_loop(builder, span);
    builder.select(next_block);
    builder.owned = owners;
    Ok(())
}

/// Bind the item at the cursor: in place for an exclusive list, as a shared reference, or as an owned copy.
#[allow(clippy::too_many_arguments)] // The polled receiver, its type, the item, its element and the cursor position.
fn bind_item(
    builder: &mut Builder,
    receiver: Place,
    ty: &PlanType,
    target: Place,
    element: PlanType,
    position: Operand,
    span: &SourceSpan,
) -> Result<(), String> {
    if let PlanType::FrozenCollection(name, elements) = ty {
        return bind_frozen_item(builder, receiver, name, elements, target, element, position, span);
    }
    if is_list(ty) && is_mutable_list_reference(ty) {
        return in_place_item(builder, receiver, &target, element, position, span);
    }
    if is_shared_item(&place_type(&builder.locals, &target), &element) {
        return shared_item(builder, receiver, target, position, span);
    }
    if let Some((view, _)) = slice_view(builder, &receiver, span) {
        return slice_item(builder, view, target, element, position, span);
    }
    let item_reference = list_borrow(builder, receiver, false, span)?;
    drop_owned(builder, target.local, span);
    if element == PlanType::String || is_list(&element) || is_nominal_type(&element) {
        borrow_iteration_item(builder, target.local);
    }
    // A bytes value's items are unsigned bytes, which legacy's loop widens to the checked `int` item.
    let target_type = place_type(&builder.locals, &target);
    let widened = element == PlanType::U8 && target_type == PlanType::Int;
    let frozen_read = element != target_type && frozen_read_type(&element) == target_type;
    let item = if widened || frozen_read {
        temporary(builder, element.clone(), span)
    } else {
        target.clone()
    };
    let owned = owned_carrier(&element)
        || element == PlanType::String
        || is_owned_collection(&element)
        || tuple_has_owners(&element);
    iterable_call(
        builder,
        ty,
        CollectionPoll::Item(element),
        vec![item_reference, position],
        item.clone(),
        span,
    )?;
    if owned {
        builder.owned.push(item.local);
    }
    if widened {
        let byte = read_place(item, false, span);
        builder.emit(plan_assign(
            target,
            RvalueKind::NumericCast(byte, PlanType::U8, PlanType::Int),
            span,
        ));
    } else if frozen_read {
        let value = own_frozen_read(builder, item, span)?;
        forget_owned(builder, value.local);
        builder.emit(plan_assign(
            target.clone(),
            RvalueKind::Use(read_place(value, true, span)),
            span,
        ));
        if snapshot_owns(&target_type) {
            builder.owned.push(target.local);
        }
    }
    Ok(())
}

/// Lend just the visited frozen element and materialize it only when the loop item requires ownership.
#[allow(clippy::too_many_arguments)] // The frozen carrier, the selected element and the cursor position.
fn bind_frozen_item(
    builder: &mut Builder,
    receiver: Place,
    name: &str,
    elements: &[PlanType],
    target: Place,
    element: PlanType,
    position: Operand,
    span: &SourceSpan,
) -> Result<(), String> {
    let receiver = borrow_frozen_receiver(builder, receiver, span)?;
    let declaration = frozen_cursor_item_declaration(name, elements, &element, span)?;
    let reference = declaration.return_type.clone();
    let item = temporary(builder, reference.clone(), span);
    emit_instantiated_external(builder, declaration, vec![receiver, position], item.clone())?;
    let target_type = place_type(&builder.locals, &target);
    drop_owned(builder, target.local, span);
    if target_type == reference {
        builder.emit(plan_assign(
            target,
            RvalueKind::Use(read_place(item, false, span)),
            span,
        ));
        return Ok(());
    }
    let selected = Place {
        local: item.local,
        projection: Projection::Deref(element),
        span: span.clone(),
    };
    let raw = owned_slice_element(builder, selected, span)?;
    let owned = own_frozen_read(builder, raw, span)?;
    let actual = place_type(&builder.locals, &owned);
    if target_type == PlanType::StringRef && actual == PlanType::String {
        builder.locals[table_position(target.local)].ty = PlanType::String;
    } else if actual != target_type {
        return Err(format!(
            "unsupported Body IR frozen loop item {actual:?} as {target_type:?}"
        ));
    }
    let move_item = snapshot_owns(&actual);
    forget_owned(builder, owned.local);
    if move_item {
        builder.owned.push(target.local);
        borrow_iteration_item(builder, target.local);
    }
    let output = read_place(owned, move_item, span);
    builder.emit(plan_assign(target, RvalueKind::Use(output), span));
    Ok(())
}

/// Declare the borrowed element or dictionary key returned by one immutable cursor read.
pub(crate) fn frozen_cursor_item_declaration(
    name: &str,
    elements: &[PlanType],
    element: &PlanType,
    span: &SourceSpan,
) -> Result<ExternalFunction, String> {
    let path = match collections::from_str(name) {
        Some(CollectionTypeId::FrozenList) => "incan_native_runtime::frozen_list_item",
        Some(CollectionTypeId::FrozenSet) => "incan_native_runtime::frozen_set_item",
        Some(CollectionTypeId::FrozenDict) => "incan_native_runtime::frozen_dict_key",
        _ => return Err("unsupported Body IR frozen loop kind".into()),
    };
    Ok(ExternalFunction {
        path: path.into(),
        type_arguments: elements.to_vec(),
        parameters: vec![
            PlanType::FrozenCollectionRef(name.to_owned(), elements.to_vec()),
            PlanType::Int,
        ],
        return_type: shared_receiver_type(element.clone())?,
        span: span.clone(),
    })
}

/// Bind a copy of a lent slice's element at the cursor, as a vector cursor's `nth` copies it.
fn slice_item(
    builder: &mut Builder,
    view: Operand,
    target: Place,
    element: PlanType,
    position: Operand,
    span: &SourceSpan,
) -> Result<(), String> {
    if place_type(&builder.locals, &target) != element {
        return Err("unsupported Body IR slice loop item carrier".into());
    }
    drop_owned(builder, target.local, span);
    if element == PlanType::String || is_list(&element) || is_nominal_type(&element) {
        borrow_iteration_item(builder, target.local);
    }
    let shared = slice_element_place(builder, view, &element, position, span)?;
    let item = owned_slice_element(builder, shared, span)?;
    let owned = owned_carrier(&element)
        || element == PlanType::String
        || is_owned_collection(&element)
        || tuple_has_owners(&element);
    forget_owned(builder, item.local);
    builder.emit(plan_assign(
        target.clone(),
        RvalueKind::Use(read_place(item, owned, span)),
        span,
    ));
    if owned {
        builder.owned.push(target.local);
    }
    Ok(())
}

/// Report whether a loop item is a shared reference to its model, source enum or text element.
pub(crate) fn is_shared_item(item: &PlanType, element: &PlanType) -> bool {
    match (item, element) {
        (PlanType::ModelRef(owner, _), PlanType::Model(source, _)) => owner == source,
        (PlanType::EnumRef(owner, _), PlanType::Enum(source, _)) => owner == source,
        (PlanType::StringRef, PlanType::String) => true,
        _ => false,
    }
}

/// Bind a loop item that its body only reads as a shared reference to its element (#1605).
///
/// The element is lent through the runtime's checked `list_get` at the cursor position, so no element is copied and
/// the item owns nothing.
fn shared_item(
    builder: &mut Builder,
    iterator: Place,
    item: Place,
    position: Operand,
    span: &SourceSpan,
) -> Result<(), String> {
    let element = shared_list_element(builder, iterator, position, span)?;
    let reference = Place {
        local: element.local,
        projection: Projection::Whole,
        span: span.clone(),
    };
    builder.emit(plan_assign(
        item,
        RvalueKind::Use(read_place(reference, false, span)),
        span,
    ));
    Ok(())
}

/// Bind a loop item that the body changes in place as an exclusive reference to its element, as legacy's `iter_mut`.
///
/// The element is reborrowed through the runtime's checked `borrow_list_mut` at the cursor position, so each change
/// lands in the list. Tuples keep their complete layout behind that reference; scalar elements remain refused.
fn in_place_item(
    builder: &mut Builder,
    iterator: Place,
    item: &Place,
    element: PlanType,
    position: Operand,
    span: &SourceSpan,
) -> Result<(), String> {
    let (leaf, depth) = require_list_shape(
        &place_type(&builder.locals, &iterator),
        "unsupported Body IR nonlist cursor",
    )?;
    let Some(reference_type) = exclusive_reference(&element) else {
        return Err("unsupported Body IR in-place iteration over tuple or scalar elements".into());
    };
    builder.locals[table_position(item.local)].ty = reference_type.clone();
    if !builder.in_place_items.contains(&item.local) {
        builder.in_place_items.push(item.local);
    }
    let exclusive_list = list_borrow(builder, iterator, true, span)?;
    list_call(
        builder,
        "borrow_list_mut",
        element,
        vec![PlanType::ListMutRef(leaf, depth), PlanType::Int],
        reference_type,
        vec![exclusive_list, position],
        item.clone(),
        span,
    );
    Ok(())
}

/// Materialize the explicit builtin iterator's live collection view and initialize its cursor once.
///
/// The view is shared, unless the loop changes its items in place: then Body IR borrows the list exclusively and each
/// item becomes an exclusive reference to its element (see `in_place_item`).
pub fn iterator_assignment(
    builder: &mut Builder,
    destination: Place,
    value: &Rvalue,
    span: &SourceSpan,
) -> Result<(), String> {
    let Rvalue::Use(value) = value else {
        return Err("unsupported Body IR list iterator initialization".into());
    };
    let read = match value {
        SourceOperand::Constant(constant @ SourceConstant::FrozenAggregate(..)) => {
            let frozen = frozen_collection_literal(builder, constant, span)?;
            builder.emit(plan_assign(destination.clone(), RvalueKind::Use(frozen), span));
            initialize_cursor(builder, &destination, span);
            return Ok(());
        }
        SourceOperand::Constant(_) => return Err("unsupported Body IR list iterator constant".into()),
        SourceOperand::Place(read) => read,
    };
    let exclusive = match read.fact {
        OwnershipFact::Borrow => false,
        OwnershipFact::MutBorrow => true,
        _ => return Err("unsupported Body IR list iterator initialization ownership".into()),
    };
    let root = iteration_root(builder, &read.place, exclusive, span)?;
    // A lent slice is the cursor's view itself; its elements cannot change in place.
    if let Some((view, _)) = slice_view(builder, &root, span) {
        if exclusive {
            return Err("unsupported Body IR in-place iteration over a shared list parameter".into());
        }
        builder.locals[table_position(destination.local)].ty = value_type(builder, &view)?;
        builder.emit(plan_assign(destination.clone(), RvalueKind::Use(view), span));
        initialize_list_iterator(builder, &destination, value, span);
        return Ok(());
    }
    if matches!(
        place_type(&builder.locals, &root),
        PlanType::FrozenCollection(..) | PlanType::FrozenCollectionRef(..)
    ) {
        if exclusive {
            return Err("unsupported Body IR mutable frozen iteration".into());
        }
        let storage = collection_read_storage(builder, root, span)?;
        let handle = RvalueKind::Use(read_place(storage, false, span));
        builder.emit(plan_assign(destination.clone(), handle, span));
        initialize_cursor(builder, &destination, span);
        return Ok(());
    }
    let root_type = place_type(&builder.locals, &root);
    let dictionary = collection_arguments(&root_type).len() == 2;
    if exclusive && !is_list(&root_type) && !dictionary {
        return Err("unsupported Body IR in-place iteration over a set".into());
    }
    let reference = list_borrow(builder, root, exclusive, span)?;
    if exclusive {
        builder.locals[table_position(destination.local)].ty = value_type(builder, &reference)?;
    }
    builder.emit(plan_assign(destination.clone(), RvalueKind::Use(reference), span));
    initialize_list_iterator(builder, &destination, value, span);
    Ok(())
}

/// Select the iterable storage. Changing items requires the container's checked reborrow. Ordinary reads of a list
/// inside a dictionary keep their own iterable value so the loop body may still change the owner.
fn iteration_root(
    builder: &mut Builder,
    value: &SourcePlace,
    exclusive: bool,
    span: &SourceSpan,
) -> Result<Place, String> {
    if is_element_place(builder, value)? {
        if exclusive {
            return mutable_element_place(builder, value, span);
        }
        if let Some(place) = shared_iteration_place(builder, value, span)? {
            return Ok(place);
        }
        return materialized_receiver(builder, value, span);
    }
    list_root_place(builder, value, span)
}

/// Borrow whole storage or an exact field, payload or tuple element path. A checked whole-reference dereference
/// selects the collection it lends.
///
/// A constant index into an owned, shared or exclusive tuple selects a structural field on this path. Indexing a
/// list retains its separate element-materialization route.
pub fn list_root_place(builder: &mut Builder, value: &SourcePlace, span: &SourceSpan) -> Result<Place, String> {
    if value.projection.is_empty() {
        return list_base_place(builder, value, span);
    }
    if matches!(value.projection.as_slice(), [PlaceElem::Deref]) {
        return scalar_place(builder, value, span);
    }
    if let Some(place) = computed_static_root(builder, value, span)? {
        return Ok(place);
    }
    let Some(local) = value.local_id() else {
        return Err("unsupported Body IR global list root projection".into());
    };
    let mut ty = builder.locals[table_position(builder.plan_local(local))].ty.clone();
    // A receiver reference projects its model's fields.
    ty = match ty {
        PlanType::ModelRef(owner, name) | PlanType::ModelMutRef(owner, name) => PlanType::Model(owner, name),
        PlanType::EnumMutRef(owner, name) => PlanType::Enum(owner, name),
        other => other,
    };
    for projection in &value.projection {
        match projection {
            PlaceElem::Field { .. } | PlaceElem::OptionPayload { .. } | PlaceElem::UnionMember { .. } => {}
            PlaceElem::Index(_) => {
                if !is_tuple_type(&ty) && !matches!(ty, PlanType::TupleRef(_)) {
                    return Err(list_projection_refusal(&builder.name, &ty, projection));
                }
            }
            _ => return Err(list_projection_refusal(&builder.name, &ty, projection)),
        }
        ty = field_step_type(builder.tables(), &ty, projection)?;
    }
    scalar_place(builder, value, span)
}

/// Name the retained carrier and projection that cannot provide structural collection storage.
fn list_projection_refusal(name: &str, ty: &PlanType, projection: &PlaceElem) -> String {
    format!("unsupported Body IR list root projection in {name}: {ty:?}; {projection:?}")
}
