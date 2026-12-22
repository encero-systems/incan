//! Change a static in its own storage while holding its exclusive guard: its whole collection, or a field or element
//! that a checked projection reaches. Read a list in its own storage in the same way, under the shared guard. Nothing
//! else is copied out of the static or back into it.

use incan_mir_plan_native::{
    CalleeKind, Constant, ExternalFunction, Function, ListLeaf, Local, Operand, OperandKind, Parameter, Place,
    PlanType, RvalueKind, SourceSpan, TerminatorKind, assign as plan_assign, place as plan_place, tuple_element_type,
};
use incan_semantics_core::body_ir::{
    ArgumentElement, BodyIrModule, GlobalWritePolicy, LocalId, Operand as SourceOperand, OwnershipFact,
    Place as SourcePlace, PlaceElem, Rvalue,
};

use crate::assignments::{lower_assignment, lower_local_assignment};
use crate::checked_values::scalar_place;
use crate::closure_lifting::synthesize;
use crate::collections::collection_arguments;
use crate::computed_statics::{
    guarded_static_call, has_native_static_cell, initialize_module_statics, is_computed_static, static_owner,
};
use crate::decls::static_slot;
use crate::element_borrows::{mutable_element_place, shared_element_place};
use crate::element_places::{is_element_place, projected_type};
use crate::explicit_arguments::reference_contract;
use crate::frame::{
    Builder, drop_all_owned, forget_owned, literal, place_type, read_place, temporary, terminate_call, value_type,
};
use crate::layout_types::{mutable_receiver_type, shared_receiver_type};
use crate::list_methods::materialized_receiver;
use crate::list_values::{list_borrow, value_operand};
use crate::lists::list_element;
use crate::numerics::numeric_carrier;
use crate::operand_borrows::list_slice_view;
use crate::plan_indices::plan_index;
use crate::static_storage::{computed_static_type, snapshot_owns, static_carrier};
use crate::string_input::{SyntheticFrame, synthetic_builder};
use crate::tuples::is_tuple_type;
use crate::type_parameters::merge_instance_requests;

/// Select the static, or the field or element of a static, that a collection operation changes in its storage, only
/// after its mutable access was proved in Body IR.
pub(crate) fn mutable_receiver(arguments: &[ArgumentElement]) -> Result<Option<&SourcePlace>, String> {
    let Some(SourceOperand::Place(read)) = arguments.first().and_then(ArgumentElement::as_one) else {
        return Ok(None);
    };
    if read.place.global().is_none() {
        return Ok(None);
    }
    if read.fact != OwnershipFact::MutBorrow {
        return Err("unsupported Body IR static collection change without checked mutable access".into());
    }
    Ok(Some(&read.place))
}

/// Invoke an existing collection operation on the actual collection in storage, under the root's guard. Its other
/// operands are already evaluated, so an operand that reads the same static has read it before the change.
pub(crate) fn mutate_collection(
    builder: &mut Builder,
    source: &SourcePlace,
    operands: Vec<Operand>,
    output: Place,
    span: &SourceSpan,
    operation: impl FnOnce(&mut Builder, Place, Vec<Operand>, Place) -> Result<(), String>,
) -> Result<(), String> {
    let result = place_type(&builder.locals, &output);
    let (callee, operands) = prepare_projected_method(builder, source, operands, result.clone(), span, operation)?;
    let output_local = output.local;
    terminate_call(builder, callee, operands, output, span);
    if snapshot_owns(&result) && reference_contract(&result).is_err() {
        builder.owned.push(output_local);
    }
    Ok(())
}

/// Prepare the guard call for a method whose receiver is a projected place.
/// The caller retains responsibility for publishing the method's ordinary result.
pub(crate) fn prepare_projected_method(
    builder: &mut Builder,
    source: &SourcePlace,
    operands: Vec<Operand>,
    result: PlanType,
    span: &SourceSpan,
    operation: impl FnOnce(&mut Builder, Place, Vec<Operand>, Place) -> Result<(), String>,
) -> Result<(CalleeKind, Vec<Operand>), String> {
    project_access(builder, source, operands, result, true, span, |frame, place, inputs| {
        let receiver = if is_element_place(frame, &place)? {
            mutable_element_place(frame, &place, span)?
        } else {
            scalar_place(frame, &place, span)?
        };
        operation(frame, receiver, accessor_operands(inputs, span), plan_place(0, span))
    })
}

/// Evaluate the value outside the guard and then use the ordinary checked assignment on the protected place.
pub(crate) fn write_projected_static(
    module: &BodyIrModule,
    builder: &mut Builder,
    destination: &SourcePlace,
    value: &Rvalue,
    span: &SourceSpan,
) -> Result<(), String> {
    let global = destination.global().ok_or("missing Body IR static write identity")?;
    let ty = computed_static_type(builder, destination, global)?;
    let replacement = temporary(builder, ty, span);
    lower_local_assignment(module, builder, replacement.clone(), None, value, span)?;
    let owned = builder.owned.contains(&replacement.local);
    let output = temporary(builder, PlanType::Unit, span);
    let (callee, operands) = project_access(
        builder,
        destination,
        vec![read_place(replacement, owned, span)],
        PlanType::Unit,
        true,
        span,
        |frame, place, inputs| {
            let &[(local, fact)] = inputs.as_slice() else {
                return Err("invalid projected static assignment arity".into());
            };
            let value = SourceOperand::place(SourcePlace::from_local(local), fact, true);
            lower_assignment(module, frame, &place, &Rvalue::Use(value), span)?;
            frame.emit(plan_assign(
                plan_place(0, span),
                RvalueKind::Use(literal(Constant::Unit, span)),
                span,
            ));
            Ok(())
        },
    )?;
    terminate_call(builder, callee, operands, output, span);
    Ok(())
}

/// A list in a static, or in a field or element of one, that a read-only operation reads in its storage.
pub(crate) struct ObservedList<'a> {
    source: &'a SourcePlace,
    pub(crate) leaf: ListLeaf,
    pub(crate) depth: i64,
}

impl ObservedList<'_> {
    /// The type of the list's elements.
    pub(crate) fn element(&self) -> PlanType {
        list_element(&self.leaf, self.depth)
    }
}

/// Select the static's list that a call reads as its first argument.
pub(crate) fn observed_list<'a>(
    builder: &Builder,
    arguments: &'a [ArgumentElement],
) -> Result<Option<ObservedList<'a>>, String> {
    let Some(SourceOperand::Place(read)) = arguments.first().and_then(ArgumentElement::as_one) else {
        return Ok(None);
    };
    let Some(global) = read.place.global() else {
        return Ok(None);
    };
    let slot = static_slot(&builder.program.statics, global)?;
    if !has_native_static_cell(&builder.program.statics[slot]) {
        return Ok(None);
    }
    Ok(match computed_static_type(builder, &read.place, global)? {
        PlanType::List(leaf, depth) => Some(ObservedList {
            source: &read.place,
            leaf,
            depth,
        }),
        _ => None,
    })
}

/// As [`observed_list`], for an operation that compares elements. An authored equality may itself reach the static, so
/// only a list whose elements compare without one is compared under the guard.
pub(crate) fn searched_list<'a>(
    builder: &Builder,
    arguments: &'a [ArgumentElement],
) -> Result<Option<ObservedList<'a>>, String> {
    Ok(observed_list(builder, arguments)?.filter(|list| compares_natively(&list.element())))
}

/// Report whether two values of `ty` compare without running authored code: a model or an enum can declare its
/// equality.
fn compares_natively(ty: &PlanType) -> bool {
    match ty {
        PlanType::String | PlanType::Bool => true,
        PlanType::List(leaf, depth) => compares_natively(&list_element(leaf, *depth)),
        PlanType::Set(_) | PlanType::Dict(..) => collection_arguments(ty).iter().all(compares_natively),
        PlanType::Tuple(elements) => elements
            .iter()
            .all(|element| compares_natively(&tuple_element_type(element))),
        _ => numeric_carrier(ty),
    }
}

/// Read a static's list through one native operation under the shared guard, without copying the list. The operation
/// takes the list, or a slice of it, and then the operands, which are already evaluated.
pub(crate) fn observe_list(
    builder: &mut Builder,
    list: &ObservedList<'_>,
    declaration: ExternalFunction,
    operands: Vec<Operand>,
    output: Place,
    span: &SourceSpan,
) -> Result<(), String> {
    let result = place_type(&builder.locals, &output);
    let (callee, operands) = project_access(
        builder,
        list.source,
        operands,
        result,
        false,
        span,
        |frame, place, inputs| {
            let receiver = if is_element_place(frame, &place)? {
                match shared_element_place(frame, &place, span)? {
                    Some(receiver) => receiver,
                    None => materialized_receiver(frame, &place, span)?,
                }
            } else {
                scalar_place(frame, &place, span)?
            };
            let mut reference = list_borrow(frame, receiver, false, span)?;
            if matches!(declaration.parameters.first(), Some(PlanType::SliceRef(_))) {
                reference = list_slice_view(frame, reference, &[list.element()], false, span)?;
            }
            let mut arguments = vec![reference];
            arguments.extend(accessor_operands(inputs, span));
            frame
                .claim_declared(declaration, span)?
                .emit_result(frame, arguments, plan_place(0, span), span)
        },
    )?;
    terminate_call(builder, callee, operands, output, span);
    Ok(())
}

/// Read the operands that an accessor received as its parameters.
fn accessor_operands(inputs: Vec<(LocalId, OwnershipFact)>, span: &SourceSpan) -> Vec<Operand> {
    inputs
        .into_iter()
        .map(|(local, fact)| {
            read_place(
                plan_place(i64::from(local.0) + 1, span),
                fact == OwnershipFact::Move,
                span,
            )
        })
        .collect()
}

/// Supply a checked local projection rooted at the guard's parameter, exclusive or shared. Runtime subscripts and
/// operands enter the accessor as parameters, so evaluating them cannot reenter the guard or move the static's
/// contents.
fn project_access(
    builder: &mut Builder,
    source: &SourcePlace,
    inputs: Vec<Operand>,
    result: PlanType,
    exclusive: bool,
    span: &SourceSpan,
    lower: impl FnOnce(&mut Builder, SourcePlace, Vec<(LocalId, OwnershipFact)>) -> Result<(), String>,
) -> Result<(CalleeKind, Vec<Operand>), String> {
    let global = source.global().ok_or("missing Body IR static projection identity")?;
    let slot = static_slot(&builder.program.statics, global)?;
    let declaration = &builder.program.statics[slot];
    if (exclusive && global.write_policy == GlobalWritePolicy::ReadOnly) || !has_native_static_cell(declaration) {
        return Err("unsupported Body IR projected static access policy".into());
    }
    let initializes = is_computed_static(declaration);
    let owner = static_owner(declaration);
    let root = static_carrier(builder, global)?;
    let root_parameter = if exclusive {
        mutable_receiver_type(root.clone())?
    } else {
        shared_receiver_type(root.clone())?
    };
    let original_count = inputs.len();
    let mut operands = inputs;
    let place = projection_inputs(builder, source, root, &mut operands, span)?;
    let operation = if exclusive { "write" } else { "read" };
    let suffix = builder.static_helper_suffix(slot);
    let name = format!("{}__incan_projected_{operation}{suffix}", builder.name);
    let mut types = vec![root_parameter];
    for operand in &operands {
        types.push(value_type(builder, operand)?);
    }
    let parameters = types
        .into_iter()
        .enumerate()
        .map(|(slot, ty)| Parameter {
            name: format!("__incan_input_{slot}"),
            ty,
            span: span.clone(),
        })
        .collect::<Vec<_>>();
    let locals = std::iter::once(&result)
        .chain(parameters.iter().map(|param| &param.ty))
        .map(|ty| Local {
            ty: ty.clone(),
            span: span.clone(),
        })
        .collect();
    let mut owned = Vec::new();
    let mut slots = Vec::new();
    for (index, operand) in operands.iter().enumerate() {
        let ty = &parameters[index + 1].ty;
        let fact = input_fact(operand, ty);
        let id = local_id(index + 1)?;
        if fact == OwnershipFact::Move && reference_contract(ty).is_err() {
            owned.push(i64::from(id.0) + 1);
        }
        slots.push((id, fact));
    }
    let frame = SyntheticFrame {
        locals,
        parameter_count: plan_index(parameters.len()),
        owned,
        file: builder.file.clone(),
        module_identity: builder.module_identity.clone(),
        unions: builder.unions.clone(),
        intrinsics: builder.intrinsics.clone(),
        name: name.clone(),
    };
    let mut frame = synthetic_builder(builder.program.clone(), frame);
    frame.new_block(span);
    lower(&mut frame, place, slots.into_iter().take(original_count).collect())?;
    forget_owned(&mut frame, 0);
    drop_all_owned(&mut frame, span);
    frame.finish(TerminatorKind::Return, span);
    builder.adopt_carriers(&mut frame);
    merge_instance_requests(&mut builder.instances, frame.instances);
    builder.externals.extend(frame.externals);
    builder.synthesized.extend(frame.synthesized);
    builder.guarded_methods.append(&mut frame.guarded_methods);
    synthesize(
        builder,
        Function::new(
            name.clone(),
            parameters,
            result,
            frame.locals,
            frame.blocks,
            span.clone(),
        ),
    );
    if initializes {
        initialize_module_statics(builder, &owner, span)?;
    }
    Ok((guarded_static_call(builder, slot, name, exclusive)?, operands))
}

/// Keep structural tuple ordinals and pass every dynamic index or slice component exactly once. Source locals belong
/// to the caller; the guarded frame must refer only to its own remapped input slots.
fn projection_inputs(
    builder: &mut Builder,
    source: &SourcePlace,
    mut container: PlanType,
    operands: &mut Vec<Operand>,
    span: &SourceSpan,
) -> Result<SourcePlace, String> {
    let mut place = SourcePlace::from_local(LocalId(0));
    for step in &source.projection {
        let projected = projected_type(builder, container.clone(), step)?;
        let step = match step {
            PlaceElem::Index(index) if !is_tuple_type(&container) => {
                PlaceElem::Index(Box::new(projection_input(builder, index, operands, span)?))
            }
            PlaceElem::Slice { start, end, step } => PlaceElem::Slice {
                start: projection_bound(builder, start, operands, span)?,
                end: projection_bound(builder, end, operands, span)?,
                step: projection_bound(builder, step, operands, span)?,
            },
            _ => step.clone(),
        };
        container = projected;
        place.projection.push(step);
    }
    Ok(place)
}

/// Evaluate a projected operation's caller operand before locking and bind it to a synthetic frame input.
fn projection_input(
    builder: &mut Builder,
    value: &SourceOperand,
    operands: &mut Vec<Operand>,
    span: &SourceSpan,
) -> Result<SourceOperand, String> {
    let evaluated = value_operand(builder, value, span)?;
    let fact = input_fact(&evaluated, &value_type(builder, &evaluated)?);
    operands.push(evaluated);
    let slot = local_id(operands.len())?;
    Ok(SourceOperand::place(SourcePlace::from_local(slot), fact, true))
}

/// Preserve omitted and constant slice bounds; capture every caller-local component in the caller's frame.
fn projection_bound(
    builder: &mut Builder,
    value: &Option<Box<SourceOperand>>,
    operands: &mut Vec<Operand>,
    span: &SourceSpan,
) -> Result<Option<Box<SourceOperand>>, String> {
    match value.as_deref() {
        None => Ok(None),
        Some(SourceOperand::Constant(_)) => Ok(value.clone()),
        Some(value) => Ok(Some(Box::new(projection_input(builder, value, operands, span)?))),
    }
}

/// Transfer owned values and exclusive references while retaining ordinary native copies.
fn input_fact(operand: &Operand, ty: &PlanType) -> OwnershipFact {
    if matches!(operand.kind, OperandKind::Move(_))
        && (snapshot_owns(ty) || reference_contract(ty).is_ok_and(|(_, exclusive)| exclusive))
    {
        OwnershipFact::Move
    } else {
        OwnershipFact::Copy
    }
}

/// Keep synthetic Body IR local IDs within their native index representation.
fn local_id(index: usize) -> Result<LocalId, String> {
    u32::try_from(index)
        .map(LocalId)
        .map_err(|_| "too many projected static inputs".into())
}
