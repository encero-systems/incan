//! Lay out a lifted closure's frame: the inputs its body reads and the cursors its loops poll.

use incan_mir_plan_native::{PlanType, RvalueKind, SourceSpan, assign as plan_assign, place as plan_place};
use incan_semantics_core::body_ir::Statement;

use crate::callable_adapters::materialize_input;
use crate::carrier_operands::copied_native_scalar_referent;
use crate::closures::exclusive_capture;
use crate::collections::is_owned_collection;
use crate::explicit_arguments::reference_contract;
use crate::frame::{Builder, read_place, track_rvalue_moves};
use crate::frame_storage_inputs::FrameStorage;
use crate::lists::is_exclusive_borrow;
use crate::plan_indices::table_position;
use crate::statements::{is_nominal_type, is_owned_callable};
use crate::tuples::tuple_has_owners;

/// Give each slot that a loop of the closure polls the storage that a function's loop gives it, so a comprehension in a
/// closure iterates as one in a function does.
pub(crate) fn lay_out_cursors(lifted: &mut Builder, statements: &[Statement]) -> Result<(), String> {
    let storage = FrameStorage::of_closure(statements);
    lifted
        .lazy_ranges
        .extend(storage.lazy_ranges.iter().map(|slot| slot + lifted.local_offset));
    for &slot in &storage.polls {
        let local = slot + lifted.local_offset;
        let declared = &mut lifted.locals[table_position(local)].ty;
        *declared = storage.cursor(slot, declared.clone())?;
        lifted.iteration_locals.insert(local);
    }
    Ok(())
}

/// Whether a closure's frame owns an input of this storage, and so ends it.
fn owned_input(storage: &PlanType) -> bool {
    *storage == PlanType::String
        || is_nominal_type(storage)
        || is_owned_collection(storage)
        || is_owned_callable(storage)
        || tuple_has_owners(storage)
        || matches!(storage, PlanType::ZipIterator(..) | PlanType::Generator(..))
}

/// Bind a closure input in the lifted frame using its exact storage. Callable owners move like other owned values,
/// while borrowed callable inputs retain the supplied loan. A closure that keeps an input its callable type lends
/// copies that input once, as a named function's forwarder does.
pub(crate) fn bind_closure_input(
    lifted: &mut Builder,
    destination: i64,
    argument: i64,
    ty: &PlanType,
    storage: &PlanType,
    span: &SourceSpan,
) -> Result<(), String> {
    if storage != ty {
        // A settled shared input lends a scalar, as `find` lends the item it returns after its predicate; the body
        // reads its own copy, as a named function's adapter copies it.
        let lent = read_place(plan_place(argument, span), false, span);
        let value = match copied_native_scalar_referent(&lent, ty, storage, span)? {
            Some(value) => value,
            None if reference_contract(ty).is_ok_and(|(referent, writable)| referent == *storage && !writable) => {
                materialize_input(lifted, plan_place(argument, span), ty, storage, span)?
            }
            None => return Err("invalid Body IR closure argument type".into()),
        };
        lifted.locals[table_position(destination)].ty = storage.clone();
        let operation = RvalueKind::Use(value);
        track_rvalue_moves(lifted, &operation);
        lifted.emit(plan_assign(plan_place(destination, span), operation, span));
        if owned_input(storage) {
            lifted.owned.push(destination);
        }
        return Ok(());
    }
    lifted.locals[table_position(destination)].ty = storage.clone();
    // Text and an owned collection, model, enum or carrier input move into the local the body reads, which then owns
    // them; an exclusive borrow moves in too, and every other input is a copy or a shared view.
    let owned = owned_input(ty);
    let value = read_place(
        plan_place(argument, span),
        owned || is_exclusive_borrow(ty) || exclusive_capture(ty),
        span,
    );
    lifted.emit(plan_assign(plan_place(destination, span), RvalueKind::Use(value), span));
    if owned {
        lifted.owned.push(destination);
    }
    Ok(())
}
