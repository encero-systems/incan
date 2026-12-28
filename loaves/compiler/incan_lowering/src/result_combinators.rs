//! Result's builtin combinators, lowered as one branch on the receiver's active variant.
//!
//! `map`, `and_then` and `inspect` call their callback on the `Ok` payload, and `map_err`, `or_else` and `inspect_err`
//! on the `Err` payload. The callback is a function item, a function pointer, a closure, or a model whose own
//! `__call__` method makes it callable. The other variant passes through unchanged, as the standard library's own
//! bodies do.

use incan_lang::lang::surface::result_methods::ResultMethodId;
use incan_mir_plan_native::{
    CalleeKind, Carrier, EnumDeclaration, Operand, Place, PlanType, Projection, RvalueKind, SourceSpan, TerminatorKind,
    assign as plan_assign, place as plan_place,
};
use incan_semantics_core::body_ir::{
    ArgumentElement, BodyIrModule, Operand as SourceOperand, OwnershipFact, Place as SourcePlace,
};

use crate::callable_calls::lower_callable_result;
use crate::callable_values::{call_closure, call_closure_once};
use crate::carrier_operands::boundary_plan_operand;
use crate::checked_values::scalar_place;
use crate::classes::{frame_type, function_name, parameter_local_index};
use crate::closures::callable_signature;
use crate::explicit_arguments::reference_contract;
use crate::frame::{
    Builder, dereferenced_place, drop_owned, forget_owned, place_type, read_place, temporary, track_rvalue_moves,
    value_type,
};
use crate::layout_types::{native_source_type, shared_receiver_type};
use crate::options::{
    assign_carrier, carrier_layout, carrier_payload_place, carrier_payload_value, replace_owned_destination,
    variant_condition,
};
use crate::plan_indices::table_position;
use crate::static_observations::borrow_observed_place;
use crate::trait_links::contains;

/// What a combinator does with the selected payload's callback result.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    /// The callback's result becomes that variant's new payload.
    Wrap,
    /// The callback's result is the whole new Result.
    Chain,
    /// The callback only sees the payload and the receiver is returned unchanged.
    Observe,
}

/// What one builtin Result combinator does.
///
/// `slot` is the variant whose payload the callback receives: zero for `Ok`, one for `Err`.
#[derive(Clone, Copy)]
pub struct Combinator {
    pub slot: i64,
    pub effect: Effect,
}

/// Select one checker-authenticated Result combinator.
pub fn result_combinator(method: ResultMethodId) -> Option<Combinator> {
    let (slot, effect) = match method {
        ResultMethodId::Map => (0, Effect::Wrap),
        ResultMethodId::MapErr => (1, Effect::Wrap),
        ResultMethodId::AndThen => (0, Effect::Chain),
        ResultMethodId::OrElse => (1, Effect::Chain),
        ResultMethodId::Inspect => (0, Effect::Observe),
        ResultMethodId::InspectErr => (1, Effect::Observe),
        _ => return None,
    };
    Some(Combinator { slot, effect })
}

/// Take the receiver, then branch on its active variant and call the callback on one side. A lent receiver keeps both
/// payloads where they are. A checked mixed local result lends the untouched component; an owned result materializes
/// its required snapshot. The callback reads its side in place when it only reads.
pub fn lower_result_combinator(
    module: &BodyIrModule,
    builder: &mut Builder,
    combinator: Combinator,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if arguments.len() != 2 {
        return Err("invalid Body IR Result combinator arity".into());
    }
    let lent = lent_receiver(builder, &arguments[0], span)?;
    let owned = lent.is_none();
    let source = match lent {
        Some(place) => place,
        None => owned_receiver(builder, &arguments[0], span)?,
    };
    let (_, input) = carrier_layout(builder, &place_type(&builder.locals, &source))?;
    if input.carrier != Carrier::Result {
        return Err("unsupported Body IR Result combinator on another carrier".into());
    }
    let (callback, release) = callback_place(builder, &arguments[1], span)?;
    let output = match destination {
        Some(place) => scalar_place(builder, place, span)?,
        None if combinator.effect == Effect::Observe => {
            let ty = place_type(&builder.locals, &source);
            temporary(builder, ty, span)
        }
        None => return Err("unsupported Body IR discarded Result combinator result".into()),
    };
    let selection = Selection {
        input: &input,
        source,
        owned,
        callback,
        output,
    };
    if combinator.effect == Effect::Observe {
        observe(module, builder, combinator.slot, selection, span)?;
    } else {
        transform(module, builder, combinator, selection, span)?;
    }
    if let Some(local) = release {
        drop_owned(builder, local, span);
    }
    Ok(())
}

/// The receiver's carrier layout and storage, the callback and the result's destination.
struct Selection<'a> {
    input: &'a EnumDeclaration,
    source: Place,
    /// `source` is this call's own temporary, whose payloads it moves out. Otherwise the receiver is lent.
    owned: bool,
    callback: Place,
    output: Place,
}

/// The carrier behind a receiver that is a shared reference, such as a lent loop item. Any other receiver is owned.
fn lent_receiver(
    builder: &mut Builder,
    argument: &ArgumentElement,
    span: &SourceSpan,
) -> Result<Option<Place>, String> {
    let Some(SourceOperand::Place(read)) = argument.as_one() else {
        return Ok(None);
    };
    let Some(local) = read.place.local_id().filter(|_| read.place.projection.is_empty()) else {
        return Ok(None);
    };
    let storage = plan_place(builder.plan_local(local), span);
    let ty = place_type(&builder.locals, &storage);
    if !matches!(ty, PlanType::EnumRef(..)) {
        return Ok(None);
    }
    let (referent, _) = reference_contract(&ty)?;
    dereferenced_place(&storage, referent, span).map(Some)
}

/// Hold the receiver in a fresh owned temporary.
///
/// A moved receiver is taken whole. A receiver the source reads again is cloned, so the original stays usable.
fn owned_receiver(builder: &mut Builder, argument: &ArgumentElement, span: &SourceSpan) -> Result<Place, String> {
    let read = match argument.as_one() {
        Some(SourceOperand::Place(read)) => read,
        Some(_) => return Err("unsupported Body IR Result combinator nonplace receiver".into()),
        None => return Err("unsupported Body IR Result combinator spread receiver".into()),
    };
    let place = scalar_place(builder, &read.place, span)?;
    let ty = place_type(&builder.locals, &place);
    let value = match read.fact {
        OwnershipFact::Move => {
            if place.projection != Projection::Whole {
                return Err("unsupported Body IR partial Result combinator receiver move".into());
            }
            read_place(place, true, span)
        }
        OwnershipFact::Clone | OwnershipFact::Borrow => carrier_payload_value(builder, place, span)?,
        _ => return Err("unsupported Body IR Result combinator receiver ownership".into()),
    };
    let source = temporary(builder, ty, span);
    track_rvalue_moves(builder, &RvalueKind::Use(value.clone()));
    builder.emit(plan_assign(source.clone(), RvalueKind::Use(value), span));
    builder.owned.push(source.local);
    Ok(source)
}

/// Locate the callback and identify a local borrowing environment whose checked last use releases only storage.
fn callback_place(
    builder: &mut Builder,
    argument: &ArgumentElement,
    span: &SourceSpan,
) -> Result<(Place, Option<i64>), String> {
    match argument.as_one() {
        Some(SourceOperand::Place(read)) => {
            if read.fact == OwnershipFact::Unknown || read.fact == OwnershipFact::MutBorrow {
                return Err("unsupported Body IR Result combinator callback ownership".into());
            }
            let place = scalar_place(builder, &read.place, span)?;
            let local = place.local;
            let release = read.last_use
                && place.projection == Projection::Whole
                && local > builder.parameter_count
                && builder.closure_releases_only_storage(local);
            Ok((place, release.then_some(local)))
        }
        Some(_) => Err("unsupported Body IR Result combinator nonplace callback".into()),
        None => Err("unsupported Body IR Result combinator spread callback".into()),
    }
}

/// Call the callback with the selected payload, then return the receiver unchanged.
///
/// Legacy hands the callback a borrow of the payload. A callback cannot change or keep its parameter, so one that takes
/// its parameter by value observes a copy identically. Returning an owned carrier from a mixed local layout
/// materializes its lent component at that existing typed boundary.
fn observe(
    module: &BodyIrModule,
    builder: &mut Builder,
    slot: i64,
    selection: Selection<'_>,
    span: &SourceSpan,
) -> Result<(), String> {
    let Selection {
        input,
        source,
        owned,
        callback,
        output,
    } = selection;
    let payload_type = input.variants[table_position(slot)].fields[0].clone();
    let selected = builder.new_block(span);
    let join = builder.new_block(span);
    let owners = builder.owned.clone();
    let skipped = if consuming_callback(builder, &callback) {
        builder.new_block(span)
    } else {
        join
    };
    let condition = variant_condition(builder, &source, slot, span);
    builder.finish(TerminatorKind::SwitchBool(condition, skipped, selected), span);
    let retained = if skipped != join {
        builder.select(skipped);
        drop_owned(builder, callback.local, span);
        builder.finish(TerminatorKind::Goto(join), span);
        builder.owned.clone()
    } else {
        owners.clone()
    };
    builder.select(selected);
    builder.owned = owners;
    let argument = Payload {
        place: carrier_payload_place(&source, slot, payload_type.clone(), span)?,
        moves: false,
    };
    let unit = temporary(builder, PlanType::Unit, span);
    let call = Callback {
        callback,
        argument,
        payload: payload_type,
        output: unit,
        result: PlanType::Unit,
    };
    call_callback(module, builder, call, span)?;
    builder.finish(TerminatorKind::Goto(join), span);
    builder.select(join);
    builder.owned = retained;
    let kept = if owned {
        forget_owned(builder, source.local);
        read_place(source, true, span)
    } else {
        carrier_payload_value(builder, source, span)?
    };
    let target = place_type(&builder.locals, &output);
    let kept = boundary_plan_operand(builder, kept, &target, span)?;
    track_rvalue_moves(builder, &RvalueKind::Use(kept.clone()));
    replace_owned_destination(builder, output, RvalueKind::Use(kept), span);
    Ok(())
}

/// Hand on the active payload of the receiver: the selected side goes to the callback, the other side is rewrapped.
/// Both move out of an owned receiver, and a lent one keeps them.
///
/// `Wrap` rewraps the callback's result in the selected variant; `Chain` returns the callback's Result as it is. The
/// untouched payload crosses its checked source boundary, so native borrowed text becomes owned text when required.
fn transform(
    module: &BodyIrModule,
    builder: &mut Builder,
    combinator: Combinator,
    selection: Selection<'_>,
    span: &SourceSpan,
) -> Result<(), String> {
    let Selection {
        input,
        source,
        owned,
        callback,
        output,
    } = selection;
    let slot = combinator.slot;
    let output_type = place_type(&builder.locals, &output);
    let (owner, result) = carrier_layout(builder, &output_type)?;
    if result.carrier != Carrier::Result {
        return Err("unsupported Body IR Result combinator output carrier".into());
    }
    let payload_type = input.variants[table_position(slot)].fields[0].clone();
    let callback_result = if combinator.effect == Effect::Wrap {
        result.variants[table_position(slot)].fields[0].clone()
    } else {
        output_type
    };
    let selected = builder.new_block(span);
    let other = builder.new_block(span);
    let join = builder.new_block(span);
    let condition = variant_condition(builder, &source, slot, span);
    builder.finish(TerminatorKind::SwitchBool(condition, other, selected), span);
    if owned {
        // The carrier has one active payload. Both edges move it, so neither drops the emptied carrier.
        forget_owned(builder, source.local);
    }
    let owners = builder.owned.clone();
    builder.select(other);
    let kept_slot = 1 - slot;
    let kept_type = input.variants[table_position(kept_slot)].fields[0].clone();
    let kept = carrier_payload_place(&source, kept_slot, kept_type, span)?;
    let kept_target = result.variants[table_position(kept_slot)].fields[0].clone();
    let kept = if !owned && shared_receiver_type(place_type(&builder.locals, &kept)).is_ok_and(|ty| ty == kept_target) {
        borrow_observed_place(builder, kept, span)?
    } else if owned {
        read_place(kept, true, span)
    } else {
        carrier_payload_value(builder, kept, span)?
    };
    let converted = boundary_plan_operand(builder, kept, &kept_target, span)?;
    if value_type(builder, &converted)? != kept_target {
        return Err("unsupported Body IR Result combinator changing the untouched side".into());
    }
    assign_carrier(builder, output.clone(), owner, kept_slot, vec![converted], span);
    if consuming_callback(builder, &callback) {
        drop_owned(builder, callback.local, span);
    }
    let retained = builder.owned.clone();
    builder.finish(TerminatorKind::Goto(join), span);
    builder.select(selected);
    builder.owned = owners;
    let argument = Payload {
        place: carrier_payload_place(&source, slot, payload_type.clone(), span)?,
        moves: owned,
    };
    if combinator.effect == Effect::Wrap {
        let value = temporary(builder, callback_result.clone(), span);
        let call = Callback {
            callback,
            argument,
            payload: payload_type,
            output: value.clone(),
            result: callback_result,
        };
        call_callback(module, builder, call, span)?;
        assign_carrier(builder, output, owner, slot, vec![read_place(value, true, span)], span);
    } else {
        let call = Callback {
            callback,
            argument,
            payload: payload_type,
            output,
            result: callback_result,
        };
        call_callback(module, builder, call, span)?;
    }
    builder.finish(TerminatorKind::Goto(join), span);
    builder.select(join);
    builder.owned = retained;
    Ok(())
}

/// The payload a callback is called with, and whether the call takes it out of the receiver.
struct Payload {
    place: Place,
    moves: bool,
}

/// One callback call: the held callback, its argument with the payload's type, and where its result goes.
struct Callback {
    callback: Place,
    argument: Payload,
    payload: PlanType,
    output: Place,
    result: PlanType,
}

/// A consuming callback owns its environment through the combinator. The selected branch moves it into the call;
/// the other branch drops it before joining, so no path leaves an initialized owner for an already consumed value.
fn consuming_callback(builder: &Builder, callback: &Place) -> bool {
    matches!(
        place_type(&builder.locals, callback),
        PlanType::ClosureOnce(_) | PlanType::NativeClosureOnce(..) | PlanType::BorrowingClosureOnce(_)
    )
}

/// Call the held callback at its checked ABI, retaining an owned payload through an implicit shared view.
fn call_callback(
    module: &BodyIrModule,
    builder: &mut Builder,
    call: Callback,
    span: &SourceSpan,
) -> Result<(), String> {
    let ty = place_type(&builder.locals, &call.callback);
    if let PlanType::Model(index, _) = ty {
        return call_callable_model(module, builder, index, call, span);
    }
    let signature = callable_signature(&ty)?;
    if signature.len() != 2 || signature[1] != call.result {
        return Err("unsupported Body IR Result combinator callback signature".into());
    }
    let (prepared, held) = callback_argument(builder, call.argument, &call.payload, &signature[0], span)?;
    match ty {
        PlanType::ClosureOnce(_) | PlanType::NativeClosureOnce(..) | PlanType::BorrowingClosureOnce(_) => {
            call_closure_once(builder, call.callback, &signature, vec![prepared], call.output, span)?;
        }
        PlanType::Closure(_)
        | PlanType::ClosureRef(_)
        | PlanType::BorrowingClosure(_)
        | PlanType::BorrowingClosureRef(_) => {
            call_closure(builder, call.callback, &signature, vec![prepared], call.output, span)?;
        }
        _ => {
            let callee = CalleeKind::Value(read_place(call.callback, false, span));
            lower_callable_result(builder, callee, vec![prepared], call.output, call.result, span)?;
        }
    }
    drop_callback_argument(builder, held, span);
    Ok(())
}

/// Hand the payload to a parameter that takes it by value, or lend it to one that only reads it, keeping a payload that
/// left its receiver alive until the callback returns.
fn callback_argument(
    builder: &mut Builder,
    argument: Payload,
    payload: &PlanType,
    parameter: &PlanType,
    span: &SourceSpan,
) -> Result<(Operand, Option<i64>), String> {
    let Payload { place, moves } = argument;
    if parameter == payload {
        let value = if moves {
            read_place(place, true, span)
        } else {
            carrier_payload_value(builder, place, span)?
        };
        return Ok((value, None));
    }
    if !shared_receiver_type(payload.clone()).is_ok_and(|reference| reference == *parameter) {
        return Err("unsupported Body IR Result combinator callback signature".into());
    }
    if !moves {
        return Ok((borrow_observed_place(builder, place, span)?, None));
    }
    let held = temporary(builder, payload.clone(), span);
    let local = held.local;
    replace_owned_destination(
        builder,
        held.clone(),
        RvalueKind::Use(read_place(place, true, span)),
        span,
    );
    Ok((borrow_observed_place(builder, held, span)?, Some(local)))
}

/// Release the consumed payload after the callback returns; its call's unwind cleanup retains the same owner.
fn drop_callback_argument(builder: &mut Builder, held: Option<i64>, span: &SourceSpan) {
    if let Some(local) = held {
        drop_owned(builder, local, span);
    }
}

/// Call a model's own `__call__` method on a shared borrow of the model, as legacy calls the callable object.
fn call_callable_model(
    module: &BodyIrModule,
    builder: &mut Builder,
    index: i64,
    call: Callback,
    span: &SourceSpan,
) -> Result<(), String> {
    let owner = builder.nominals()[table_position(index)].canonical.clone();
    let found: Vec<usize> = module
        .bodies
        .iter()
        .enumerate()
        .filter_map(|(position, body)| {
            let identity = body.canonical.as_ref()?;
            let owned = identity.origin == owner.origin && contains(&owner, identity);
            (owned && identity.declaration_name.as_str() == "__call__").then_some(position)
        })
        .collect();
    let [position] = found[..] else {
        return Err("unsupported Body IR Result combinator callback without one own __call__ method".into());
    };
    let body = &module.bodies[position];
    if !body.type_parameters.is_empty() || body.params.len() != 2 || body.params[1].mutable {
        return Err("unsupported Body IR Result combinator callback __call__ shape".into());
    }
    let receiver_type = frame_type(
        builder.constructors(),
        builder.nominals(),
        builder.enums(),
        &body.locals[0],
        &builder.intrinsics,
        "",
    )?;
    let PlanType::ModelRef(..) = receiver_type else {
        return Err("unsupported Body IR Result combinator callback __call__ receiver".into());
    };
    let parameter = frame_type(
        builder.constructors(),
        builder.nominals(),
        builder.enums(),
        &body.locals[parameter_local_index(body, 1)],
        &builder.intrinsics,
        "",
    )?;
    let returned = native_source_type(
        builder.constructors(),
        builder.nominals(),
        builder.enums(),
        &builder.unions,
        &body.return_type,
        &builder.intrinsics,
        "",
    )?;
    if returned != call.result {
        return Err("unsupported Body IR Result combinator callback signature".into());
    }
    let (prepared, held) = callback_argument(builder, call.argument, &call.payload, &parameter, span)?;
    let reference = temporary(builder, receiver_type, span);
    builder.emit(plan_assign(reference.clone(), RvalueKind::Borrow(call.callback), span));
    let operands = vec![read_place(reference, true, span), prepared];
    let callee = CalleeKind::Planned(function_name(module, body));
    lower_callable_result(builder, callee, operands, call.output, call.result, span)?;
    drop_callback_argument(builder, held, span);
    Ok(())
}
