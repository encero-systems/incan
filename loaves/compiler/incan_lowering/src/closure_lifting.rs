//! Lift closure expressions and generator expressions into planned functions with their captured environments.

use incan_mir_plan_native::{
    BasicBlock, Callee, CalleeKind, Function, Local, Operand, OperandKind, Parameter, Place, PlanType, Projection,
    RvalueKind, SourceSpan, assign as plan_assign, place as plan_place,
};
use incan_semantics_core::body_ir::{
    Block, BodyIrModule, CallableParam, CallableParamDefault, Callee as SourceCallee, GeneratorBody, LocalId,
    NativeClosureStorage, Operand as SourceOperand, OwnershipFact, Statement, StatementKind,
};
use incan_semantics_core::{IncanCallableParamKind, IncanInputAccess};

use crate::callable_values::{CallableView, owned_callable_value};
use crate::checked_values::scalar_place;
use crate::closure_constructor::ClosureConstructor;
use crate::closure_evaluator::ClosureEvaluator;
use crate::closure_inputs::{bind_closure_input, lay_out_cursors};
use crate::closures::{
    borrowed_capture, callable_signature, closure_arguments, closure_capture_type, closure_constructor,
    function_assignment, packed_input, reference_capture,
};
use crate::explicit_arguments::explicit_place_argument;
use crate::frame::{
    Builder, drop_owned, forget_owned, place_type, read_place, temporary, terminate_call, track_rvalue_moves,
    value_type,
};
use crate::generator_clauses::{LaterClause, clause_item, later_clauses};
use crate::generator_expressions::{
    GeneratorStepInput, checked_step_item, construct_chain, first_clause_item, source_generator, step_capture_type,
    step_pointer, step_result,
};
use crate::generators::{generator_element, generator_shape};
use crate::list_iteration::frozen_list_snapshot;
use crate::list_methods::borrowed_list_generator_call;
use crate::list_values::{list_borrow, value_operand};
use crate::lists::{is_owned_list, list_shape, parameter_storage_type};
use crate::partial_callables::{bind_defaulted_parameter, with_presence_inputs};
use crate::plan_indices::{plan_index, table_position};
use crate::shared_callables::{record_scalar_closure, scalar_capture};
use crate::slice_inputs::vector_input_item;
use crate::statements::{finish_return, is_owned_callable, lower_statement, return_operand};
use crate::tuples::tuple_has_owners;
use crate::type_parameters::merge_instance_requests;

/// Store a Copy callable with its retained item type or the source-required function-pointer coercion.
///
/// An owned closure binding that receives a function item or pointer boxes it in a forwarding environment. A pointer
/// binding receives an item whose frame lends slices through that item's vector-input forwarder. A callable with
/// presence inputs moves as a single environment, preserving its actual call signature and omission behavior.
pub fn assign_callable(
    builder: &mut Builder,
    target: Place,
    value: Operand,
    pointer_storage: bool,
    span: &SourceSpan,
) -> Result<(), String> {
    if target.projection != Projection::Whole {
        return Err("unsupported Body IR projected callable assignment".into());
    }
    let declared = place_type(&builder.locals, &target);
    let value = if pointer_storage {
        vector_input_item(builder, value, &declared, span)?
    } else {
        value
    };
    let source = value_type(builder, &value)?;
    // An inferred binding keeps the supplier's omission contract; an erased slot keeps its own input contract.
    if matches!(source, PlanType::Closure(_) | PlanType::BorrowingClosure(_)) {
        crate::partial_callables::retain_local_presence(builder, &target, &source)?;
    }
    let declared = place_type(&builder.locals, &target);
    if let PlanType::ExclusiveClosure(signature) = &declared {
        let owned = crate::callable_values::callable_view_value(builder, value, signature, true, span)?;
        return move_closure(builder, target, owned, signature.clone(), false, span, true);
    }
    if let PlanType::Closure(signature) = &declared {
        // A closure holding borrowed captures keeps its borrowing object in the binding.
        if matches!(&source, PlanType::BorrowingClosure(held) | PlanType::ExclusiveClosure(held) | PlanType::LendingClosure(held) if held == signature)
        {
            return move_closure(builder, target, value, signature.clone(), false, span, true);
        }
        let owned = owned_callable_value(builder, value, signature, span)?;
        return move_closure(builder, target, owned, signature.clone(), false, span, false);
    }
    // A shared closure bound where checking settled only its callable signature, such as a generic result, keeps its
    // environment; only proven pointer storage reifies a function value.
    if let PlanType::Closure(signature) = &source
        && !pointer_storage
    {
        return move_closure(builder, target, value, signature.clone(), false, span, false);
    }
    let context = format!("binding in {}", builder.name);
    let (ty, operation) = function_assignment(&declared, &source, value, pointer_storage, &context)?;
    builder.locals[table_position(target.local)].ty = ty;
    builder.emit(plan_assign(target, operation, span));
    Ok(())
}

/// Transfer an owned closure into a callable binding, which takes the closure's own boxed type.
pub fn move_closure(
    builder: &mut Builder,
    target: Place,
    value: Operand,
    signature: Vec<PlanType>,
    consumes_environment: bool,
    span: &SourceSpan,
    borrowing: bool,
) -> Result<(), String> {
    if target.projection != Projection::Whole {
        return Err("unsupported Body IR projected closure assignment".into());
    }
    if builder.function_pointer_locals.contains(&target.local) {
        return Err("unsupported Body IR capturing closure stored as a function pointer".into());
    }
    let declared = callable_signature(&place_type(&builder.locals, &target))?;
    if declared != signature {
        return Err(format!(
            "invalid Body IR closure assignment signature: declared {declared:?}, actual {signature:?}"
        ));
    }
    if consumes_environment && !matches!(value.kind, OperandKind::Move(_)) {
        return Err("unsupported Body IR consuming closure assignment without a move".into());
    }
    let object_type = match value_type(builder, &value)? {
        ty @ (PlanType::ExclusiveClosure(_)
        | PlanType::LendingClosure(_)
        | PlanType::BorrowingClosureOnce(_)
        | PlanType::NativeClosureOnce(..)) => ty,
        _ if borrowing && consumes_environment => PlanType::BorrowingClosureOnce(signature.clone()),
        _ if borrowing => PlanType::BorrowingClosure(signature.clone()),
        _ if consumes_environment => PlanType::ClosureOnce(signature.clone()),
        _ => PlanType::Closure(signature.clone()),
    };
    let moved_owner = match &value.kind {
        OperandKind::Move(source) if source.projection == Projection::Whole => Some(source.local),
        _ => None,
    };
    let scalar_environment = moved_owner.is_some_and(|source| {
        builder.scalar_closures.contains(&source) && !builder.unproven_closures.contains(&source)
    });
    record_scalar_closure(builder, target.local, scalar_environment);
    let releases_only_storage = moved_owner.is_some_and(|source| builder.closure_releases_only_storage(source));
    builder.record_closure_drop(target.local, releases_only_storage);
    track_rvalue_moves(builder, &RvalueKind::Use(value.clone()));
    drop_owned(builder, target.local, span);
    hold_closure(builder, target.local, &signature, object_type)?;
    let local = target.local;
    builder.emit(plan_assign(target, RvalueKind::Use(value), span));
    builder.owned.push(local);
    Ok(())
}

/// Read a callable with its checked ownership; presence inputs remain part of its native signature.
pub fn stored_callable(builder: &mut Builder, operand: &SourceOperand, span: &SourceSpan) -> Result<Operand, String> {
    value_operand(builder, operand, span)
}

/// Type a binding as the owned closure it now holds.
///
/// A checked local starts with a provisional source signature; its first value fixes the presence-input and Fn/FnOnce
/// ABI. Parameters, return storage and already materialized locals keep their existing ABI across later moves and
/// drops.
fn hold_closure(
    builder: &mut Builder,
    local: i64,
    signature: &[PlanType],
    object_type: PlanType,
) -> Result<(), String> {
    let consumes_environment = matches!(
        &object_type,
        PlanType::ClosureOnce(_) | PlanType::NativeClosureOnce(..) | PlanType::BorrowingClosureOnce(_)
    );
    if local <= builder.parameter_count || builder.materialized_closures.contains(&local) {
        match &builder.locals[table_position(local)].ty {
            PlanType::Closure(held) => {
                if consumes_environment {
                    return Err("unsupported Body IR binding changing callable consumption".into());
                }
                if held != signature {
                    return Err(
                        "unsupported Body IR binding holding closures with different default parameters".into(),
                    );
                }
            }
            PlanType::ClosureOnce(held) | PlanType::BorrowingClosureOnce(held)
                if !consumes_environment || held != signature =>
            {
                return Err("unsupported Body IR binding changing callable consumption or signature".into());
            }
            held @ PlanType::NativeClosureOnce(..) if *held != object_type => {
                return Err("unsupported Body IR binding changing native consuming callable storage".into());
            }
            held @ PlanType::ExclusiveClosure(_) if *held != object_type => {
                return Err("unsupported Body IR binding changing exclusive callable storage".into());
            }
            _ => {}
        }
    }
    builder.locals[table_position(local)].ty = object_type;
    if !builder.materialized_closures.contains(&local) {
        builder.materialized_closures.push(local);
    }
    Ok(())
}

/// Retain one synthesized function per name; a forwarding environment for one item is shared.
pub fn synthesize(builder: &mut Builder, function: Function) {
    if builder
        .synthesized
        .iter()
        .any(|retained| retained.name == function.name)
    {
        return;
    }
    builder.synthesized.push(function);
}

/// The checked parts of one closure expression.
pub struct ClosureExpression<'a> {
    pub parameters: &'a [CallableParam],
    pub captures: &'a [SourceOperand],
    pub capture_locals: &'a [LocalId],
    pub statements: &'a [Statement],
    pub result: &'a SourceOperand,
    pub consumes_environment: bool,
    pub native_storage: &'a Option<NativeClosureStorage>,
}

impl ClosureExpression<'_> {
    /// Whether checking selected an ordinary local environment without a stored view's auto traits.
    fn stays_in_thread(&self) -> bool {
        self.native_storage
            .as_ref()
            .is_some_and(|storage| !storage.move_capture)
    }
}

/// Lift a closure expression's body into a planned function, then bind the value the source requires.
///
/// A closure without captures is that function's item, so it reuses item storage, pointer reification, and calls. A
/// capturing closure boxes one environment. A bound mutable method over a temporary lends its owned receiver
/// to the lifted call, so invocation keeps changes in the environment.
pub fn lower_closure(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: Place,
    closure: &ClosureExpression<'_>,
    span: &SourceSpan,
) -> Result<(), String> {
    if target.projection != Projection::Whole {
        return Err("unsupported Body IR projected closure construction".into());
    }
    if closure.captures.len() != closure.capture_locals.len() {
        return Err("invalid Body IR closure capture layout".into());
    }
    crate::static_generator_loans::lend_callback(builder, &target, closure.parameters, true)?;
    let target_type = place_type(&builder.locals, &target);
    let mut signature = callable_signature(&target_type)?;
    if closure
        .parameters
        .iter()
        .any(|parameter| !matches!(parameter.default, CallableParamDefault::Required))
    {
        if closure.captures.is_empty() {
            return Err("unsupported Body IR partial without presets".into());
        }
        signature = with_presence_inputs(builder, &signature, closure.parameters)?;
    }
    let mut operands = Vec::with_capacity(closure.captures.len());
    let mut capture_types = Vec::with_capacity(closure.captures.len());
    for (capture, &binding) in closure.captures.iter().zip(closure.capture_locals) {
        let (operand, ty) = capture_operand(builder, capture, binding, span)?;
        if let PlanType::ZipIterator(..) = ty
            && !closure.consumes_environment
        {
            return Err("unsupported Body IR iterator closure capture without FnOnce contract".into());
        }
        let callable_loan = !closure.consumes_environment && matches!(ty, PlanType::ClosureRef(_));
        if !callable_loan && !closure_capture_type(&ty, closure.consumes_environment) {
            return Err(format!("unsupported Body IR closure capture {ty:?}"));
        }
        operands.push(operand);
        capture_types.push(ty);
    }
    let name = lifted_closure_name(&builder.name, &builder.helper_site_suffix());
    let owned_receiver = match capture_types.as_slice() {
        [receiver] if matches!(target_type, PlanType::ExclusiveClosure(_)) && owns_bound_receiver(closure) => {
            Some(crate::layout_types::mutable_receiver_type(receiver.clone())?)
        }
        _ => None,
    };
    let boxed = !capture_types.is_empty() || is_owned_callable(&target_type);
    let constructor = boxed.then(|| {
        let (send, sync) = prepare_environment_storage(builder, &target, &capture_types, closure, &signature)?;
        let mut constructor = ClosureConstructor::new(
            &format!("{name}_new"),
            &name,
            &capture_types,
            &signature,
            closure.consumes_environment,
            span,
            send,
            sync,
            owned_receiver.is_some(),
        );
        if closure
            .native_storage
            .as_ref()
            .is_some_and(|storage| storage.move_capture)
            && !capture_types.iter().any(borrowed_capture)
        {
            constructor.retain_native_result(send, sync);
        } else if closure.stays_in_thread() {
            constructor.keep_in_thread();
        }
        Ok::<_, String>(constructor)
    });
    let evaluator_captures = match owned_receiver {
        Some(receiver) => vec![receiver],
        None => evaluator_captures(closure, &capture_types),
    };
    let evaluator = ClosureEvaluator::checked(&name, &evaluator_captures, &signature, closure.parameters.len(), span)?;
    let (locals, blocks) = lift_closure(module, builder, &evaluator, capture_types.len(), closure)?;
    synthesize(builder, evaluator.finish(locals, blocks));
    let Some(constructor) = constructor else {
        let pointer = builder.function_pointer_locals.contains(&target.local);
        return bind_closure_item(builder, target, name, signature, pointer, span);
    };
    construct_environment(
        builder,
        target,
        constructor?.lower(),
        capture_types.iter(),
        operands,
        signature,
        span,
    )
}

/// Select how each call receives the environment's captures. A callable the closure only invokes is lent from the
/// environment, and so is one that holds loans, because it has no clone: the call takes a reference to the callable. A
/// partial's preset that its target only borrows is lent too, so a call copies nothing
/// (`partial_callables::bind_defaulted_parameter`): the call takes the collection's own shared reference, as a
/// parameter that borrows it does. The other captures keep their carrier, and a reusable call receives its own copy of
/// each.
fn evaluator_captures(closure: &ClosureExpression<'_>, carriers: &[PlanType]) -> Vec<PlanType> {
    carriers
        .iter()
        .zip(closure.capture_locals)
        .map(|(carrier, &binding)| {
            if closure.consumes_environment {
                return carrier.clone();
            }
            let lent_callable = match carrier {
                PlanType::BorrowingClosure(_) => true,
                PlanType::Closure(_) => only_invokes_capture(closure, binding),
                _ => false,
            };
            if lent_callable {
                return PlanType::ScalarRef(vec![carrier.clone()]);
            }
            crate::partial_callables::lent_preset(closure.parameters, binding, carrier)
                .unwrap_or_else(|| carrier.clone())
        })
        .collect()
}

/// Whether a closure's statements call this captured callable and read it nowhere else.
fn only_invokes_capture(closure: &ClosureExpression<'_>, binding: LocalId) -> bool {
    use incan_semantics_core::body_ir::{CallableTarget, StorageAccess};

    let names = |place: &incan_semantics_core::body_ir::Place| place.local_id() == Some(binding);
    if matches!(closure.result, SourceOperand::Place(read) if names(&read.place)) {
        return false;
    }
    let mut invoked = false;
    for statement in closure.statements {
        match &statement.kind {
            StatementKind::Call {
                callee: SourceCallee::Function(CallableTarget::Local(target)),
                ..
            } => {
                if names(&target.operand.place) {
                    if !target.operand.place.projection.is_empty() || target.operand.fact == OwnershipFact::MutBorrow {
                        return false;
                    }
                    invoked = true;
                }
            }
            StatementKind::Assign { .. } | StatementKind::Call { .. } => {}
            _ => return false,
        }
        let mut read = false;
        statement.kind.visit_storage_accesses(|access| match access {
            StorageAccess::Operand(SourceOperand::Place(operand), _) => read |= names(&operand.place),
            StorageAccess::Destination(place) => read |= names(place),
            StorageAccess::Unsupported => read = true,
            _ => {}
        });
        if read {
            return false;
        }
    }
    invoked
}

/// Bind the already emitted evaluator as a named function item or a concrete function pointer.
fn bind_closure_item(
    builder: &mut Builder,
    target: Place,
    name: String,
    signature: Vec<PlanType>,
    pointer: bool,
    span: &SourceSpan,
) -> Result<(), String> {
    let item = RvalueKind::FunctionItem(Callee {
        kind: CalleeKind::Planned(name.clone()),
        span: span.clone(),
    });
    let item_type = PlanType::FunctionItem(name, signature);
    if pointer {
        let held = temporary(builder, item_type, span);
        builder.emit(plan_assign(held.clone(), item, span));
        return assign_callable(builder, target, read_place(held, false, span), true, span);
    }
    builder.locals[table_position(target.local)].ty = item_type;
    builder.emit(plan_assign(target, item, span));
    Ok(())
}

/// A bound method over a temporary moves its single capture in, then lends that capture as the method receiver.
fn owns_bound_receiver(closure: &ClosureExpression<'_>) -> bool {
    let ([SourceOperand::Place(capture)], [binding], [statement]) =
        (closure.captures, closure.capture_locals, closure.statements)
    else {
        return false;
    };
    if capture.fact != OwnershipFact::Move || closure.consumes_environment {
        return false;
    }
    let StatementKind::Call {
        callee: SourceCallee::Method(_),
        args,
        ..
    } = &statement.kind
    else {
        return false;
    };
    matches!(
        args.first().and_then(|argument| argument.as_one()),
        Some(SourceOperand::Place(read))
            if read.fact == OwnershipFact::MutBorrow && read.place.local_id() == Some(*binding)
    )
}

/// Bind the lifted evaluator to its parent and the original checked helper site.
pub(crate) fn lifted_closure_name(owner: &str, site: &str) -> String {
    format!("__incan_closure_{owner}{site}")
}

/// Select the boxed environment's native bounds before lowering its lifted evaluator.
fn prepare_environment_storage(
    builder: &Builder,
    target: &Place,
    captures: &[PlanType],
    closure: &ClosureExpression<'_>,
    signature: &[PlanType],
) -> Result<(bool, bool), String> {
    if builder.function_pointer_locals.contains(&target.local) {
        return Err("unsupported Body IR capturing closure stored as a function pointer".into());
    }
    closure_arguments(signature)?;
    // An environment holding references lives no longer than their shortest borrow, which checking keeps
    // alive. Its object takes that common bound while each capture retains its independent source lifetime.
    let borrowing = captures.iter().any(borrowed_capture);
    match closure.native_storage {
        Some(storage) => {
            if borrowing && (storage.send || storage.sync) {
                return Err("unsupported Body IR borrowed native callback requiring thread-safe storage".into());
            }
            if !storage.move_capture && (storage.send || storage.sync) {
                return Err("invalid Body IR native callback without owned capture storage".into());
            }
            Ok((storage.send, storage.sync))
        }
        None => Ok((false, false)),
    }
}

/// Box the selected environment through its synthesized constructor and bind the owned object.
#[allow(clippy::too_many_arguments)] // The constructor uses its prepared storage, exact captures and signature.
fn construct_environment<'a>(
    builder: &mut Builder,
    target: Place,
    constructor: Function,
    capture_types: impl Iterator<Item = &'a PlanType>,
    operands: Vec<Operand>,
    signature: Vec<PlanType>,
    span: &SourceSpan,
) -> Result<(), String> {
    let constructor_name = constructor.name.clone();
    let object_type = constructor.return_type.clone();
    synthesize(builder, constructor);
    drop_owned(builder, target.local, span);
    hold_closure(builder, target.local, &signature, object_type)?;
    let local = target.local;
    terminate_call(builder, CalleeKind::Planned(constructor_name), operands, target, span);
    let (scalar_environment, releases_only_storage) =
        capture_types.fold((true, true), |(all_scalar, all_storage), ty| {
            let scalar = scalar_capture(ty);
            (all_scalar && scalar, all_storage && (scalar || borrowed_capture(ty)))
        });
    record_scalar_closure(builder, local, scalar_environment);
    builder.record_closure_drop(local, releases_only_storage);
    builder.owned.push(local);
    Ok(())
}

/// Materialize a checked capture, retaining the selected carrier directly for shared and exclusive loans.
fn capture_operand(
    builder: &mut Builder,
    capture: &SourceOperand,
    binding: LocalId,
    span: &SourceSpan,
) -> Result<(Operand, PlanType), String> {
    if let SourceOperand::Place(read) = capture
        && matches!(read.fact, OwnershipFact::Borrow | OwnershipFact::MutBorrow)
    {
        let source = scalar_place(builder, &read.place, span)?;
        let ty = place_type(&builder.locals, &source);
        if read.fact == OwnershipFact::Borrow
            && let PlanType::Closure(signature) = &ty
            && source.projection == Projection::Whole
            && builder.owned.contains(&source.local)
        {
            let view = CallableView::Borrow(PlanType::ClosureRef(signature.clone()));
            let carrier = view.carrier().clone();
            return Ok((view.emit(builder, source, span), carrier));
        }
        // The frame was lent this value, so the closure holds the same loan. A scalar's reference is read as its value.
        if read.fact == OwnershipFact::Borrow && reference_capture(&ty) && !matches!(ty, PlanType::ScalarRef(_)) {
            return Ok((read_place(source, false, span), ty));
        }
        if let Some(expected) = crate::capture_storage::capture_loan(&ty, read.fact)? {
            let access = if read.fact == OwnershipFact::MutBorrow {
                IncanInputAccess::Exclusive
            } else {
                IncanInputAccess::Shared
            };
            let loan = explicit_place_argument(builder, source, read.fact, &expected, access, span)?;
            return Ok((loan, expected));
        }
    }
    let carrier = captured_value_carrier(builder, capture, binding)?;
    Ok((value_operand(builder, capture, span)?, carrier))
}

/// Read the checked binding's native value carrier before materializing its captured operand.
///
/// Whole-local reads preserve the checked source storage when it is a first-class reference or the exact
/// callable representation. Inferred collection and string views instead contribute the owned snapshot
/// promised by a value capture. Projected operands carry their value type in the checked capture binding.
fn captured_value_carrier(builder: &Builder, capture: &SourceOperand, binding: LocalId) -> Result<PlanType, String> {
    let checked = builder
        .locals
        .get(table_position(builder.plan_local(binding)))
        .ok_or("invalid Body IR capture binding")?;
    let SourceOperand::Place(read) = capture else {
        return Ok(checked.ty.clone());
    };
    let Some(local) = read.place.local_id().filter(|_| read.place.projection.is_empty()) else {
        return Ok(checked.ty.clone());
    };
    let source = builder.plan_local(local);
    let storage = &builder
        .locals
        .get(table_position(source))
        .ok_or("invalid Body IR capture source")?
        .ty;
    crate::capture_storage::value_capture_carrier(
        storage,
        &checked.ty,
        builder.reference_values.contains(&source),
        read.fact,
    )
}

/// Build a closure body as a planned function taking its captures, then its inputs.
///
/// The enclosing frame's locals keep their Body IR slots after those arguments, so the closure's statements lower with
/// the ordinary local offset; a prologue moves each argument into the capture or parameter local the body reads. A
/// parameter that carries a default takes one presence input (see `partial_callables`).
#[allow(clippy::too_many_arguments)] // The lifted signature includes captures, invocation slots and the receiver loan.
fn lift_closure(
    module: &BodyIrModule,
    builder: &mut Builder,
    evaluator: &ClosureEvaluator,
    capture_count: usize,
    closure: &ClosureExpression<'_>,
) -> Result<(Vec<Local>, Vec<BasicBlock>), String> {
    let abi = evaluator.signature();
    let arguments = abi.parameters;
    let count = plan_index(arguments.len());
    let span = abi.span;
    let mut lifted = lifted_frame(
        builder,
        abi.name,
        arguments.iter().map(|parameter| &parameter.ty),
        abi.return_type.clone(),
        span,
    );
    if let Some(owner) = &builder.callable_identity
        && let Some(index) = builder.program.body_indices.unique(owner)
        && module.bodies[index].has_checked_nested_callables()
    {
        lifted.callable_identity = Some(owner.clone());
    }
    lifted.consuming_closure_frame = closure.consumes_environment;
    lay_out_cursors(&mut lifted, closure.statements, None)?;
    for (index, captured_local) in closure.capture_locals.iter().enumerate().take(capture_count) {
        let destination = i64::from(captured_local.0) + 1 + count;
        // A borrowed capture retains the reference that the callback lends to this invocation.
        let argument = &arguments[index].ty;
        let captured = if borrowed_capture(argument) || crate::generators::is_generator_type(argument) {
            argument.clone()
        } else {
            lifted.locals[table_position(destination)].ty.clone()
        };
        bind_closure_input(
            &mut lifted,
            destination,
            plan_index(index) + 1,
            argument,
            &captured,
            span,
        )?;
    }
    bind_closure_parameters(
        module,
        &mut lifted,
        closure.parameters,
        arguments,
        capture_count,
        count,
        span,
    )?;
    for (index, group) in crate::assertion_messages::statement_groups(&closure.statements) {
        lower_statement(module, &mut lifted, group, index)?;
    }
    if !lifted.closed[lifted.current] {
        let value = return_operand(&mut lifted, closure.result, span)?;
        finish_return(&mut lifted, value, span)?;
    }
    // Nested evaluators and their environment constructors belong to the same unit as their enclosing evaluator.
    for function in std::mem::take(&mut lifted.synthesized) {
        synthesize(builder, function);
    }
    adopt_lifted(builder, &mut lifted);
    Ok((lifted.locals, lifted.blocks))
}

/// Bind closure parameters after captures, preserving rest packs and resolving defaulted presence inputs.
/// An inferred scalar parameter copies its value through a shared loan that the checked callable supplies.
fn bind_closure_parameters(
    module: &BodyIrModule,
    lifted: &mut Builder,
    parameters: &[CallableParam],
    arguments: &[Parameter],
    start: usize,
    count: i64,
    span: &SourceSpan,
) -> Result<(), String> {
    let mut position = start;
    for parameter in parameters {
        let destination = i64::from(parameter.local.0) + 1 + count;
        if let CallableParamDefault::Required = parameter.default {
            let declared = lifted.locals[table_position(destination)].ty.clone();
            // A closure checked against a callable type whose input is `mut` takes that input as the borrow too.
            let mutable = parameter.mutable || parameter_storage_type(&declared, true) == arguments[position].ty;
            let mut storage = parameter_storage_type(&declared, mutable);
            if parameter.kind != IncanCallableParamKind::Normal
                || parameter.native_owned
                || parameter.input_access != IncanInputAccess::Inferred
            {
                storage = packed_input(
                    declared.clone(),
                    parameter.kind,
                    parameter.mutable,
                    parameter.native_owned,
                    parameter.input_access,
                )?;
            }
            if !parameter.mutable
                && !parameter.native_owned
                && matches!(
                    parameter.input_access,
                    IncanInputAccess::Inferred | IncanInputAccess::InferredShared | IncanInputAccess::Shared
                )
                && let Some(lent) = crate::static_generator_loans::callback_storage(&arguments[position].ty, &declared)
            {
                storage = lent;
            }
            let argument = plan_index(position) + 1;
            bind_closure_input(lifted, destination, argument, &arguments[position].ty, &storage, span)?;
            position += 1;
        } else {
            let input_type = arguments[position].ty.clone();
            let input_slot = plan_index(position) + 1;
            bind_defaulted_parameter(module, lifted, parameter, destination, input_slot, input_type, span)?;
            position += 1;
        }
    }
    Ok(())
}

/// Name a lifted function's arguments in order.
pub(crate) fn argument_parameters(arguments: &[PlanType], span: &SourceSpan) -> Vec<Parameter> {
    arguments
        .iter()
        .enumerate()
        .map(|(index, ty)| Parameter {
            name: format!("__incan_argument_{index}"),
            ty: ty.clone(),
            span: span.clone(),
        })
        .collect()
}

/// Start a lifted function's frame: its result slot, its arguments, then the enclosing frame's locals.
///
/// The enclosing locals keep their Body IR slots behind the arguments, so the lifted statements lower with the
/// ordinary local offset. An enclosing frame that is itself lifted, such as a generator-expression step whose later
/// clause lifts another, contributes its Body IR slots without its own arguments.
pub fn lifted_frame<'a>(
    builder: &Builder,
    name: &str,
    arguments: impl ExactSizeIterator<Item = &'a PlanType>,
    result: PlanType,
    span: &SourceSpan,
) -> Builder {
    let count = plan_index(arguments.len());
    let mut locals = Vec::with_capacity(1 + arguments.len() + builder.locals.len());
    locals.push(Local {
        ty: result,
        span: span.clone(),
    });
    locals.extend(arguments.map(|argument| Local {
        ty: argument.clone(),
        span: span.clone(),
    }));
    let first = table_position(1 + builder.local_offset);
    locals.extend(builder.locals.iter().skip(first).cloned());
    // Only the enclosing frame's own Body IR slots move into the lifted frame; a deferred default's caller locals sit
    // below its offset and stay behind.
    let offset = builder.local_offset;
    let pointer_locals = builder
        .function_pointer_locals
        .iter()
        .filter(|local| **local > offset)
        .map(|local| local - offset + count)
        .collect();
    let scoped_locals = builder
        .scoped_locals
        .iter()
        .filter(|(local, _)| *local > offset)
        .map(|(local, scope)| (local - offset + count, *scope))
        .collect();
    // A slot the body holds as a reference, a declared borrow's capture say, reads as that reference here too.
    let reference_values = builder
        .reference_values
        .iter()
        .filter(|local| **local > offset)
        .map(|local| local - offset + count)
        .collect();
    let mut lifted = Builder {
        program: builder.program.clone(),
        locals,
        parameter_count: count,
        blocks: Vec::new(),
        current: 0,
        file: builder.file.clone(),
        line_starts: builder.line_starts.clone(),
        refusal_span: None,
        module_identity: builder.module_identity.clone(),
        callable_identity: None,
        loops: Vec::new(),
        loop_owners: Vec::new(),
        text_positions: Vec::new(),
        in_unsafe_region: builder.in_unsafe_region,
        externals: Vec::new(),
        owned: Vec::new(),
        cleanup_chains: Vec::new(),
        closed: Vec::new(),
        iterators: Vec::new(),
        borrowed_items: Vec::new(),
        in_place_items: Vec::new(),
        item_defaults: std::collections::BTreeMap::new(),
        forwarded_callable_defaults: Vec::new(),
        optional_adapters: Vec::new(),
        scalar_closures: Vec::new(),
        unproven_closures: Vec::new(),
        closure_drop: Vec::new(),
        unions: builder.unions.clone(),
        local_offset: count,
        consuming_closure_frame: false,
        intrinsics: builder.intrinsics.clone(),
        generator_handle: -1,
        instances: Vec::new(),
        callback_carriers: Vec::new(),
        type_parameters: builder.type_parameters.clone(),
        type_arguments: builder.type_arguments.clone(),
        callable_type_arguments: Vec::new(),
        trait_environment: builder.trait_environment.clone(),
        function_pointer_locals: pointer_locals,
        name: name.to_owned(),
        synthesized: Vec::new(),
        helper_sites: Vec::new(),
        guarded_methods: Default::default(),
        materialized_closures: Vec::new(),
        step_element: None,
        // A closure lifted from a library default inlined at a call reports that call, as the default's statements do:
        // its own spans are offsets into the library's source, not into this frame's.
        anchor: builder.anchor.clone(),
        iteration_locals: Default::default(),
        walked_entries: Vec::new(),
        static_loop_candidates: Default::default(),
        static_loop_elided: Default::default(),
        static_loop_owners: Vec::new(),
        range_values: Default::default(),
        step_bindings: Vec::new(),
        step_clauses: Vec::new(),
        scoped_locals,
        scope_parents: builder.scope_parents.clone(),
        loop_scopes: Vec::new(),
        loop_exit_blocks: Vec::new(),
        loop_exit_owners: Vec::new(),
        forbidden_reads: Vec::new(),
        moved_tuple_fields: Vec::new(),
        body_identity: builder.body_identity.clone(),
        checked_block: builder.checked_block.clone(),
        checked_local_types: builder.checked_local_types.clone(),
        initializing_decorator: builder.initializing_decorator.clone(),
        cached_decorator: builder.cached_decorator,
        callable_name_dynamic_profile: builder.callable_name_dynamic_profile,
        reference_values,
        returned_view: IncanInputAccess::Inferred,
        carries_view: false,
        invocation_storage: Vec::new(),
        released: Vec::new(),
    };
    lifted.new_block(span);
    lifted
}

/// Transfer a lifted frame's runtime signatures, checked instantiations, carriers and guard selections to its enclosing
/// plan.
pub fn adopt_lifted(builder: &mut Builder, lifted: &mut Builder) {
    builder.adopt_carriers(lifted);
    builder.externals.append(&mut lifted.externals);
    merge_instance_requests(&mut builder.instances, std::mem::take(&mut lifted.instances));
    builder.guarded_methods.append(&mut lifted.guarded_methods);
}

/// Build a generator expression as legacy's lazy adapter chain over its eagerly evaluated first source.
///
/// The first source becomes an owned generator now. Frozen collections first yield their ordered owned snapshot, as
/// legacy's eager first-source evaluation does. A lifted step receives each item only when a consumer polls and
/// returns that item's accepted element, or nothing, so no clause, filter or element runs before it is drawn. A
/// consuming closure admits only a canonical zip source and no separate step captures; reusable closures and deferred
/// defaults retain their ordinary source and capture rules.
pub fn lower_generator_expression(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: Place,
    source: &SourceOperand,
    captures: &[SourceOperand],
    body: &GeneratorBody,
    span: &SourceSpan,
) -> Result<(), String> {
    if target.projection != Projection::Whole {
        return Err("unsupported Body IR projected generator expression".into());
    }
    if builder.consuming_closure_frame && !captures.is_empty() {
        return Err("unsupported Body IR consuming closure generator expression captures".into());
    }
    if captures.len() != body.capture_locals.len() {
        return Err("invalid Body IR generator expression capture layout".into());
    }
    let item_local = first_clause_item(body)?;
    let name = generator_step_name(builder);
    let mut evaluated = match crate::static_generator_loans::source(builder, source, target.local, span)? {
        Some(source) => source,
        None => generator_source_value(builder, source, span)?,
    };
    if builder.consuming_closure_frame && !matches!(value_type(builder, &evaluated)?, PlanType::ZipIterator(..)) {
        return Err("unsupported Body IR consuming closure generator source outside canonical zip".into());
    }
    if let PlanType::FrozenCollection(..) = value_type(builder, &evaluated)? {
        let snapshot = frozen_list_snapshot(builder, evaluated, span)?;
        evaluated = read_place(snapshot, true, span);
    }
    let first = source_generator(builder, evaluated, span)?;
    let StatementKind::Loop { body: block } = &body.stmts[1].kind else {
        return Err("unsupported Body IR generator expression body shape".into());
    };
    // The step's environment holds each capture by value, read once now, as legacy's `move` closure takes it; a list a
    // later clause iterates is lent instead (`clause_sources::outer_list_loan`).
    let mut operands = Vec::with_capacity(captures.len());
    let mut capture_types = Vec::with_capacity(captures.len());
    for (capture, &binding) in captures.iter().zip(&body.capture_locals) {
        if let Some((operand, ty)) =
            crate::clause_sources::outer_list_loan(builder, block, capture, i64::from(binding.0), span)?
        {
            operands.push(operand);
            capture_types.push(ty);
            continue;
        }
        let ty = captured_value_carrier(builder, capture, binding)?;
        let operand = value_operand(builder, capture, span)?;
        if !step_capture_type(&ty) {
            let reason = format!(
                "unsupported Body IR generator expression capture {ty:?} in {}",
                builder.name
            );
            return Err(format!("{reason} at {}:{}", span.line, span.column));
        }
        operands.push(operand);
        capture_types.push(ty);
    }
    let bindings: Vec<i64> = body.capture_locals.iter().map(|local| i64::from(local.0)).collect();
    crate::static_generator_loans::bind_item(builder, item_local, &first)?;
    crate::static_generator_loans::yielded_item(builder, &target, body, item_local, &first)?;
    let item = checked_step_item(builder, item_local, &first)?;
    let result = place_type(&builder.locals, &target);
    let loans = crate::clause_sources::step_loans(block, &capture_types, &bindings);
    let step = GeneratorStep {
        name: &name,
        item: item.clone(),
        captures: crate::clause_sources::step_inputs(&capture_types, &loans),
        loans,
        capture_locals: bindings,
        result: result.clone(),
        item_local,
    };
    let lifted = lift_generator_step(module, builder, step, block, span)?;
    synthesize(builder, lifted);
    drop_owned(builder, target.local, span);
    let callable = step_callable(builder, &name, item, result, &capture_types, operands, span);
    let local = target.local;
    crate::static_generator_loans::retain_result(builder, &first, &target);
    construct_chain(builder, first, callable, target, span)?;
    builder.owned.push(local);
    Ok(())
}

/// Borrow a stored list source for a lazy expression, while moving independently owned sources as before. A
/// dictionary source yields its keys, from a list of them taken when the expression is evaluated.
/// A generator's source dependency remains live across suspension; a static requires retained lock support rather
/// than silently replacing that dependency with a whole-list snapshot.
fn generator_source_value(builder: &mut Builder, source: &SourceOperand, span: &SourceSpan) -> Result<Operand, String> {
    if let Some(cursor) = crate::range_values::generator_source(builder, source, span)? {
        return Ok(cursor);
    }
    if let SourceOperand::Place(read) = source {
        let root = scalar_place(builder, &read.place, span)?;
        let ty = place_type(&builder.locals, &root);
        if let Some((leaf, depth)) = list_shape(&ty) {
            if read.fact == OwnershipFact::Move && ty == PlanType::List(leaf.clone(), depth) {
                return Ok(read_place(root, true, span));
            }
            let reference = list_borrow(builder, root, false, span)?;
            let output = temporary(builder, PlanType::Generator(leaf.clone(), depth - 1), span);
            borrowed_list_generator_call(builder, reference, &leaf, depth, &output, span)?;
            builder.owned.push(output.local);
            return Ok(read_place(output, true, span));
        }
        if matches!(crate::collections::collection_owned(&ty), PlanType::Dict(..)) {
            let keys = crate::collections::dictionary_keys(builder, &root, span)?;
            forget_owned(builder, keys.local);
            return Ok(read_place(keys, true, span));
        }
    }
    value_operand(builder, source, span)
}

/// Pass a capture-free step as its function pointer, and a capturing one as a boxed environment over its captures.
pub(crate) fn step_callable(
    builder: &mut Builder,
    name: &str,
    item: PlanType,
    result: PlanType,
    captures: &[PlanType],
    operands: Vec<Operand>,
    span: &SourceSpan,
) -> GeneratorStepInput {
    let signature = vec![item.clone(), result];
    if captures.is_empty() {
        return GeneratorStepInput {
            item,
            operand: step_pointer(builder, name, signature, span),
        };
    }
    let constructor_name = format!("{name}_new");
    let mut constructor = closure_constructor(
        &constructor_name,
        name,
        captures,
        &signature,
        false,
        span,
        false,
        false,
        false,
    );
    crate::static_generator_loans::retain_step_lifetimes(&mut constructor, &[]);
    let environment_type = constructor.return_type.clone();
    synthesize(builder, constructor);
    let environment = temporary(builder, environment_type, span);
    terminate_call(
        builder,
        CalleeKind::Planned(constructor_name),
        operands,
        environment.clone(),
        span,
    );
    builder.owned.push(environment.local);
    GeneratorStepInput {
        item,
        operand: read_place(environment, true, span),
    }
}

/// One generator-expression step to lift: its name, item, captured environment and result.
struct GeneratorStep<'a> {
    name: &'a str,
    item: PlanType,
    captures: Vec<PlanType>,
    /// Which captures each call borrows from the step's environment instead of receiving its own copy.
    loans: Vec<bool>,
    capture_locals: Vec<i64>,
    result: PlanType,
    item_local: i64,
}

/// Build one generator-expression step: from a first-source item to the generator of that item's accepted elements.
///
/// The step takes the expression's captures, then the item, as a capturing closure's lifted function does. It binds
/// each to the local the deferred body reads, then lowers every statement after the item's poll; a yield returns its
/// element, a later `for` clause returns the nested chain it builds, and falling through returns an empty generator.
fn lift_generator_step(
    module: &BodyIrModule,
    builder: &mut Builder,
    step: GeneratorStep<'_>,
    block: &Block,
    span: &SourceSpan,
) -> Result<Function, String> {
    let Some((leaf, depth)) = generator_shape(&step.result) else {
        return Err("unsupported Body IR generator expression type".into());
    };
    let capture_count = step.captures.len();
    let mut arguments = step.captures;
    arguments.push(step.item);
    let mut bindings = step.capture_locals;
    bindings.push(step.item_local);
    let mut lifted = lifted_frame(builder, step.name, arguments.iter(), step.result.clone(), span);
    lay_out_cursors(&mut lifted, &block.stmts, None)?;
    lifted.step_element = Some(generator_element(&leaf, depth));
    lifted.step_clauses = later_clauses(block);
    bind_step_arguments(&mut lifted, &arguments, &bindings, capture_count, span)?;
    lifted.step_bindings = bindings;
    crate::static_loop_loans::prepare(module, &mut lifted, block)?;
    let parameters = argument_parameters(&arguments, span);
    for (index, group) in crate::assertion_messages::statement_groups(&block.stmts).filter(|(index, _)| *index != 0) {
        lower_statement(module, &mut lifted, group, index)?;
        if lifted.closed[lifted.current] {
            break;
        }
    }
    if !lifted.closed[lifted.current] {
        let filtered = step_result(&mut lifted, None, span)?;
        finish_return(&mut lifted, filtered, span)?;
    }
    // A later clause's step and environment constructor belong to the enclosing plan too.
    for function in std::mem::take(&mut lifted.synthesized) {
        synthesize(builder, function);
    }
    adopt_lifted(builder, &mut lifted);
    let mut function = Function::new(
        step.name.to_owned(),
        parameters,
        step.result,
        lifted.locals,
        lifted.blocks,
        span.clone(),
    );
    crate::static_generator_loans::retain_step_lifetimes(&mut function, &step.loans);
    Ok(function)
}

/// Find the step's later clause that polls this iterator local, or -1 outside a step or for any other local.
pub fn later_clause_index(builder: &Builder, iterator: i64) -> i64 {
    if iterator < 0 {
        return -1;
    }
    builder
        .step_clauses
        .iter()
        .position(|clause| clause.0 == iterator)
        .map_or(-1, plan_index)
}

/// Return a later `for` clause's own chain as the step's result, as legacy's nested `flat_map` does.
///
/// The clause's source is drawn lazily from the step's lent environment list, or from a list or generator the call
/// owns. Its step is lifted like the first one; its environment takes the outer step's bound locals (`clause_sources`).
pub fn lower_later_clause(
    module: &BodyIrModule,
    builder: &mut Builder,
    clause: usize,
    body: &Block,
    span: &SourceSpan,
) -> Result<(), String> {
    let (iterator, source, assigned): LaterClause = builder.step_clauses[clause].clone();
    let item_local = clause_item(body);
    if item_local < 0 {
        return Err("unsupported Body IR generator expression later for clause poll".into());
    }
    let name = generator_step_name(builder);
    let source_local = match &source {
        SourceOperand::Place(read) => read.place.local_id().map(|local| i64::from(local.0)),
        _ => None,
    };
    let first = match crate::static_generator_loans::source(builder, &source, iterator, span)? {
        Some(source) => source,
        None => crate::clause_sources::clause_source(
            builder,
            source_local.ok_or("checked generator clause has no source local")? + 1 + builder.local_offset,
            span,
        )?,
    };
    crate::static_generator_loans::bind_item(builder, item_local, &first)?;
    let item = checked_step_item(builder, item_local, &first)?;
    let mut environment: Vec<i64> = Vec::new();
    let mut types = Vec::new();
    let mut operands = Vec::new();
    let bound: Vec<i64> = builder.step_bindings.iter().chain(&assigned).copied().collect();
    for local in bound {
        if local != iterator && Some(local) != source_local && !environment.contains(&local) {
            let (operand, carrier) =
                crate::clause_sources::environment_operand(builder, local + 1 + builder.local_offset, span)?;
            environment.push(local);
            types.push(carrier);
            operands.push(operand);
        }
    }
    let result = builder.locals[0].ty.clone();
    let loans = crate::clause_sources::step_loans(body, &types, &environment);
    let step = GeneratorStep {
        name: &name,
        item: item.clone(),
        captures: crate::clause_sources::step_inputs(&types, &loans),
        loans,
        capture_locals: environment,
        result: result.clone(),
        item_local,
    };
    let lifted = lift_generator_step(module, builder, step, body, span)?;
    synthesize(builder, lifted);
    let callable = step_callable(builder, &name, item, result.clone(), &types, operands, span);
    // The chain moves straight into the return slot, so it never joins the step's owners.
    let output = temporary(builder, result, span);
    construct_chain(builder, first, callable, output.clone(), span)?;
    finish_return(builder, read_place(output, true, span), span)
}

/// Identify a generated step by its checked position within the enclosing native frame.
fn generator_step_name(builder: &Builder) -> String {
    format!(
        "{}{}{}",
        incan_mir_plan_native::plan::GENERATOR_STEP_PREFIX,
        builder.name,
        builder.helper_site_suffix()
    )
}

/// Whether a step's item arrives as a tuple that converts to its checked binding field by field, such as a frozen
/// set's `tuple[str, str]` whose fields are frozen text the binding owns as text.
pub(crate) fn converted_item(checked: &PlanType, polled: &PlanType) -> bool {
    matches!((checked, polled), (PlanType::Tuple(to), PlanType::Tuple(from)) if to.len() == from.len() && to != from)
}

/// Move each step argument into the Body IR local the deferred body reads; an owned one is the step's to drop.
/// A capture local starts with the checked source type. The environment supplies its actual storage, so a matching
/// function signature can bind the owned closure that carries it. The polled item still requires its exact layout, or
/// one that converts to it, which the step converts as it binds the item.
fn bind_step_arguments(
    lifted: &mut Builder,
    arguments: &[PlanType],
    bindings: &[i64],
    capture_count: usize,
    span: &SourceSpan,
) -> Result<(), String> {
    let count = plan_index(arguments.len());
    for (index, (argument, binding)) in arguments.iter().zip(bindings).enumerate() {
        let destination = binding + 1 + count;
        if index >= capture_count && converted_item(&lifted.locals[table_position(destination)].ty, argument) {
            let checked = lifted.locals[table_position(destination)].ty.clone();
            let polled = read_place(plan_place(plan_index(index) + 1, span), true, span);
            let value = crate::carrier_operands::element_plan_operand(lifted, polled, &checked, span)?;
            lifted.emit(plan_assign(plan_place(destination, span), RvalueKind::Use(value), span));
            if tuple_has_owners(&checked) {
                lifted.owned.push(destination);
            }
            continue;
        }
        let storage = &mut lifted.locals[table_position(destination)].ty;
        if *storage != *argument {
            let lent = matches!((&*storage, argument), (PlanType::List(leaf, depth), PlanType::ListRef(lent, lent_depth))
                if leaf == lent && depth == lent_depth)
                || crate::lent_lists::lent_list_element(argument).is_some_and(|element| {
                    crate::lists::list_type_for_element(element).ok().as_ref() == Some(&*storage)
                });
            if index >= capture_count
                || !lent
                    && !matches!((&*storage, argument), (PlanType::FunctionPointer(checked), PlanType::Closure(captured)) if checked == captured)
            {
                return Err("unsupported Body IR generator expression item binding".into());
            }
            storage.clone_from(argument);
        }
        // A tuple item holding text, such as an `enumerate` pair over strings, is owned like text.
        let owned = *argument == PlanType::String
            || is_owned_list(argument)
            || crate::collections::is_owned_collection(argument)
            || crate::statements::is_nominal_type(argument)
            || tuple_has_owners(argument)
            || matches!(argument, PlanType::ZipIterator(..) | PlanType::Closure(_));
        let value = read_place(plan_place(plan_index(index) + 1, span), owned, span);
        lifted.emit(plan_assign(plan_place(destination, span), RvalueKind::Use(value), span));
        if owned {
            lifted.owned.push(destination);
        }
    }
    Ok(())
}
