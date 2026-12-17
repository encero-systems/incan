//! Calls through a held function item, pointer or closure, directly or through a standard callable bound.

use incan_mir_plan_native::{
    CalleeKind, Constant, Function, Operand, Place, PlanType, RvalueKind, SourceSpan, TerminatorKind,
    assign as plan_assign,
};
use incan_semantics_core::body_ir::{
    ArgumentBinding, ArgumentElement, BodyIrModule, LocalCallableTarget, MethodTarget, Operand as SourceOperand,
    OwnershipFact, Place as SourcePlace, PlaceOperand,
};

use crate::call_arguments::{SlotPolicy, has_defaulted_slots, ordered_slot_operands};
use crate::callable_calls::lower_callable_result;
use crate::checked_values::{partial_flags, place_read, scalar_place};
use crate::closure_lifting::synthesize;
use crate::closures::{
    borrowed_callable_forwarder, callable_copy_type, callable_signature, closure_arguments, closure_constructor,
    pointer_forwarder,
};
use crate::computed_statics::unit_operand;
use crate::frame::{
    Builder, drop_owned, external_call, forget_owned, literal, place_type, read_place, retain_invocation_loan,
    temporary, terminate_call, track_rvalue_moves, value_type,
};
use crate::function_items::item_default_arguments;
use crate::list_methods::call_destination;
use crate::list_values::value_operand;
use crate::method_calls::{is_std_primitives_method, nominal_owner};
use crate::partial_callables::partial_call_operands;
use crate::plan_indices::table_position;
use crate::text_plan::owned_literal;
use sha2::{Digest, Sha256};

// The unit-keyed static cells that record a function name registration; the native adapter supplies the unit.
const READ_REGISTRATION: &str = "incan_native_runtime::read_static_bool_in_unit";
const WRITE_REGISTRATION: &str = "incan_native_runtime::write_static_bool_in_unit";

/// Call an admitted function item or pointer; closure environments retain a distinct named refusal.
pub fn lower_callable_value(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: &LocalCallableTarget,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if target.operand.place.projection.is_empty()
        && let Some(local) = target.operand.place.local_id()
        && let PlanType::Model(owner, _) = builder.locals[table_position(builder.plan_local(local))].ty
    {
        return call_retained_adopter(module, builder, target, owner, arguments, destination, span);
    }
    call_callable_place(
        module,
        builder,
        &target.operand,
        &target.binding,
        arguments,
        0,
        destination,
        span,
    )
}

/// Invoke a statically retained adopter through the exact method selected by its checked adoption.
fn call_retained_adopter(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: &LocalCallableTarget,
    owner: i64,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    let (method, signature, mutable) = crate::callable_methods::callable_methods(
        builder.constructors(),
        module,
        table_position(owner),
        &builder.intrinsics,
        &builder.unions,
    )?;
    let (result, inputs) = signature
        .split_last()
        .ok_or("missing retained callable adopter signature")?;
    let receiver = scalar_place(builder, &target.operand.place, span)?;
    let ty = place_type(&builder.locals, &receiver);
    let (receiver_type, borrow) = if mutable {
        (
            crate::layout_types::mutable_receiver_type(ty)?,
            RvalueKind::MutBorrow(receiver),
        )
    } else {
        (
            crate::layout_types::shared_receiver_type(ty)?,
            RvalueKind::Borrow(receiver),
        )
    };
    let reference = temporary(builder, receiver_type, span);
    builder.emit(plan_assign(reference.clone(), borrow, span));
    let mut operands = vec![read_place(reference, mutable, span)];
    operands.extend(ordered_slot_operands(
        builder,
        &target.binding,
        arguments,
        inputs,
        span,
        &SlotPolicy::default(),
    )?);
    let output = call_destination(builder, destination, result.clone(), span)?;
    lower_callable_result(
        builder,
        CalleeKind::Planned(method),
        operands,
        output,
        result.clone(),
        span,
    )
}

/// Call a function or closure received through a standard callable bound, as legacy calls its `Fn` value.
///
/// The checker selects the callable trait's `__call__` for `func(value)` on a type parameter bounded by it; a closed
/// instance holding a function item, pointer or closure calls that value with the remaining arguments. Any other
/// receiver, a nominal callable object included, keeps its ordinary method dispatch.
pub fn lower_callable_bound_call(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: &MethodTarget,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<bool, String> {
    if !is_std_primitives_method(target, "traits", "callable", "__call__") || arguments.is_empty() {
        return Ok(false);
    }
    let Some(SourceOperand::Place(read)) = arguments[0].as_one() else {
        return Ok(false);
    };
    let held = scalar_place(builder, &read.place, span)?;
    if callable_signature(&place_type(&builder.locals, &held)).is_err() {
        return Ok(false);
    }
    call_callable_place(module, builder, read, &target.binding, arguments, 1, destination, span)?;
    Ok(true)
}

/// Keep an owned nominal alive until its checked hook finishes, then let its caller discharge the ownership.
/// Function values and closure environments use their own checked move path.
pub fn consumed_nominal_callable(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: &MethodTarget,
    arguments: &[ArgumentElement],
    span: &SourceSpan,
) -> Result<Option<i64>, String> {
    let Some(SourceOperand::Place(read)) = arguments.first().and_then(ArgumentElement::as_one) else {
        return Ok(None);
    };
    if read.fact != OwnershipFact::Move || !read.last_use || target.callable_trait_owner().is_none() {
        return Ok(None);
    }
    let receiver = scalar_place(builder, &read.place, span)?;
    if nominal_owner(module, &place_type(&builder.locals, &receiver)).is_none() {
        return Ok(None);
    }
    if receiver.projection != incan_mir_plan_native::Projection::Whole || !builder.owned.contains(&receiver.local) {
        return Err("unsupported Body IR consuming nominal callable without whole owned storage".into());
    }
    Ok(Some(receiver.local))
}

/// Call the function item, pointer or closure a local holds, binding the arguments from position `first` on.
///
/// A direct call passes every argument; a call through a callable bound's method passes the receiver first.
#[allow(clippy::too_many_arguments)]
fn call_callable_place(
    module: &BodyIrModule,
    builder: &mut Builder,
    held: &PlaceOperand,
    binding: &ArgumentBinding,
    arguments: &[ArgumentElement],
    first: usize,
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    let indexed = crate::element_places::is_element_place(builder, &held.place)?;
    let callable = if indexed && held.fact == OwnershipFact::MutBorrow {
        let borrowed = crate::element_borrows::mutable_element_place(builder, &held.place, span)?;
        crate::scalar_reads::scalar_storage_place(&builder.locals, &builder.reference_values, borrowed)?
    } else {
        scalar_place(builder, &held.place, span)?
    };
    let signature = callable_signature(&place_type(&builder.locals, &callable))?;
    let Some(result) = signature.last().cloned() else {
        return Err("invalid Body IR callable signature without return type".into());
    };
    let operands = match partial_flags(builder, callable.local).map(<[bool]>::to_vec) {
        Some(flags) => {
            // A partial's supplied flags follow its written arguments, so it binds from the first argument only.
            if first != 0 {
                return Err("unsupported Body IR partial called through a callable bound".into());
            }
            partial_call_operands(builder, binding, arguments, &signature, &flags, span)?
        }
        None => {
            let parameters = &signature[..signature.len() - 1];
            if has_defaulted_slots(binding)
                && let PlanType::FunctionItem(item, _) = place_type(&builder.locals, &callable)
            {
                item_default_arguments(module, builder, &item, binding, &arguments[first..], parameters, span)?
            } else {
                let policy = SlotPolicy {
                    offset: first,
                    ..SlotPolicy::default()
                };
                ordered_slot_operands(builder, binding, arguments, parameters, span, &policy)?
            }
        }
    };
    let output = match destination {
        Some(place) => scalar_place(builder, place, span)?,
        None => temporary(builder, result.clone(), span),
    };
    match place_type(&builder.locals, &callable) {
        PlanType::ClosureOnce(_) => {
            if held.fact != OwnershipFact::Move || !held.last_use {
                return Err("unsupported Body IR consuming callable requires a moved last-use invocation".into());
            }
            return call_closure_once(builder, callable, &signature, operands, output, span);
        }
        PlanType::Closure(_) | PlanType::ClosureRef(_) | PlanType::BorrowingClosureRef(_) => {
            return call_closure(builder, callable, &signature, operands, output, span);
        }
        PlanType::BorrowingClosure(_) | PlanType::ExclusiveClosure(_) | PlanType::LendingClosure(_) => {
            let local = callable.local;
            call_closure(builder, callable, &signature, operands, output, span)?;
            if held.last_use
                && !crate::async_::is_future(&result)
                && local > builder.parameter_count
                && builder.closure_releases_only_storage(local)
            {
                drop_owned(builder, local, span);
            }
            return Ok(());
        }
        _ => {}
    }
    // An exclusive invocation permission also permits invoking a read-only function pointer or item.
    let fact = if held.fact == OwnershipFact::MutBorrow && callable_copy_type(&place_type(&builder.locals, &callable)) {
        OwnershipFact::Borrow
    } else {
        held.fact
    };
    let value = place_read(builder, &held.place, fact, span)?;
    lower_callable_result(builder, CalleeKind::Value(value), operands, output, result, span)
}

/// Transfer an owned callable environment once, preserving packed argument and result ownership.
fn call_closure_once(
    builder: &mut Builder,
    callable: Place,
    signature: &[PlanType],
    operands: Vec<Operand>,
    output: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let packed = packed_arguments(builder, signature, operands, span)?;
    forget_owned(builder, callable.local);
    lower_callable_result(
        builder,
        CalleeKind::CallClosureOnce(signature.to_vec()),
        vec![read_place(callable, true, span), read_place(packed, true, span)],
        output,
        signature[signature.len() - 1].clone(),
        span,
    )
}

/// Pack the call's inputs into one tuple and invoke the borrowed callable object.
pub fn call_closure(
    builder: &mut Builder,
    callable: Place,
    signature: &[PlanType],
    operands: Vec<Operand>,
    output: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let packed = packed_arguments(builder, signature, operands, span)?;
    let callee = match place_type(&builder.locals, &callable) {
        PlanType::BorrowingClosure(_) | PlanType::BorrowingClosureRef(_) => {
            CalleeKind::CallBorrowingClosure(signature.to_vec())
        }
        PlanType::ExclusiveClosure(_) | PlanType::ExclusiveClosureRef(_) => {
            CalleeKind::CallExclusiveClosure(signature.to_vec())
        }
        PlanType::LendingClosure(_) | PlanType::LendingClosureRef(_) => {
            CalleeKind::CallLendingClosure(signature.to_vec())
        }
        _ => CalleeKind::CallClosure(signature.to_vec()),
    };
    let receiver = callable_object(builder, callable, signature, span)?;
    lower_callable_result(
        builder,
        callee,
        vec![receiver, read_place(packed, true, span)],
        output,
        signature[signature.len() - 1].clone(),
        span,
    )
}

/// Pack a call's inputs into the callable's argument tuple, transferring each moved owner.
fn packed_arguments(
    builder: &mut Builder,
    signature: &[PlanType],
    operands: Vec<Operand>,
    span: &SourceSpan,
) -> Result<Place, String> {
    let elements = closure_arguments(signature)?;
    let packed = temporary(builder, PlanType::CallableArguments(elements), span);
    let tuple = RvalueKind::Tuple(operands);
    track_rvalue_moves(builder, &tuple);
    builder.emit(plan_assign(packed.clone(), tuple, span));
    Ok(packed)
}

/// Borrow an owned closure with its access, or copy a received shared callable view.
pub fn callable_object(
    builder: &mut Builder,
    callable: Place,
    signature: &[PlanType],
    span: &SourceSpan,
) -> Result<Operand, String> {
    let view_type = match place_type(&builder.locals, &callable) {
        PlanType::ClosureRef(_) | PlanType::BorrowingClosureRef(_) => return Ok(read_place(callable, false, span)),
        PlanType::ExclusiveClosureRef(_) | PlanType::LendingClosureRef(_) => {
            return Ok(read_place(callable, true, span));
        }
        PlanType::Closure(_) => PlanType::ClosureRef(signature.to_vec()),
        PlanType::BorrowingClosure(_) => PlanType::BorrowingClosureRef(signature.to_vec()),
        PlanType::ExclusiveClosure(_) => PlanType::ExclusiveClosureRef(signature.to_vec()),
        PlanType::LendingClosure(_) => PlanType::LendingClosureRef(signature.to_vec()),
        _ => return Err("unsupported Body IR callable without an object representation".into()),
    };
    let exclusive = matches!(
        &view_type,
        PlanType::ExclusiveClosureRef(_) | PlanType::LendingClosureRef(_)
    );
    let view = temporary(builder, view_type, span);
    builder.emit(plan_assign(view.clone(), RvalueKind::ClosureObject(callable), span));
    Ok(read_place(view, exclusive, span))
}

/// Register an authenticated named read before a decorator or ordinary argument can observe its name, once per
/// compiled unit and function: the unit's registration cell for `item` turns every later read, as in a loop, into one
/// cell lookup instead of two owned strings, the name table's lock and a scan of every registered name.
pub fn register_callable_item(
    builder: &mut Builder,
    value: Operand,
    item: &str,
    name: &str,
    span: &SourceSpan,
) -> Result<(), String> {
    let slot = registration_slot(&builder.module_identity, item);
    let registered = temporary(builder, PlanType::Bool, span);
    external_call(
        builder,
        READ_REGISTRATION,
        vec![PlanType::U64, PlanType::Int, PlanType::Bool],
        PlanType::Bool,
        vec![
            unit_operand(span),
            literal(Constant::Int(slot), span),
            literal(Constant::Bool(false), span),
        ],
        registered.clone(),
        span,
    );
    let register = builder.new_block(span);
    let after = builder.new_block(span);
    builder.finish(
        TerminatorKind::SwitchBool(read_place(registered, false, span), register, after),
        span,
    );
    builder.select(register);
    register_callable_name(builder, value, name, span)?;
    let marked = temporary(builder, PlanType::Unit, span);
    external_call(
        builder,
        WRITE_REGISTRATION,
        vec![PlanType::U64, PlanType::Int, PlanType::Bool],
        PlanType::Unit,
        vec![
            unit_operand(span),
            literal(Constant::Int(slot), span),
            literal(Constant::Bool(true), span),
        ],
        marked,
        span,
    );
    builder.finish(TerminatorKind::Goto(after), span);
    builder.select(after);
    Ok(())
}

/// The unit-local static slot that records whether a module's read of function `item` has registered its name.
/// Declared statics take slots from 0, so a registration takes a negative slot derived from the module and the frame
/// symbol, which names one function, overload or generic instance of the unit.
fn registration_slot(module: &str, item: &str) -> i64 {
    let digest = Sha256::new()
        .chain_update(module)
        .chain_update([0u8])
        .chain_update(item)
        .finalize();
    let mut leading = [0u8; 8];
    leading.copy_from_slice(&digest[..8]);
    -((u64::from_be_bytes(leading) >> 1) as i64) - 1
}

/// Record the declaration name of the function `value` points to in its module's name table.
fn register_callable_name(builder: &mut Builder, value: Operand, name: &str, span: &SourceSpan) -> Result<(), String> {
    let address = callable_address(builder, value, span)?;
    let module_identity = builder.module_identity.clone();
    let module = owned_literal(builder, &module_identity, span);
    let label = owned_literal(builder, name, span);
    forget_owned(builder, module.local);
    forget_owned(builder, label.local);
    let output = temporary(builder, PlanType::Unit, span);
    external_call(
        builder,
        "incan_native_runtime::register_callable_name",
        vec![PlanType::String, PlanType::USize, PlanType::String],
        PlanType::Unit,
        vec![read_place(module, true, span), address, read_place(label, true, span)],
        output,
        span,
    );
    Ok(())
}

/// Resolve a registered declaration name independently of the pointer's argument and result signature.
pub fn lower_callable_name(
    builder: &mut Builder,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if !builder.callable_name_dynamic_profile {
        return Err("unsupported Body IR callable-name lookup across registration modules".into());
    }
    let [argument] = arguments else {
        return Err("invalid Body IR callable-name operand count".into());
    };
    let Some(value) = argument.as_one() else {
        return Err("unsupported Body IR callable-name spread operand".into());
    };
    let callback = value_operand(builder, value, span)?;
    let address = callable_address(builder, callback, span)?;
    let module_identity = builder.module_identity.clone();
    let module = owned_literal(builder, &module_identity, span);
    forget_owned(builder, module.local);
    let output = call_destination(builder, destination, PlanType::String, span)?;
    external_call(
        builder,
        "incan_native_runtime::callable_name",
        vec![PlanType::String, PlanType::USize],
        PlanType::String,
        vec![read_place(module, true, span), address],
        output,
        span,
    );
    Ok(())
}

/// Expose the address of the exact checked pointer, reifying an item without replacing its signature.
fn callable_address(builder: &mut Builder, value: Operand, span: &SourceSpan) -> Result<Operand, String> {
    let pointer = match value_type(builder, &value)? {
        PlanType::FunctionItem(_, signature) => {
            let held = temporary(builder, PlanType::FunctionPointer(signature), span);
            builder.emit(plan_assign(held.clone(), RvalueKind::ReifyFunction(value), span));
            read_place(held, false, span)
        }
        PlanType::FunctionPointer(_) => value,
        _ => return Err("unsupported Body IR callable-name receiver without a retained function pointer".into()),
    };
    let address = temporary(builder, PlanType::USize, span);
    builder.emit(plan_assign(address.clone(), RvalueKind::FunctionAddress(pointer), span));
    Ok(read_place(address, false, span))
}

/// The receiving parameter's invocation ABI. A scoped async view retains its loan until its consumer unwinds.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CallableArgumentMode {
    Shared,
    AsyncShared,
    Exclusive,
    Lending,
}

/// Adapt a callable to the parameter's shared view or its exact call-owned envelope.
pub(crate) fn callable_argument(
    builder: &mut Builder,
    value: &SourceOperand,
    signature: &[PlanType],
    span: &SourceSpan,
    mode: CallableArgumentMode,
) -> Result<Operand, String> {
    let SourceOperand::Place(read) = value else {
        return Err("unsupported Body IR constant passed to a closure-holding parameter".into());
    };
    let place = scalar_place(builder, &read.place, span)?;
    if partial_flags(builder, place.local).is_some() {
        return Err("unsupported Body IR partial passed to a closure-holding parameter".into());
    }
    let source = place_type(&builder.locals, &place);
    if matches!(source, PlanType::Model(..)) {
        let value = value_operand(builder, value, span)?;
        let boxed = owned_callable_value(builder, value, signature, span)?;
        let incan_mir_plan_native::OperandKind::Move(owner) = boxed.kind else {
            return Err("invalid Body IR borrowed callable argument without an owned adapter".into());
        };
        return if mode != CallableArgumentMode::Shared {
            borrowed_callable_argument(builder, owner, signature, mode, span)
        } else {
            callable_object(builder, owner, signature, span)
        };
    }
    if mode == CallableArgumentMode::AsyncShared
        && matches!(&source, PlanType::BorrowingClosure(held) | PlanType::BorrowingClosureRef(held) if held == signature)
    {
        return callable_object(builder, place, signature, span);
    }
    let adapter = if let PlanType::FunctionItem(name, inputs_and_result) = &source {
        crate::callable_optionals::adapt_named_item(builder, name, inputs_and_result, signature, false, span)?
    } else {
        None
    };
    if adapter.is_none() && callable_signature(&source)? != signature {
        return Err("invalid Body IR callable argument signature".into());
    }
    if adapter.is_none()
        && mode == CallableArgumentMode::AsyncShared
        && signature.iter().any(crate::closures::borrowed_capture)
        && let PlanType::FunctionItem(name, _) = &source
        && !builder.externals.iter().any(|declaration| declaration.path == *name)
    {
        let storage = PlanType::BorrowingClosure(signature.to_vec());
        let owner = named_callable_environment(builder, name, signature, storage, span);
        return callable_object(builder, owner, signature, span);
    }
    let drop_after_call = read.last_use
        && read.place.projection.is_empty()
        && place.local > builder.parameter_count
        && builder.closure_releases_only_storage(place.local);
    let owner = match (adapter, source) {
        (Some(adapted), _) => {
            let incan_mir_plan_native::OperandKind::Move(owner) = adapted.kind else {
                return Err("invalid Body IR callable adapter without an owned environment".into());
            };
            owner
        }
        (None, PlanType::FunctionItem(..)) => {
            let pointer = temporary(builder, PlanType::FunctionPointer(signature.to_vec()), span);
            builder.emit(plan_assign(
                pointer.clone(),
                RvalueKind::ReifyFunction(read_place(place, false, span)),
                span,
            ));
            pointer_callable_owner(builder, pointer, signature, false, span)?
        }
        (None, PlanType::FunctionPointer(_)) => pointer_callable_owner(builder, place, signature, false, span)?,
        _ => place,
    };
    if mode != CallableArgumentMode::Shared {
        let local = owner.local;
        let envelope = borrowed_callable_argument(builder, owner, signature, mode, span)?;
        if drop_after_call && mode != CallableArgumentMode::AsyncShared {
            retain_invocation_loan(builder, local, &envelope);
        }
        return Ok(envelope);
    }
    callable_object(builder, owner, signature, span)
}

/// Own a forwarding environment so either a borrowed argument or a union payload retains the function value.
fn pointer_callable_owner(
    builder: &mut Builder,
    pointer: Place,
    signature: &[PlanType],
    exclusive: bool,
    span: &SourceSpan,
) -> Result<Place, String> {
    closure_arguments(signature)?;
    let name = format!("__incan_pointer_closure_{}_{}", builder.name, builder.synthesized.len());
    synthesize(builder, pointer_forwarder(&name, signature, span));
    let constructor = format!("{name}_new");
    let captures = [PlanType::FunctionPointer(signature.to_vec())];
    synthesize(
        builder,
        closure_constructor(
            &constructor,
            &name,
            &captures,
            signature,
            false,
            span,
            false,
            false,
            exclusive,
        ),
    );
    let boxed = temporary(builder, callable_storage(signature, exclusive), span);
    terminate_call(
        builder,
        CalleeKind::Planned(constructor),
        vec![read_place(pointer, false, span)],
        boxed.clone(),
        span,
    );
    builder.owned.push(boxed.local);
    Ok(boxed)
}

/// Move a call-owned envelope that lends the source callable for the callee's calls.
fn borrowed_callable_argument(
    builder: &mut Builder,
    callable: Place,
    signature: &[PlanType],
    mode: CallableArgumentMode,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let source = callable_object(builder, callable, signature, span)?;
    let capture = value_type(builder, &source)?;
    let name = format!(
        "__incan_borrowed_callable_{}_{}",
        builder.name,
        builder.synthesized.len()
    );
    synthesize(
        builder,
        borrowed_callable_forwarder(&name, signature, capture.clone(), span)?,
    );
    let constructor = format!("{name}_new");
    let mut environment = closure_constructor(
        &constructor,
        &name,
        &[capture],
        signature,
        false,
        span,
        false,
        false,
        mode != CallableArgumentMode::AsyncShared,
    );
    if mode == CallableArgumentMode::Lending {
        use_lending_storage(&mut environment, signature);
    }
    let boxed = temporary(builder, environment.return_type.clone(), span);
    synthesize(builder, environment);
    terminate_call(
        builder,
        CalleeKind::Planned(constructor),
        vec![source],
        boxed.clone(),
        span,
    );
    builder.owned.push(boxed.local);
    if mode == CallableArgumentMode::AsyncShared {
        return callable_object(builder, boxed, signature, span);
    }
    Ok(read_place(boxed, true, span))
}

/// Keep the same capture frame while selecting the call-only native object instead of a stored SDK view.
pub(crate) fn use_lending_storage(constructor: &mut Function, signature: &[PlanType]) {
    let view = PlanType::LendingClosure(signature.to_vec());
    constructor.locals[0].ty = view.clone();
    constructor.return_type = view;
}

/// Retain a function item's forwarding environment at any environment-owning value boundary.
pub fn owned_callable_value(
    builder: &mut Builder,
    value: Operand,
    signature: &[PlanType],
    span: &SourceSpan,
) -> Result<Operand, String> {
    callable_view_value(builder, value, signature, false, span)
}

/// Transfer a checked callable into an erased value with the destination's receiver and exact signature.
pub fn callable_view_value(
    builder: &mut Builder,
    value: Operand,
    signature: &[PlanType],
    exclusive: bool,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let source = value_type(builder, &value)?;
    let target = callable_storage(signature, exclusive);
    if source == target {
        return Ok(value);
    }
    if matches!(source, PlanType::Model(..)) {
        return boxed_callable_adopter(builder, value, source, target, span);
    }
    if exclusive && matches!(&source, PlanType::Closure(held) if held == signature) {
        return unsize_callable(builder, value, source, target, span);
    }
    let (value, source) = if matches!(&source, PlanType::FunctionItem(_, inputs) if inputs != signature) {
        let value = crate::slice_inputs::vector_input_item(
            builder,
            value,
            &PlanType::FunctionPointer(signature.to_vec()),
            span,
        )?;
        let source = value_type(builder, &value)?;
        (value, source)
    } else {
        (value, source)
    };
    if let PlanType::FunctionItem(name, inputs_and_result) = &source
        && let Some(adapted) =
            crate::callable_optionals::adapt_named_item(builder, name, inputs_and_result, signature, exclusive, span)?
    {
        return Ok(adapted);
    }
    if let PlanType::FunctionItem(name, inputs_and_result) = &source
        && inputs_and_result == signature
        && !builder.externals.iter().any(|declaration| declaration.path == *name)
    {
        let boxed = named_callable_environment(builder, name, signature, target, span);
        return Ok(read_place(boxed, true, span));
    }
    if !callable_copy_type(&source) || callable_signature(&source)? != signature {
        return Err(format!(
            "unsupported Body IR callable ownership conversion from {source:?} to {target:?}"
        ));
    }
    let pointer = temporary(builder, PlanType::FunctionPointer(signature.to_vec()), span);
    let operation = match source {
        PlanType::FunctionItem(..) => RvalueKind::ReifyFunction(value),
        _ => RvalueKind::Use(value),
    };
    builder.emit(plan_assign(pointer.clone(), operation, span));
    let boxed = pointer_callable_owner(builder, pointer, signature, exclusive, span)?;
    Ok(read_place(boxed, true, span))
}

/// Construct the exact callable view of a named item without capturing another callable environment.
fn named_callable_environment(
    builder: &mut Builder,
    item: &str,
    signature: &[PlanType],
    storage: PlanType,
    span: &SourceSpan,
) -> Place {
    let constructor = format!("__incan_item_closure_{}_{}", builder.name, builder.synthesized.len());
    let exclusive = matches!(storage, PlanType::ExclusiveClosure(_));
    let mut environment = closure_constructor(&constructor, item, &[], signature, false, span, false, false, exclusive);
    environment.locals[0].ty = storage.clone();
    environment.return_type = storage.clone();
    synthesize(builder, environment);
    let boxed = temporary(builder, storage, span);
    terminate_call(
        builder,
        CalleeKind::Planned(constructor),
        Vec::new(),
        boxed.clone(),
        span,
    );
    builder.owned.push(boxed.local);
    boxed
}

/// Keep the same environment layout family when the checked destination changes its invocation access.
pub(crate) fn callable_storage(signature: &[PlanType], exclusive: bool) -> PlanType {
    if exclusive {
        PlanType::ExclusiveClosure(signature.to_vec())
    } else {
        PlanType::Closure(signature.to_vec())
    }
}

/// Transfer the adopter into the callable view without copying its state or allocating a forwarding environment.
/// The driver checks that the nominal's native callable implementation satisfies this exact object ABI.
fn boxed_callable_adopter(
    builder: &mut Builder,
    value: Operand,
    carrier: PlanType,
    view: PlanType,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let boxed = PlanType::Boxed(vec![carrier.clone()]);
    let owner = temporary(builder, boxed.clone(), span);
    crate::calls::instantiated_external_call(
        builder,
        "std::boxed::Box::new",
        vec![carrier.clone()],
        vec![carrier],
        boxed.clone(),
        vec![value],
        owner.clone(),
        span,
    )?;
    unsize_callable(builder, read_place(owner, true, span), boxed, view, span)
}

/// Move the box into a view, retaining its one environment allocation.
fn unsize_callable(
    builder: &mut Builder,
    operand: Operand,
    source: PlanType,
    target: PlanType,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let destination = temporary(builder, target.clone(), span);
    crate::frame::forget_moved_arguments(builder, std::slice::from_ref(&operand));
    let conversion = RvalueKind::UnsizeTraitObject(operand, source, target);
    builder.emit(plan_assign(destination.clone(), conversion, span));
    builder.owned.push(destination.local);
    Ok(read_place(destination, true, span))
}

/// Read a shared closure view, or clone the environment it borrows into a new owned closure.
pub fn cloned_closure(
    builder: &mut Builder,
    target: Place,
    signature: &[PlanType],
    span: &SourceSpan,
) -> Result<Operand, String> {
    let receiver = callable_object(builder, target, signature, span)?;
    let result = temporary(builder, PlanType::Closure(signature.to_vec()), span);
    terminate_call(
        builder,
        CalleeKind::CloneClosure(signature.to_vec()),
        vec![receiver],
        result.clone(),
        span,
    );
    builder.owned.push(result.local);
    Ok(read_place(result, true, span))
}
