//! Lower assignments to locals, stored places, and elements, including checked integer updates.

use incan_mir_plan_native::{
    BinaryOp, Local, Operand, Place, PlanType, Projection, RvalueKind, SourceSpan, TerminatorKind, UnaryOp, Unwind,
    assign as plan_assign, place as plan_place, sized_plan_type,
};
use incan_semantics_core::body_ir::{
    AggregateKind, ArgumentElement, BinOp, BodyIrModule, Constant as SourceConstant, HelperOp, LocalId,
    Operand as SourceOperand, OwnershipFact, Place as SourcePlace, PlaceElem, PlaceRoot, Rvalue,
};

use crate::async_::is_future;
use crate::builtin_calls::{lower_boolean_operator, lower_numeric_helper, lower_runtime_helper, validate_exact_float};
use crate::callable_values::register_callable_item;
use crate::carrier_operands::{bind_payload_in_place, boundary_plan_operand, element_operand, element_plan_operand};
use crate::checked_values::{scalar_operand, scalar_place};
use crate::closure_lifting::{
    ClosureExpression, assign_callable, lower_closure, lower_generator_expression, move_closure, stored_callable,
};
use crate::closures::callable_copy_type;
use crate::collections::{collection_arguments, insert_collection, is_collection, is_owned_collection};
use crate::element_borrows::{mutable_element_place, mutable_element_prefix};
use crate::element_places::{element_place_type, element_prefix_type, is_element_place};
use crate::explicit_arguments::reference_contract;
use crate::formatting::{lower_format, lower_string_assignment};
use crate::frame::{
    Builder, cleanup_exit, dereferenced_place, literal, place_type, read_place, temporary, track_rvalue_moves,
    value_type,
};
use crate::frozen_plan::frozen_bytes_literal;
use crate::function_items::{FunctionItem, function_item_callee, source_function_item};
use crate::generators::generator_reference;
use crate::hashed_collections::{collection_assignment, dictionary_entry_assignment, dictionary_index_assignment};
use crate::list_iteration::{inherit_borrowed_item, iterator_assignment, list_root_place, operand_list_place};
use crate::list_methods::{indexed_assignment, indexed_assignment_at, set_list_element};
use crate::list_values::{frozen_list_assignment, list_assignment, list_base_place, list_borrow};
use crate::lists::{is_exclusive_borrow, is_list, is_owned_list};
use crate::matches::lower_enum_match;
use crate::model_lists::{prefix_place, structural_prefix};
use crate::model_values::compare_models;
use crate::numerics::{integer_carrier, numeric_carrier, numeric_zero, sized_numeric};
use crate::operators::scalar_rvalue;
use crate::options::replace_owned_destination;
use crate::owned_iteration::{initialize_owned_iterator, is_owned_iterator};
use crate::plan_indices::{plan_index, table_position};
use crate::result_carriers::{
    frozen_operand, lower_none_assignment, lower_option_construction, lower_result_construction,
    retained_reference_value,
};
use crate::sequence_builtins::lower_power_operator;
use crate::statements::{is_nominal_type, is_owned_callable};
use crate::static_storage::write_static;
use crate::tuple_iterators::initialize_zip_iterator;

/// Assign a checked value to a local, routing strings, formatting and runtime-semantics operators first.
pub fn lower_assignment(
    module: &BodyIrModule,
    builder: &mut Builder,
    destination: &SourcePlace,
    value: &Rvalue,
    span: &SourceSpan,
) -> Result<(), String> {
    if let Some(local) = destination.local_id()
        && matches!(value, Rvalue::Use(_))
    {
        use crate::helper_sites::HelperSite;
        let site = match destination.projection.as_slice() {
            [PlaceElem::Index(_)] => Some(HelperSite::CollectionWrite(local.index())),
            [fields @ .., PlaceElem::Index(_)] | fields
                if !fields.is_empty()
                    && fields.iter().all(|step| {
                        matches!(
                            step,
                            PlaceElem::Field {
                                canonical: Some(_),
                                structural: false,
                                ..
                            }
                        )
                    }) =>
            {
                Some(HelperSite::mutation(span, 0))
            }
            _ => None,
        };
        if let Some(site) = site {
            return builder.at_helper_site(site, |builder| {
                lower_selected_assignment(module, builder, destination, value, span)
            });
        }
    }
    lower_selected_assignment(module, builder, destination, value, span)
}

/// Dispatch an assignment under the checked site's identity, including through any materialization temporaries.
fn lower_selected_assignment(
    module: &BodyIrModule,
    builder: &mut Builder,
    destination: &SourcePlace,
    value: &Rvalue,
    span: &SourceSpan,
) -> Result<(), String> {
    let binding = match &destination.root {
        PlaceRoot::Local(local) => *local,
        PlaceRoot::Global(global) => return write_static(module, builder, destination, global, value, span),
    };
    if crate::static_loop_loans::initialize(builder, destination, span)? {
        return Ok(());
    }
    if crate::static_generator_loans::initialize_clause(builder, destination, value, span)? {
        return Ok(());
    }
    if crate::range_values::copy(builder, destination, value, span)? {
        return Ok(());
    }
    // RFC 164: a write through a whole exclusive reference (`*x = value`) replaces its referent; it is no element,
    // index or field write.
    let through_reference = matches!(destination.projection.as_slice(), [PlaceElem::Deref]);
    if !destination.projection.is_empty() && !through_reference {
        if is_element_place(builder, destination)? {
            return element_assignment(module, builder, destination, value, span);
        }
        let base = list_base_place(builder, destination, span)?;
        let ty = builder.locals[table_position(base.local)].ty.clone();
        if is_collection(&ty) {
            return dictionary_index_assignment(builder, destination, value, span);
        }
        if is_list(&ty) {
            return indexed_assignment(builder, destination, value, span);
        }
        // A list held by a model field or tuple element is written at its list indexes after that structural prefix.
        if let Some((count, _)) = structural_prefix(builder, destination)?
            && count > 0
            && count < destination.projection.len()
        {
            let receiver = prefix_place(builder, destination, count, span)?;
            if is_collection(&place_type(&builder.locals, &receiver)) {
                return dictionary_entry_assignment(builder, destination, receiver, count, value, span);
            }
            return indexed_assignment_at(builder, destination, count, value, span);
        }
    }
    if destination.projection.is_empty()
        && let Rvalue::Use(operand) = value
    {
        let root = list_base_place(builder, destination, span)?;
        if root.local > builder.parameter_count && !builder.iteration_locals.contains(&root.local) {
            let expected = place_type(&builder.locals, &root);
            if let Some(reference) = retained_reference_value(builder, operand, &expected, span)? {
                builder.emit(plan_assign(root, RvalueKind::Use(reference), span));
                return Ok(());
            }
        }
    }
    let target = assignment_place(builder, destination, span)?;
    if let Rvalue::Match { scrutinee, arms } = value {
        return lower_enum_match(module, builder, target, scrutinee, arms, span);
    }
    if let Rvalue::BinaryOp(BinOp::Add, left, right) = value
        && let Some(helper) = concatenation_helper(&place_type(&builder.locals, &target))
    {
        let arguments = [ArgumentElement::One(left.clone()), ArgumentElement::One(right.clone())];
        return lower_runtime_helper(builder, helper, &arguments, &Some(destination.clone()), span);
    }
    lower_local_assignment(module, builder, target.clone(), Some(binding), value, span)?;
    inherit_borrowed_item(builder, &target, value);
    Ok(())
}

/// Close the addition of open operands using the exact result carrier retained by specialization.
/// Concatenation uses the same helper ABI as an addition whose carrier was concrete during checking.
fn concatenation_helper(ty: &PlanType) -> Option<HelperOp> {
    if *ty == PlanType::String {
        return Some(HelperOp::StrConcat);
    }
    is_owned_list(ty).then_some(HelperOp::ListConcat)
}

/// Replace a checked reference value's own slot; source receiver and projected writes still address their referents.
pub fn assignment_place(builder: &mut Builder, destination: &SourcePlace, span: &SourceSpan) -> Result<Place, String> {
    if let Some(field) = crate::open_trait_fields::project(builder, destination, true, span)? {
        return Ok(field);
    }
    if destination.projection.is_empty()
        && let Some(local) = destination.local_id()
    {
        let index = builder.plan_local(local);
        if builder.reference_values.contains(&index) {
            return Ok(plan_place(index, span));
        }
    }
    scalar_place(builder, destination, span)
}

/// Handle callable and iteration bindings before assigning an ordinary stored value with checked ownership.
/// A projected callable keeps the field's erased signature and transfers its replacement as an ordinary owner.
pub fn lower_local_assignment(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: Place,
    binding: Option<LocalId>,
    value: &Rvalue,
    span: &SourceSpan,
) -> Result<(), String> {
    if let Some(local) = binding
        && target.projection == Projection::Whole
        && matches!(value, Rvalue::Use(_) | Rvalue::Aggregate(AggregateKind::Tuple, _))
    {
        return builder.at_helper_site(crate::helper_sites::HelperSite::Store(local.index()), |builder| {
            lower_local_assignment_at(module, builder, target, binding, value, span)
        });
    }
    lower_local_assignment_at(module, builder, target, binding, value, span)
}

/// Keep callable moves and nominal or tuple materialization under the same checked store site.
/// A call-once callable, such as a partial with an `Owned[T]` preset, keeps its presence inputs as a reusable one does.
fn lower_local_assignment_at(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: Place,
    binding: Option<LocalId>,
    value: &Rvalue,
    span: &SourceSpan,
) -> Result<(), String> {
    // Replace the borrowed value through its checked projection, never the reference slot itself.
    // A reborrow (`&mut *x`) binds the reference slot itself; any other value replaces what it borrows.
    let reborrow = matches!(value, Rvalue::Use(SourceOperand::Place(read)) if read.fact == OwnershipFact::MutBorrow);
    if builder.locals[table_position(target.local)].ty == PlanType::StringMutRef
        && target.projection != Projection::Deref(PlanType::String)
        && !reborrow
    {
        return Err("unsupported Body IR assignment to a mutable text reference slot".into());
    }
    if builder.borrowed_items.contains(&target.local) {
        return Err("unsupported Body IR mutation of borrowed list iteration item".into());
    }
    if target.projection != Projection::Whole
        && matches!(
            place_type(&builder.locals, &target),
            PlanType::Closure(_) | PlanType::ExclusiveClosure(_)
        )
        && let Rvalue::Use(operand) = value
    {
        let expected = place_type(&builder.locals, &target);
        let replacement = crate::carrier_operands::boundary_operand(builder, operand, &expected, span)?;
        replace_owned_destination(builder, target, RvalueKind::Use(replacement), span);
        return Ok(());
    }
    if in_place_iteration_binding(builder, &target, value, span)? {
        return Ok(());
    }
    if let Rvalue::Closure { params, .. } = value
        && let Some(item) = source_function_item(module, builder, value, span)?
    {
        binding.ok_or("invalid Body IR named callable without a checked expression binding")?;
        crate::static_generator_loans::lend_callback(builder, &target, params, false)?;
        let item = crate::callable_adapters::adapt_item(builder, &target, item, params, span)?;
        return assign_function_item(builder, target, item, span);
    }
    match value {
        Rvalue::Closure {
            params,
            captured_operands,
            body,
        } => {
            binding.ok_or("invalid Body IR closure without a checked expression binding")?;
            let closure = ClosureExpression {
                parameters: params,
                captures: captured_operands,
                capture_locals: &body.capture_locals,
                statements: &body.stmts,
                result: &body.result,
                consumes_environment: body.consumes_environment,
                native_storage: &body.native_storage,
            };
            return lower_closure(module, builder, target, &closure, span);
        }
        Rvalue::Generator {
            source,
            captured_operands,
            body,
        } => return lower_generator_expression(module, builder, target, source, captured_operands, body, span),
        Rvalue::Use(operand) => {
            let ty = place_type(&builder.locals, &target);
            if matches!(ty, PlanType::FunctionPointer(_))
                && let Some(carrier) = retained_callable_adopter(builder, operand)
            {
                return bind_retained_callable_adopter(builder, target, operand, carrier, span);
            }
            if callable_copy_type(&ty) || is_owned_callable(&ty) {
                if crate::callable_adapters::adapt_held(builder, &target, operand, span)? {
                    return Ok(());
                }
                let callable = stored_callable(builder, operand, span)?;
                if matches!(ty, PlanType::ExclusiveClosure(_)) {
                    return assign_callable(builder, target, callable, false, span);
                }
                return match value_type(builder, &callable)? {
                    PlanType::NativeClosure(signature, send, sync) => {
                        let local = target.local;
                        move_closure(builder, target, callable, signature.clone(), false, span, false)?;
                        builder.locals[table_position(local)].ty = PlanType::NativeClosure(signature, send, sync);
                        Ok(())
                    }
                    PlanType::Closure(_) => {
                        let pointer_storage = builder.function_pointer_locals.contains(&target.local);
                        assign_callable(builder, target, callable, pointer_storage, span)
                    }
                    PlanType::ClosureOnce(signature)
                    | PlanType::NativeClosureOnce(signature, ..)
                    | PlanType::BorrowingClosureOnce(signature) => {
                        // A call-once partial keeps its presence inputs in the binding, as a reusable one does.
                        let source = PlanType::ClosureOnce(signature.clone());
                        crate::partial_callables::retain_local_presence(builder, &target, &source)?;
                        move_closure(builder, target, callable, signature, true, span, false)
                    }
                    _ => {
                        let pointer_storage = builder.function_pointer_locals.contains(&target.local);
                        assign_callable(builder, target, callable, pointer_storage, span)
                    }
                };
            }
        }
        _ => {}
    }
    assign_stored_value(module, builder, target, value, span)
}

/// An abstract callable result can keep an owned adopter through a whole-local binding.
fn retained_callable_adopter(builder: &Builder, operand: &SourceOperand) -> Option<PlanType> {
    let SourceOperand::Place(read) = operand else {
        return None;
    };
    if !read.place.projection.is_empty() {
        return None;
    }
    let local = read.place.local_id()?;
    let checked = builder.checked_local_types.get(local.index())?;
    let ty = &builder.locals[table_position(builder.plan_local(local))].ty;
    matches!(
        (checked, ty),
        (incan_semantics_core::IncanType::Function { .. }, PlanType::Model(..))
    )
    .then(|| ty.clone())
}

/// Transfer the concrete result at its last use or copy a binding that keeps its current owner.
fn bind_retained_callable_adopter(
    builder: &mut Builder,
    target: Place,
    operand: &SourceOperand,
    carrier: PlanType,
    span: &SourceSpan,
) -> Result<(), String> {
    let SourceOperand::Place(read) = operand else {
        return Err("invalid retained callable adopter without a source place".into());
    };
    if target.projection != Projection::Whole {
        return Err("invalid retained callable adopter in a projected binding".into());
    }
    let source = scalar_place(builder, &read.place, span)?;
    let value = if read.last_use {
        read_place(source, true, span)
    } else {
        crate::checked_values::clone_nominal_operand(builder, source, span)?
    };
    builder.locals[table_position(target.local)].ty = carrier;
    replace_owned_destination(builder, target, RvalueKind::Use(value), span);
    Ok(())
}

/// Assign an ordinary stored value after callable construction and iteration-binding admission.
fn assign_stored_value(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: Place,
    value: &Rvalue,
    span: &SourceSpan,
) -> Result<(), String> {
    crate::static_generator_loans::propagate(builder, &target, value, span)?;
    match &builder.locals[table_position(target.local)].ty {
        ty if target.projection == Projection::Whole && is_owned_iterator(ty) => {
            let Rvalue::Use(SourceOperand::Place(read)) = value else {
                return Err("unsupported Body IR consuming iterator initialization".into());
            };
            if read.fact != OwnershipFact::Move {
                return Err("unsupported Body IR consuming iterator without retained taking".into());
            }
            let source = scalar_place(builder, &read.place, span)?;
            return initialize_owned_iterator(builder, &target, &source, span);
        }
        PlanType::ZipIteratorMutRef(..) => {
            let Rvalue::Use(SourceOperand::Place(read)) = value else {
                return Err("unsupported Body IR zip iterator initialization".into());
            };
            if read.fact != OwnershipFact::Borrow {
                return Err("unsupported Body IR zip iteration source ownership".into());
            }
            let source = list_root_place(builder, &read.place, span)?;
            return initialize_zip_iterator(builder, target, source, span);
        }
        PlanType::GeneratorMutRef(..) => {
            let Rvalue::Use(value) = value else {
                return Err("unsupported Body IR generator iterator initialization".into());
            };
            let source = operand_list_place(builder, value, span)?;
            let reference = generator_reference(builder, source, span)?;
            builder.emit(plan_assign(target, RvalueKind::Use(reference), span));
            return Ok(());
        }
        PlanType::SetRef(_) | PlanType::DictRef(..) | PlanType::ListRef(..) => {
            return iterator_assignment(builder, target, value, span);
        }
        PlanType::FrozenCollection(name, _) => {
            if builder.iteration_locals.contains(&target.local) {
                return iterator_assignment(builder, target, value, span);
            }
            if name == "FrozenList"
                && let Rvalue::Aggregate(AggregateKind::List, _) = value
            {
                return frozen_list_assignment(builder, target, value, span);
            }
        }
        _ => {}
    }
    let ty = place_type(&builder.locals, &target);
    if is_collection(&ty) {
        return collection_assignment(builder, target, value, span);
    }
    if is_list(&ty) {
        return list_assignment(builder, target, value, span);
    }
    if matches!(ty, PlanType::String | PlanType::StringRef) && builder.iteration_locals.contains(&target.local) {
        return crate::text_cursor::initialize_text_iterator(builder, target, value, span);
    }
    if ty == PlanType::String {
        return lower_string_assignment(builder, target, value, span);
    }
    if ty == PlanType::FrozenStr {
        let Rvalue::Use(operand) = value else {
            return Err("unsupported Body IR nonliteral FrozenStr assignment".into());
        };
        let converted = frozen_operand(builder, operand, span)?;
        builder.emit(plan_assign(target, RvalueKind::Use(converted), span));
        return Ok(());
    }
    if ty == PlanType::FrozenBytes {
        let converted = match value {
            Rvalue::Use(SourceOperand::Constant(constant)) => frozen_bytes_literal(builder, constant, span)?,
            Rvalue::Use(operand) => {
                let converted = scalar_operand(builder, operand, span)?;
                if value_type(builder, &converted)? != PlanType::FrozenBytes {
                    return Err("unsupported Body IR dynamic FrozenBytes assignment".into());
                }
                converted
            }
            _ => return Err("unsupported Body IR nonliteral FrozenBytes assignment".into()),
        };
        builder.emit(plan_assign(target, RvalueKind::Use(converted), span));
        return Ok(());
    }
    match value {
        Rvalue::ResultVariant(variant) => return lower_result_construction(builder, target, variant, span),
        Rvalue::Aggregate(AggregateKind::OptionSome, elements) => {
            return lower_option_construction(builder, target, elements, span);
        }
        Rvalue::Use(SourceOperand::Constant(SourceConstant::None)) => {
            return lower_none_assignment(builder, target, span);
        }
        Rvalue::Format(parts) => {
            return lower_format(builder, target, parts, span);
        }
        Rvalue::BinaryOp(operator, left, right) => match operator {
            BinOp::Pow => return lower_power_operator(builder, target, left, right, span),
            BinOp::And | BinOp::Or | BinOp::FloorDiv | BinOp::Mod => {
                let operation = crate::arithmetic_abi::ArithmeticCall::for_operator(*operator)
                    .ok_or("checked operator has no native arithmetic declaration")?;
                if matches!(operator, BinOp::And | BinOp::Or) {
                    return lower_boolean_operator(builder, target, left, right, operation, span);
                }
                return lower_numeric_helper(builder, target, left, right, operation, span);
            }
            _ => {
                if compare_models(builder, target.clone(), *operator, left, right, span)? {
                    return Ok(());
                }
            }
        },
        _ => {}
    }
    store_operation(module, builder, target, value, span)
}

/// Store a checked scalar, carrier or nominal operation at the destination's exact carrier.
fn store_operation(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: Place,
    value: &Rvalue,
    span: &SourceSpan,
) -> Result<(), String> {
    crate::iterator_methods::retain_adapter_move(builder, &target, value);
    let ty = place_type(&builder.locals, &target);
    let mut operation = scalar_rvalue(module, builder, value, &ty, span)?;
    if let RvalueKind::Use(operand) = operation {
        if numeric_carrier(&ty) {
            let source_type = value_type(builder, &operand)?;
            operation = if source_type != ty {
                if !numeric_carrier(&source_type) {
                    return Err("unsupported Body IR nonnumeric implicit conversion".into());
                }
                RvalueKind::NumericCast(operand, source_type, ty.clone())
            } else {
                RvalueKind::Use(operand)
            };
        } else {
            operation = RvalueKind::Use(boundary_plan_operand(builder, operand, &ty, span)?);
        }
    }
    track_rvalue_moves(builder, &operation);
    if integer_carrier(&ty) {
        operation = negation_as_subtraction(operation, &ty, span)?;
        if builder.program.overflow_checks && is_checked_int_operation(&operation) {
            return lower_checked_int_assignment(builder, target, operation, span);
        }
    }
    if matches!(ty, PlanType::Parameter(..) | PlanType::Applied(..)) || is_nominal_type(&ty) || is_future(&ty) {
        replace_owned_destination(builder, target, operation, span);
        return Ok(());
    }
    builder.emit(plan_assign(target.clone(), operation, span));
    validate_exact_float(builder, &target, span)?;
    Ok(())
}

/// Consume a checked exclusive pattern binding as a view of its polled element. Only a whole binding can change its
/// frame carrier; a later field write must keep the owner and its earlier assignments intact.
fn in_place_iteration_binding(
    builder: &mut Builder,
    destination: &Place,
    value: &Rvalue,
    span: &SourceSpan,
) -> Result<bool, String> {
    if destination.projection != Projection::Whole || builder.iteration_locals.contains(&destination.local) {
        return Ok(false);
    }
    let Rvalue::Use(SourceOperand::Place(read)) = value else {
        return Ok(false);
    };
    if read.fact != OwnershipFact::MutBorrow {
        return Ok(false);
    }
    // RFC 164: an exclusive borrow bound to one a list stores reborrows what the stored borrow names.
    if let Some(reference) = crate::element_borrows::reborrow_stored_element(builder, &read.place, span)? {
        builder.locals[table_position(destination.local)].ty = place_type(&builder.locals, &reference);
        builder.emit(plan_assign(
            destination.clone(),
            RvalueKind::Use(read_place(reference, true, span)),
            span,
        ));
        if !builder.in_place_items.contains(&destination.local) {
            builder.in_place_items.push(destination.local);
        }
        return Ok(true);
    }
    let mut source = if is_element_place(builder, &read.place)? {
        mutable_element_place(builder, &read.place, span)?
    } else {
        scalar_place(builder, &read.place, span)?
    };
    if is_list(&place_type(&builder.locals, &source)) {
        let reference = list_borrow(builder, source, true, span)?;
        builder.locals[table_position(destination.local)].ty = value_type(builder, &reference)?;
        builder.emit(plan_assign(destination.clone(), RvalueKind::Use(reference), span));
    } else {
        // An indexed element accessor returns a reference; pattern binding reborrows its retained value.
        match place_type(&builder.locals, &source) {
            PlanType::ModelMutRef(owner, name) => {
                source = dereferenced_place(&source, PlanType::Model(owner, name), span)?;
            }
            PlanType::TupleMutRef(elements) => {
                source = dereferenced_place(&source, PlanType::Tuple(elements), span)?;
            }
            _ => {}
        }
        bind_payload_in_place(builder, destination.local, source, span)?;
    }
    if !builder.in_place_items.contains(&destination.local) {
        builder.in_place_items.push(destination.local);
    }
    Ok(true)
}

/// Rewrite integer negation with a zero of its exact carrier so the unit's subtraction policy applies.
fn negation_as_subtraction(operation: RvalueKind, ty: &PlanType, span: &SourceSpan) -> Result<RvalueKind, String> {
    match operation {
        RvalueKind::Unary(UnaryOp::Negate, operand) => Ok(RvalueKind::Binary(
            BinaryOp::Subtract,
            literal(numeric_zero(ty)?, span),
            operand,
        )),
        _ => Ok(operation),
    }
}

/// Identify addition, subtraction and multiplication, whose overflow follows the unit's selected policy.
fn is_checked_int_operation(operation: &RvalueKind) -> bool {
    matches!(
        operation,
        RvalueKind::Binary(BinaryOp::Add | BinaryOp::Subtract | BinaryOp::Multiply, _, _)
    )
}

/// Lower an overflow-checked integer operation the way rustc's own MIR does.
///
/// The operation writes a (value, overflowed) pair; an overflow assertion branches to a panic (unwinding through the
/// current owners' cleanup) or continues, and only then is the value copied into the destination.
fn lower_checked_int_assignment(
    builder: &mut Builder,
    target: Place,
    operation: RvalueKind,
    span: &SourceSpan,
) -> Result<(), String> {
    let RvalueKind::Binary(operator, left, right) = operation.clone() else {
        return Err("checked integer lowering expects a binary operation".into());
    };
    let pair = plan_index(builder.locals.len());
    let ty = place_type(&builder.locals, &target);
    let (pair_type, projection) = match sized_numeric(&ty) {
        Some(kind) => {
            let value = sized_plan_type(&kind);
            (PlanType::CheckedNumeric(kind), Projection::NumericValue(value))
        }
        None => (PlanType::CheckedInt, Projection::Value),
    };
    builder.locals.push(Local {
        ty: pair_type,
        span: span.clone(),
    });
    builder.emit(plan_assign(plan_place(pair, span), operation, span));
    let next_block = builder.new_block(span);
    let flag = read_place(
        Place {
            local: pair,
            projection: Projection::Overflow,
            span: span.clone(),
        },
        false,
        span,
    );
    let cleanup = cleanup_exit(builder, span);
    let assertion = TerminatorKind::AssertOverflow(flag, operator, left, right, next_block, Unwind::Cleanup(cleanup));
    builder.finish(assertion, span);
    builder.select(next_block);
    let result = read_place(
        Place {
            local: pair,
            projection,
            span: span.clone(),
        },
        false,
        span,
    );
    builder.emit(plan_assign(target, RvalueKind::Use(result), span));
    Ok(())
}

/// Evaluate a replacement before reborrowing checked element storage, then write its last index or structural field.
fn element_assignment(
    module: &BodyIrModule,
    builder: &mut Builder,
    destination: &SourcePlace,
    value: &Rvalue,
    span: &SourceSpan,
) -> Result<(), String> {
    let ty = element_place_type(builder, destination)?;
    if is_exclusive_borrow(&ty) {
        return exclusive_view_element_assignment(module, builder, destination, value, &ty, span);
    }
    let replacement = temporary(builder, ty.clone(), span);
    lower_local_assignment(module, builder, replacement.clone(), None, value, span)?;
    let owned = builder.owned.contains(&replacement.local);
    let argument = element_plan_operand(builder, read_place(replacement, owned, span), &ty, span)?;
    // A loop that changes the value of its own key replaces the value its walk lends, with no lookup.
    if let Some(target) = crate::hashed_walks::walked_target(builder, destination, span)? {
        write_replacement(builder, target, &ty, argument, span);
        return Ok(());
    }
    let last = destination.projection.len() - 1;
    let container_type = element_prefix_type(builder, destination, last)?;
    if let PlaceElem::Index(index) = &destination.projection[last] {
        if is_list(&container_type) {
            let subscript = scalar_operand(builder, index, span)?;
            let container = mutable_element_prefix(builder, destination, last, span)?;
            return set_list_element(builder, container, subscript, argument, span);
        }
        if is_collection(&container_type) {
            let types = collection_arguments(&container_type);
            if types.len() != 2 {
                return Err("unsupported Body IR set indexing assignment".into());
            }
            let subscript = element_operand(builder, index, &types[0], span)?;
            let container = mutable_element_prefix(builder, destination, last, span)?;
            return insert_collection(builder, &container, vec![subscript, argument], span);
        }
    }
    let target = mutable_element_place(builder, destination, span)?;
    write_replacement(builder, target, &ty, argument, span);
    Ok(())
}

/// Replace an owned destination's old value, or overwrite a plain one.
fn write_replacement(builder: &mut Builder, target: Place, ty: &PlanType, argument: Operand, span: &SourceSpan) {
    let operation = RvalueKind::Use(argument);
    if matches!(ty, PlanType::String | PlanType::Parameter(..) | PlanType::Applied(..))
        || is_owned_list(ty)
        || is_owned_collection(ty)
        || is_nominal_type(ty)
    {
        replace_owned_destination(builder, target, operation, span);
    } else {
        builder.emit(plan_assign(target, operation, span));
    }
}

/// Replace the referent reached through a stored exclusive view without replacing or moving the list's reference slot.
fn exclusive_view_element_assignment(
    module: &BodyIrModule,
    builder: &mut Builder,
    destination: &SourcePlace,
    value: &Rvalue,
    reference_type: &PlanType,
    span: &SourceSpan,
) -> Result<(), String> {
    let (referent, writable) = reference_contract(reference_type)?;
    if !writable {
        return Err("unsupported Body IR write through a shared stored view".into());
    }
    let replacement = temporary(builder, referent.clone(), span);
    lower_local_assignment(module, builder, replacement.clone(), None, value, span)?;
    let owned = builder.owned.contains(&replacement.local);
    let argument = element_plan_operand(builder, read_place(replacement, owned, span), &referent, span)?;
    let slot_reference = mutable_element_place(builder, destination, span)?;
    let stored_reference = dereferenced_place(&slot_reference, reference_type.clone(), span)?;
    let target = dereferenced_place(&stored_reference, referent.clone(), span)?;
    write_replacement(builder, target, &referent, argument, span);
    Ok(())
}

/// Store an authenticated function item, registering its name before anything can observe it.
fn assign_function_item(
    builder: &mut Builder,
    target: Place,
    (name, ty, declaration_name): FunctionItem,
    span: &SourceSpan,
) -> Result<(), String> {
    if target.projection != Projection::Whole {
        return Err("unsupported Body IR projected function-item construction".into());
    }
    if is_owned_callable(&place_type(&builder.locals, &target)) {
        let held = temporary(builder, ty, span);
        let callee = function_item_callee(builder, &name, span);
        builder.emit(plan_assign(held.clone(), RvalueKind::FunctionItem(callee), span));
        register_callable_item(
            builder,
            read_place(held.clone(), false, span),
            &name,
            &declaration_name,
            span,
        )?;
        return assign_callable(builder, target, read_place(held, false, span), false, span);
    }
    builder.locals[table_position(target.local)].ty = ty;
    let callee = function_item_callee(builder, &name, span);
    builder.emit(plan_assign(target.clone(), RvalueKind::FunctionItem(callee), span));
    register_callable_item(builder, read_place(target, false, span), &name, &declaration_name, span)
}
