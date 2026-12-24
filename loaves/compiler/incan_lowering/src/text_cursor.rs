//! Iterate borrowed text one Unicode scalar at a time: the loop keeps a byte cursor into the text it borrows and draws
//! each scalar only when it reaches it, so no item list is built before the first iteration.

use incan_mir_plan_native::{
    BinaryOp, Constant, ExternalFunction, Place, PlanType, Projection, RvalueKind, SourceSpan, TerminatorKind,
    assign as plan_assign, place as plan_place,
};
use incan_semantics_core::body_ir::Rvalue;

use crate::frame::{Builder, drop_owned, exhaust_loop, literal, read_place, temporary};
use crate::frame_runtime::FrameRuntimeCall;
use crate::list_iteration::borrow_iteration_item;
use crate::operand_borrows::borrow_text_operand;
use crate::plan_indices::table_position;
use crate::statements::drop_loop_owners;

/// The two runtime calls a text cursor's poll makes, declared and emitted from the same selection.
pub(crate) fn text_cursor_declarations(span: &SourceSpan) -> [ExternalFunction; 2] {
    [FrameRuntimeCall::TextScalarWidth, FrameRuntimeCall::TextScalarAt].map(|call| call.declare(span))
}

/// Lend the iterated text to the checked iterator slot for the whole loop and start its byte cursor at 0.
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
    builder.locals[table_position(target.local)].ty = PlanType::StringRef;
    let local = target.local;
    builder.emit(plan_assign(target, RvalueKind::Use(reference), span));
    let cursor = temporary(builder, PlanType::Int, span);
    builder.emit(plan_assign(
        cursor.clone(),
        RvalueKind::Use(literal(Constant::Int(0), span)),
        span,
    ));
    builder.iterators.push((local, cursor.local));
    Ok(())
}

/// Poll a text cursor: leave the loop once no scalar remains, otherwise bind the scalar at the cursor as the owned
/// item and advance the cursor past it.
pub fn text_next(builder: &mut Builder, receiver: Place, target: Place, span: &SourceSpan) -> Result<(), String> {
    if builder.locals[table_position(target.local)].ty != PlanType::String {
        return Err("unsupported Body IR text iteration item carrier".into());
    }
    let cursor = builder
        .iterators
        .iter()
        .rev()
        .find(|(iterator, _)| *iterator == receiver.local)
        .map(|(_, cursor)| plan_place(*cursor, span))
        .ok_or("unsupported Body IR text iterator without a cursor")?;
    let [width_call, item_call] = text_cursor_declarations(span);
    let width = temporary(builder, PlanType::Int, span);
    let arguments = vec![
        read_place(receiver.clone(), false, span),
        read_place(cursor.clone(), false, span),
    ];
    builder
        .claim_declared(width_call, span)?
        .emit(builder, arguments.clone(), width.clone(), span)?;
    let available = temporary(builder, PlanType::Bool, span);
    builder.emit(plan_assign(
        available.clone(),
        RvalueKind::Binary(
            BinaryOp::Less,
            literal(Constant::Int(0), span),
            read_place(width.clone(), false, span),
        ),
        span,
    ));
    let selected = builder.new_block(span);
    let exhausted = builder.new_block(span);
    // The item block resumes from the owners live before the exhausted branch releases the loop's owners.
    let owners = builder.owned.clone();
    builder.finish(
        TerminatorKind::SwitchBool(read_place(available, false, span), exhausted, selected),
        span,
    );
    builder.select(exhausted);
    drop_loop_owners(builder, span)?;
    exhaust_loop(builder, span);
    builder.select(selected);
    builder.owned = owners;
    drop_owned(builder, target.local, span);
    borrow_iteration_item(builder, target.local);
    builder
        .claim_declared(item_call, span)?
        .emit(builder, arguments, target, span)?;
    advance(builder, cursor, width, span);
    Ok(())
}

/// Move the cursor past the drawn scalar. The sum cannot overflow: it is bounded by the text's byte length.
fn advance(builder: &mut Builder, cursor: Place, width: Place, span: &SourceSpan) {
    let sum = temporary(builder, PlanType::CheckedInt, span);
    builder.emit(plan_assign(
        sum.clone(),
        RvalueKind::Binary(
            BinaryOp::Add,
            read_place(cursor.clone(), false, span),
            read_place(width, false, span),
        ),
        span,
    ));
    let value = Place {
        local: sum.local,
        projection: Projection::Value,
        span: span.clone(),
    };
    builder.emit(plan_assign(
        cursor,
        RvalueKind::Use(read_place(value, false, span)),
        span,
    ));
}
