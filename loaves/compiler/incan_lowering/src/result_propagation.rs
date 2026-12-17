//! Lower the selected error route of `?` independently of the success payload.

use incan_mir_plan_native::{
    Operand, Place, PlanType, RvalueKind, SourceSpan, TerminatorKind, assign as plan_assign, place as plan_place,
};
use incan_semantics_core::{IncanType, body_ir::TryErrorRouting};

use crate::carrier_operands::boundary_plan_operand;
use crate::enums::enum_owner;
use crate::formatting::display_plan_value;
use crate::frame::{
    Builder, drop_all_owned, forget_owned, place_type, read_place, track_rvalue_moves, variant_payload_place,
};
use crate::layout_types::native_source_type;
use crate::options::{result_layout, variant_condition};
use crate::type_parameters::substitute;
use crate::unions::union_slot;

/// A validated mapping between concrete storage slots. A single source case is already stored as its payload.
struct NativeWidening {
    destination_owner: i64,
    destination_type: PlanType,
    members: Vec<NativeMember>,
}

/// One original failure moves between carriers with its full concrete storage.
struct NativeMember {
    source_slot: Option<i64>,
    destination_slot: i64,
    ty: PlanType,
}

/// Take the active checked Result payload. On failure, a witnessed remap moves the original error into the wider
/// carrier. The successful payload still follows the ordinary destination conversion and ownership rules.
pub fn propagate_result(
    builder: &mut Builder,
    source: Place,
    destination: Place,
    routing: Option<&TryErrorRouting>,
    span: &SourceSpan,
) -> Result<(), String> {
    let (_, input) = result_layout(builder, &place_type(&builder.locals, &source))?;
    let output_type = builder.locals[0].ty.clone();
    let (output_owner, output) = result_layout(builder, &output_type)?;
    let input_error = &input.variants[1].fields[0];
    let output_error = &output.variants[1].fields[0];
    let widening = native_widening(builder, routing, input_error, output_error)?;
    let owns_text = *input_error == PlanType::FrozenStr && *output_error == PlanType::String;
    if input_error != output_error && !owns_text && widening.is_none() {
        return Err("unsupported Body IR TryPropagate error conversion without retained conversion target".into());
    }
    let failure = builder.new_block(span);
    let success = builder.new_block(span);
    let condition = variant_condition(builder, &source, 0, span);
    builder.finish(TerminatorKind::SwitchBool(condition, failure, success), span);
    // Both edges move the active payload. Neither drops the emptied carrier.
    forget_owned(builder, source.local);
    let owners = builder.owned.clone();
    builder.select(failure);
    let error = variant_payload_place(&source, 1, 0, input_error.clone(), span)?;
    let propagated = if let Some(widening) = widening {
        read_place(emit_widening(builder, &error, &widening, span)?, true, span)
    } else if owns_text {
        let text = display_plan_value(builder, read_place(error, false, span), span, false)?;
        read_place(text, true, span)
    } else {
        read_place(error, true, span)
    };
    return_failure(builder, output_owner, propagated, span);
    builder.select(success);
    builder.owned = owners;
    let value_type = input.variants[0].fields[0].clone();
    let value = variant_payload_place(&source, 0, 0, value_type.clone(), span)?;
    let local = destination.local;
    let destination_type = place_type(&builder.locals, &destination);
    let mut kept = read_place(value, true, span);
    if value_type != destination_type {
        kept = boundary_plan_operand(builder, kept, &destination_type, span)?;
        track_rvalue_moves(builder, &RvalueKind::Use(kept.clone()));
    }
    builder.emit(plan_assign(destination, RvalueKind::Use(kept), span));
    if matches!(
        destination_type,
        PlanType::ValidationError | PlanType::String | PlanType::Enum(..) | PlanType::Model(..) | PlanType::List(..)
    ) {
        builder.owned.push(local);
    }
    Ok(())
}

/// Validate the checked identities and map them to concrete native slots. Semantic ordinals never authorize a native
/// projection by themselves because semantic member order and native storage order are independent.
fn native_widening(
    builder: &Builder,
    routing: Option<&TryErrorRouting>,
    input_error: &PlanType,
    output_error: &PlanType,
) -> Result<Option<NativeWidening>, String> {
    let Some(TryErrorRouting::ClosedSetWidening {
        source_error_type,
        destination_error_type,
        destination_members,
    }) = routing
    else {
        return Ok(None);
    };
    if !TryErrorRouting::valid_closed_set_widening(source_error_type, destination_error_type, destination_members)
        || error_storage(builder, source_error_type)? != *input_error
        || error_storage(builder, destination_error_type)? != *output_error
    {
        return Err("invalid Body IR TryPropagate closed error-set widening witness".into());
    }
    let destination_owner = enum_owner(output_error)?;
    let source_owner = source_error_type
        .is_union()
        .then(|| enum_owner(input_error))
        .transpose()?;
    let mut members = Vec::new();
    for member in TryErrorRouting::closed_members(source_error_type) {
        let ty = error_storage(builder, member)?;
        let slot = |owner| union_slot(&builder.unions, owner, &ty, &builder.intrinsics);
        let source_slot = source_owner.map(slot).transpose()?;
        if members
            .iter()
            .any(|entry: &NativeMember| entry.source_slot == source_slot)
        {
            return Err("invalid Body IR TryPropagate source cases share native storage".into());
        }
        members.push(NativeMember {
            source_slot,
            destination_slot: slot(destination_owner)?,
            ty,
        });
    }
    Ok(Some(NativeWidening {
        destination_owner,
        destination_type: output_error.clone(),
        members,
    }))
}

/// Close a witness type using the consuming frame's checked type arguments before selecting its native declaration.
fn error_storage(builder: &Builder, ty: &IncanType) -> Result<PlanType, String> {
    let ty = substitute(ty, &builder.type_parameters, &builder.type_arguments)?;
    native_source_type(
        builder.constructors(),
        builder.nominals(),
        builder.enums(),
        &builder.unions,
        &ty,
        &builder.intrinsics,
        "",
    )
}

/// Move the active error into a single destination carrier. All alternatives join before retiring other owners,
/// so a function with many error cases still emits only one error return and cleanup sequence.
fn emit_widening(
    builder: &mut Builder,
    error: &Place,
    widening: &NativeWidening,
    span: &SourceSpan,
) -> Result<Place, String> {
    let output = crate::frame::temporary(builder, widening.destination_type.clone(), span);
    let joined = builder.new_block(span);
    for member in &widening.members {
        let (payload, next) = if let Some(slot) = member.source_slot {
            let matched = builder.new_block(span);
            let next = builder.new_block(span);
            let condition = variant_condition(builder, error, slot, span);
            builder.finish(TerminatorKind::SwitchBool(condition, next, matched), span);
            builder.select(matched);
            (
                variant_payload_place(error, slot, 0, member.ty.clone(), span)?,
                Some(next),
            )
        } else {
            (error.clone(), None)
        };
        builder.emit(plan_assign(
            output.clone(),
            RvalueKind::Enum(
                widening.destination_owner,
                member.destination_slot,
                vec![read_place(payload, true, span)],
            ),
            span,
        ));
        builder.finish(TerminatorKind::Goto(joined), span);
        if let Some(next) = next {
            builder.select(next);
        } else {
            builder.select(joined);
            return Ok(output);
        }
    }
    builder.finish(TerminatorKind::Unreachable, span);
    builder.select(joined);
    Ok(output)
}

/// Return the already moved failure in the enclosing concrete Result and release every other live owner.
fn return_failure(builder: &mut Builder, owner: i64, payload: Operand, span: &SourceSpan) {
    builder.emit(plan_assign(
        plan_place(0, span),
        RvalueKind::Enum(owner, 1, vec![payload]),
        span,
    ));
    drop_all_owned(builder, span);
    builder.finish(TerminatorKind::Return, span);
}
