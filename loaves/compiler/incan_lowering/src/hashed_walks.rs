//! Walk a set or a dictionary that its loop leaves unchanged through one native iterator, which lends each item in
//! place.
//!
//! The checked body types such a loop's iterator as a shared reference to its collection. Any other loop over a set or
//! a dictionary polls by position, because its body can change what is left to visit (RFC 164).

use incan_lang::lang::types::collections::{self, CollectionTypeId};
use incan_mir_plan_native::{
    Place, PlanType, Projection, RvalueKind, SourceSpan, TerminatorKind, assign as plan_assign, place as plan_place,
};
use incan_semantics_core::IncanType;

use crate::explicit_arguments::reference_contract;
use crate::frame::{
    Builder, dereferenced_place, drop_owned, exhaust_loop, forget_owned, place_type, read_place, temporary,
    variant_payload_place,
};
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
    let IncanType::Ref(collection) = checked else {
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

/// The native calls and the item layout of the walk whose iterator the checked body holds in `iterator`.
struct LoopWalk {
    abi: StoredHashWalk,
    kind: StoredSequenceKind,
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
        let Some((kind, arguments)) = guarded.or_else(|| checked.and_then(walked_collection)) else {
            return Ok(None);
        };
        let (item, option) = StoredHashWalk::item(kind, arguments)?;
        let (native, _) = reference_contract(&place_type(&builder.locals, iterator))?;
        Ok(Some(Self {
            abi: StoredHashWalk::select(&native, native_type(builder, &option)?, span)?,
            kind,
            item: native_type(builder, &item)?,
        }))
    }
}

/// Start the native iterator over the collection that `iterator` lends, and keep it as that loop's cursor. Returns
/// false when the loop polls by position instead, and for a local that only names a borrowed collection.
pub(crate) fn start_walk(builder: &mut Builder, iterator: &Place, span: &SourceSpan) -> Result<bool, String> {
    let Some(walk) = LoopWalk::select(builder, iterator, span)? else {
        return Ok(false);
    };
    let state = temporary(builder, walk.abi.start.return_type.clone(), span);
    builder.claim_declared(walk.abi.start, span)?.emit_unowned(
        builder,
        vec![read_place(iterator.clone(), false, span)],
        state.clone(),
        span,
    )?;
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
    let lent = if walk.kind == StoredSequenceKind::Dict {
        tuple_fields(&payload, &walk.item, span)?
            .into_iter()
            .next()
            .ok_or("a dictionary walk has no key")?
    } else {
        payload
    };
    bind_lent_item(builder, lent, target, span)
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
