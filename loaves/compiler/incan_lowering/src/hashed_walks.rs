//! Walk a set or a dictionary through one native iterator, which lends each item in place, so a loop visits each entry
//! once and copies no key it does not keep.
//!
//! The checked body types a loop's iterator as a shared reference to its collection, or as an exclusive reference to a
//! dictionary whose values the loop changes in place. A read of the walked entry by the polled key, `values()`'s and a
//! changed value's, takes the value the walk lends instead of looking the key up again.

use incan_lang::lang::types::collections::{self, CollectionTypeId};
use incan_mir_plan_native::{
    Place, PlanType, Projection, RvalueKind, SourceSpan, TerminatorKind, assign as plan_assign, place as plan_place,
};
use incan_semantics_core::IncanType;
use incan_semantics_core::body_ir::{Operand as SourceOperand, Place as SourcePlace, PlaceElem};

use crate::collections::borrow_collection;
use crate::explicit_arguments::reference_contract;
use crate::frame::{
    Builder, dereferenced_place, drop_owned, exhaust_loop, forget_owned, place_type, read_place, temporary,
    variant_payload_place,
};
use crate::layout_types::shared_receiver_type;
use crate::list_iteration::borrow_iteration_item;
use crate::list_values::owned_slice_element;
use crate::lists::is_list;
use crate::open_trait_calls::native_type;
use crate::options::variant_condition;
use crate::plan_indices::table_position;
use crate::statements::{drop_loop_owners, is_nominal_type};
use crate::stored_collection_abi::StoredHashWalk;
use crate::stored_sequence::StoredSequenceKind;
use crate::tuples::tuple_fields;

/// The set or dictionary an iterator local of this checked type walks, with its type arguments.
pub(crate) fn walked_collection(checked: &IncanType) -> Option<(StoredSequenceKind, &[IncanType])> {
    let (IncanType::Ref(collection) | IncanType::RefMut(collection)) = checked else {
        return None;
    };
    let IncanType::Generic { base, args } = collection.as_ref() else {
        return None;
    };
    match collections::from_str(base)? {
        CollectionTypeId::Set => Some((StoredSequenceKind::Set, args)),
        CollectionTypeId::Dict => Some((StoredSequenceKind::Dict, args)),
        _ => None,
    }
}

/// The set or dictionary a polled iterator local of this checked type names by value, which its loop also walks.
pub(crate) fn polled_collection(checked: &IncanType) -> Option<(StoredSequenceKind, &[IncanType])> {
    let IncanType::Generic { base, args } = checked else {
        return None;
    };
    match collections::from_str(base)? {
        CollectionTypeId::Set => Some((StoredSequenceKind::Set, args)),
        CollectionTypeId::Dict => Some((StoredSequenceKind::Dict, args)),
        _ => None,
    }
}

/// The native calls and the item layout of the walk whose iterator the checked body holds in `iterator`.
struct LoopWalk {
    abi: StoredHashWalk,
    kind: StoredSequenceKind,
    /// Whether the loop holds its dictionary exclusively, to change its values in place.
    exclusive: bool,
    /// A shared reference to a set's item, or the pair of references to a dictionary's key and value.
    item: PlanType,
}

impl LoopWalk {
    /// Select the walk for the collection behind `iterator`, or nothing when the loop polls by position. A shared
    /// reference that no loop polls is an ordinary alias of its collection: the frame retains no carrier for its items.
    fn select(builder: &Builder, iterator: &Place, span: &SourceSpan) -> Result<Option<Self>, String> {
        if !builder.iteration_locals.contains(&iterator.local) {
            return Ok(None);
        }
        let checked = usize::try_from(iterator.local - builder.local_offset - 1)
            .ok()
            .and_then(|local| builder.checked_local_types.get(local));
        let guarded = builder
            .static_loop_candidates
            .get(&iterator.local)
            .and_then(|source| source.place.global())
            .and_then(|global| match &global.ty {
                IncanType::Generic { base, args } => match collections::from_str(base)? {
                    CollectionTypeId::Dict => Some((StoredSequenceKind::Dict, args.as_slice())),
                    CollectionTypeId::Set => Some((StoredSequenceKind::Set, args.as_slice())),
                    _ => None,
                },
                _ => None,
            });
        // A loop whose checked body leaves its iterator the collection itself, as some comprehensions over a binding
        // do, still holds a shared reference in its frame: it walks that reference, and its items stay copies.
        let Some((kind, arguments)) = guarded
            .or_else(|| checked.and_then(walked_collection))
            .or_else(|| checked.and_then(polled_collection))
        else {
            return Ok(None);
        };
        let (native, exclusive) = reference_contract(&place_type(&builder.locals, iterator))?;
        let (item, option) = if exclusive {
            StoredHashWalk::exclusive_item(arguments)?
        } else {
            StoredHashWalk::item(kind, arguments)?
        };
        let option_type = native_type(builder, &option)?;
        let abi = if exclusive {
            StoredHashWalk::select_exclusive(&native, option_type, span)?
        } else {
            StoredHashWalk::select(&native, option_type, span)?
        };
        Ok(Some(Self {
            abi,
            kind,
            exclusive,
            item: native_type(builder, &item)?,
        }))
    }
}

/// Start the native iterator over the collection that `iterator` lends, and keep it as that loop's cursor. Returns
/// false when the loop polls by position instead, and for a local that only names a borrowed collection.
///
/// A shared walk starts from a copy of the loop's reference. An exclusive walk starts from a reborrow of it: an
/// exclusive reference is never copied, and the loop's own reference stays usable once the walk ends.
pub(crate) fn start_walk(builder: &mut Builder, iterator: &Place, span: &SourceSpan) -> Result<bool, String> {
    let Some(walk) = LoopWalk::select(builder, iterator, span)? else {
        return Ok(false);
    };
    let collection = if walk.exclusive {
        borrow_collection(builder, iterator, true, span)?
    } else {
        read_place(iterator.clone(), false, span)
    };
    let state = temporary(builder, walk.abi.start.return_type.clone(), span);
    builder
        .claim_declared(walk.abi.start, span)?
        .emit_unowned(builder, vec![collection], state.clone(), span)?;
    builder.iterators.push((iterator.local, state.local));
    Ok(true)
}

/// Poll the walk behind `iterator` and bind its item, leaving the loop when no item is left. The item is a shared
/// reference when the loop only reads it, and an owned copy otherwise.
pub(crate) fn walk_next(
    builder: &mut Builder,
    iterator: &Place,
    state: i64,
    target: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let walk = LoopWalk::select(builder, iterator, span)?.ok_or("a hashed walk lost its checked collection")?;
    let view = temporary(builder, walk.abi.next.parameters[0].clone(), span);
    builder.emit(plan_assign(
        view.clone(),
        RvalueKind::MutBorrow(plan_place(state, span)),
        span,
    ));
    // The polled Option holds references alone, so no branch has to release it.
    let polled = temporary(builder, walk.abi.next.return_type.clone(), span);
    builder.claim_declared(walk.abi.next, span)?.emit_unowned(
        builder,
        vec![read_place(view, true, span)],
        polled.clone(),
        span,
    )?;
    let present = variant_condition(builder, &polled, 1, span);
    let exhausted = builder.new_block(span);
    let selected = builder.new_block(span);
    // The item block resumes from the owners live before the exhausted branch releases the loop's owners.
    let owners = builder.owned.clone();
    builder.finish(TerminatorKind::SwitchBool(present, exhausted, selected), span);
    builder.select(exhausted);
    drop_loop_owners(builder, span)?;
    exhaust_loop(builder, span);
    builder.select(selected);
    builder.owned = owners;
    let payload = variant_payload_place(&polled, 1, 0, walk.item.clone(), span)?;
    if walk.kind != StoredSequenceKind::Dict {
        return bind_lent_item(builder, payload, target, span);
    }
    let [key, value] = <[Place; 2]>::try_from(tuple_fields(&payload, &walk.item, span)?)
        .map_err(|_| "a dictionary walk lends a key and a value")?;
    let entry = WalkedEntry {
        iterator: iterator.local,
        key: target.local,
        value,
    };
    builder
        .walked_entries
        .retain(|walked| walked.iterator != entry.iterator);
    builder.walked_entries.push(entry);
    bind_lent_item(builder, key, target, span)
}

/// The entry a dictionary walk visits in its current poll: the key binding that poll wrote and the reference to the
/// value it lends.
#[derive(Clone)]
pub(crate) struct WalkedEntry {
    iterator: i64,
    key: i64,
    value: Place,
}

/// The value of the entry the walk of `container` visits, when `index` is that entry's polled key: the exclusive
/// reference the walk lends for an exclusive read, and the value itself for a shared one, as a lookup returns them. A
/// loop over `values()` reads the entry this way, and so does a loop that changes the value of its own key.
///
/// A shared value is read through a shared reference held in a whole local. An exclusive walk lends that shared view
/// by reborrowing its value, preserving the exclusive reference for a later entry write. A reader starts from the
/// whole local rather than from the pair the walk polled.
pub(crate) fn walked_value(
    builder: &mut Builder,
    container: &Place,
    index: &SourceOperand,
    exclusive: bool,
    span: &SourceSpan,
) -> Result<Option<Place>, String> {
    // ---- Selected entry and access ----
    let Some(value) = walked_entry(builder, container, index) else {
        return Ok(None);
    };
    let reference = place_type(&builder.locals, &value);

    // ---- Shared reads preserve the entry's exclusive reference ----
    match reference_contract(&reference)? {
        (_, true) if exclusive => Ok(Some(value)),
        (referent, writable) if !exclusive => {
            let (view, read) = if writable {
                (
                    shared_receiver_type(referent.clone())?,
                    RvalueKind::Borrow(dereferenced_place(&value, referent.clone(), span)?),
                )
            } else {
                (reference, RvalueKind::Use(read_place(value, false, span)))
            };
            let held = temporary(builder, view, span);
            builder.emit(plan_assign(held.clone(), read, span));
            Ok(Some(dereferenced_place(&held, referent, span)?))
        }
        _ => Ok(None),
    }
}

/// The value a write to `destination` replaces when it names the entry a dictionary walk lends exclusively, as a loop
/// that changes the value of its own key writes it.
pub(crate) fn walked_target(
    builder: &Builder,
    destination: &SourcePlace,
    span: &SourceSpan,
) -> Result<Option<Place>, String> {
    let (Some(local), [PlaceElem::Index(index)]) = (destination.local_id(), destination.projection.as_slice()) else {
        return Ok(None);
    };
    let container = Place {
        local: builder.plan_local(local),
        projection: Projection::Whole,
        span: span.clone(),
    };
    let Some(value) = walked_entry(builder, &container, index) else {
        return Ok(None);
    };
    match reference_contract(&place_type(&builder.locals, &value))? {
        (referent, true) => Ok(Some(dereferenced_place(&value, referent, span)?)),
        (_, false) => Ok(None),
    }
}

/// The reference to the value of the entry the current poll of the walk of `container` visits, when `index` reads
/// the key that poll bound.
fn walked_entry(builder: &Builder, container: &Place, index: &SourceOperand) -> Option<Place> {
    let SourceOperand::Place(read) = index else {
        return None;
    };
    let key = read.place.local_id().filter(|_| read.place.projection.is_empty())?;
    let key = builder.plan_local(key);
    if container.projection != Projection::Whole {
        return None;
    }
    builder
        .walked_entries
        .iter()
        .find(|entry| entry.iterator == container.local && entry.key == key)
        .map(|entry| entry.value.clone())
}

/// Bind a loop item from the reference its walk lends.
fn bind_lent_item(builder: &mut Builder, lent: Place, target: Place, span: &SourceSpan) -> Result<(), String> {
    let reference = place_type(&builder.locals, &lent);
    drop_owned(builder, target.local, span);
    if place_type(&builder.locals, &target) == reference {
        builder.emit(plan_assign(
            target,
            RvalueKind::Use(read_place(lent, false, span)),
            span,
        ));
        return Ok(());
    }
    let (element, _) = reference_contract(&reference)?;
    if target.projection != Projection::Whole || builder.locals[table_position(target.local)].ty != element {
        return Err("unsupported Body IR hashed loop item carrier".into());
    }
    if element == PlanType::String || is_list(&element) || is_nominal_type(&element) {
        borrow_iteration_item(builder, target.local);
    }
    let held = temporary(builder, reference, span);
    builder.emit(plan_assign(
        held.clone(),
        RvalueKind::Use(read_place(lent, false, span)),
        span,
    ));
    let element = dereferenced_place(&held, element, span)?;
    let item = owned_slice_element(builder, element, span)?;
    let owned = builder.owned.contains(&item.local);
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
