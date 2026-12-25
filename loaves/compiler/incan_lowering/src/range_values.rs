//! A builtin range stored as its bounds: the producer validates and keeps them, a copy copies them, and each loop or
//! generator expression over the stored range starts its own cursor from them.

use incan_mir_plan_native::{
    Constant, ListLeaf, Operand, Place, PlanType, Projection, RvalueKind, SourceSpan, assign as plan_assign,
    place as plan_place, range_field_types,
};
use incan_semantics_core::body_ir::{Operand as SourceOperand, Place as SourcePlace, Rvalue};

use crate::frame::{Builder, drop_owned, literal, place_type, read_place, temporary};
use crate::frame_runtime::FrameRuntimeCall;
use crate::plan_indices::plan_index;

/// The cursor a loop or generator expression polls over a stored range.
const CURSOR: PlanType = PlanType::Generator(ListLeaf::Int, 0);

/// The stored range slot that a whole source place names, if frame storage selected it.
fn stored_slot(builder: &Builder, place: &SourcePlace) -> Option<i64> {
    let local = place.projection.is_empty().then(|| place.local_id()).flatten()?;
    let slot = builder.plan_local(local);
    builder.range_values.contains(&slot).then_some(slot)
}

/// The destination of a range call when frame storage keeps that range as its bounds.
pub(crate) fn stored_destination(
    builder: &Builder,
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<Option<Place>, String> {
    Ok(destination
        .as_ref()
        .and_then(|place| stored_slot(builder, place))
        .map(|slot| plan_place(slot, span)))
}

/// Validate the bounds now, as the list form would when it is built, and keep them with an exclusive end.
pub(crate) fn store_bounds(
    builder: &mut Builder,
    bounds: Vec<Operand>,
    stored: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let checked = temporary(builder, PlanType::Unit, span);
    FrameRuntimeCall::ValidateRange.emit(builder, bounds.clone(), checked, span)?;
    let mut fields = bounds;
    fields.push(literal(Constant::Bool(false), span));
    builder.emit(plan_assign(stored, RvalueKind::Range(fields), span));
    Ok(())
}

/// Lower a whole copy that reads a stored range: into another stored range it copies the bounds, and into a cursor
/// it starts a fresh one. Returns whether the copy was such a read.
pub(crate) fn copy(
    builder: &mut Builder,
    destination: &SourcePlace,
    value: &Rvalue,
    span: &SourceSpan,
) -> Result<bool, String> {
    let Rvalue::Use(SourceOperand::Place(read)) = value else {
        return Ok(false);
    };
    let Some(source) = stored_slot(builder, &read.place) else {
        return Ok(false);
    };
    let Some(local) = destination
        .projection
        .is_empty()
        .then(|| destination.local_id())
        .flatten()
    else {
        return Err("invalid Body IR projected copy of a stored range".into());
    };
    let target = plan_place(builder.plan_local(local), span);
    match place_type(&builder.locals, &target) {
        PlanType::RangeValue => {
            let bounds = read_place(plan_place(source, span), false, span);
            builder.emit(plan_assign(target, RvalueKind::Use(bounds), span));
        }
        ty if ty == CURSOR => {
            // The cursor of an earlier pass of an enclosing loop ends before this pass starts its own.
            drop_owned(builder, target.local, span);
            start_cursor(builder, source, target.clone(), span)?;
        }
        _ => return Err("invalid Body IR copy of a stored range outside a range or its cursor".into()),
    }
    Ok(true)
}

/// A fresh cursor over a stored range that a generator expression reads as its source.
pub(crate) fn generator_source(
    builder: &mut Builder,
    source: &SourceOperand,
    span: &SourceSpan,
) -> Result<Option<Operand>, String> {
    let SourceOperand::Place(read) = source else {
        return Ok(None);
    };
    match stored_slot(builder, &read.place) {
        Some(stored) => clause_source(builder, stored, span),
        None => Ok(None),
    }
}

/// A fresh cursor over the slot of a generator clause's source, when that slot stores a range.
pub(crate) fn clause_source(builder: &mut Builder, slot: i64, span: &SourceSpan) -> Result<Option<Operand>, String> {
    if !builder.range_values.contains(&slot) {
        return Ok(None);
    }
    let cursor = temporary(builder, CURSOR, span);
    start_cursor(builder, slot, cursor.clone(), span)?;
    Ok(Some(read_place(cursor, true, span)))
}

/// Construct an owned cursor in `cursor` from the start, end and step of the stored range in `stored`.
fn start_cursor(builder: &mut Builder, stored: i64, cursor: Place, span: &SourceSpan) -> Result<(), String> {
    let types = range_field_types();
    let bounds = (0..3)
        .map(|slot| {
            let mut field = plan_place(stored, span);
            field.projection = Projection::Field(plan_index(slot), types[slot].clone());
            read_place(field, false, span)
        })
        .collect();
    FrameRuntimeCall::ConstructRange.emit(builder, bounds, cursor.clone(), span)?;
    builder.owned.push(cursor.local);
    Ok(())
}
