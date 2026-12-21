//! Mutate a checked projection while holding the static owner's exclusive guard.

use incan_mir_plan_native::{
    CalleeKind, Constant, Function, Local, Operand, OperandKind, Parameter, Place, PlanType, RvalueKind, SourceSpan,
    TerminatorKind, assign as plan_assign, place as plan_place,
};
use incan_semantics_core::body_ir::{
    ArgumentElement, BodyIrModule, GlobalWritePolicy, LocalId, Operand as SourceOperand, OwnershipFact,
    Place as SourcePlace, PlaceElem, Rvalue,
};

use crate::assignments::{lower_assignment, lower_local_assignment};
use crate::checked_values::scalar_place;
use crate::closure_lifting::synthesize;
use crate::computed_statics::{
    guarded_static_call, has_native_static_cell, initialize_module_statics, is_computed_static, static_owner,
};
use crate::decls::static_slot;
use crate::element_borrows::mutable_element_place;
use crate::element_places::{is_element_place, projected_type};
use crate::explicit_arguments::reference_contract;
use crate::frame::{
    Builder, drop_all_owned, forget_owned, literal, place_type, read_place, temporary, terminate_call, value_type,
};
use crate::layout_types::mutable_receiver_type;
use crate::list_values::value_operand;
use crate::plan_indices::plan_index;
use crate::static_storage::{computed_static_type, snapshot_owns, static_carrier};
use crate::string_input::{SyntheticFrame, synthetic_builder};
use crate::tuples::is_tuple_type;
use crate::type_parameters::merge_instance_requests;

/// Select a projected static receiver only after its mutable access was proved in Body IR.
pub(crate) fn mutable_receiver(arguments: &[ArgumentElement]) -> Result<Option<&SourcePlace>, String> {
    let Some(SourceOperand::Place(read)) = arguments.first().and_then(ArgumentElement::as_one) else {
        return Ok(None);
    };
    if read.place.global().is_none() || read.place.projection.is_empty() {
        return Ok(None);
    }
    if read.fact != OwnershipFact::MutBorrow {
        return Err("unsupported Body IR projected static without checked mutable access".into());
    }
    Ok(Some(&read.place))
}

/// Invoke an existing collection operation on the actual field or element, under the root's guard.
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
    project_mutation(builder, source, operands, result, span, |frame, place, inputs| {
        let receiver = if is_element_place(frame, &place)? {
            mutable_element_place(frame, &place, span)?
        } else {
            scalar_place(frame, &place, span)?
        };
        let operands = inputs
            .into_iter()
            .map(|(local, fact)| {
                read_place(
                    plan_place(i64::from(local.0) + 1, span),
                    fact == OwnershipFact::Move,
                    span,
                )
            })
            .collect();
        operation(frame, receiver, operands, plan_place(0, span))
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
    let (callee, operands) = project_mutation(
        builder,
        destination,
        vec![read_place(replacement, owned, span)],
        PlanType::Unit,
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

/// Supply a checked local projection rooted at the guard's exclusive parameter. Runtime subscripts and operands
/// enter the accessor as parameters, so evaluating them cannot reenter the guard or move the static's contents.
fn project_mutation(
    builder: &mut Builder,
    source: &SourcePlace,
    inputs: Vec<Operand>,
    result: PlanType,
    span: &SourceSpan,
    lower: impl FnOnce(&mut Builder, SourcePlace, Vec<(LocalId, OwnershipFact)>) -> Result<(), String>,
) -> Result<(CalleeKind, Vec<Operand>), String> {
    let global = source.global().ok_or("missing Body IR static projection identity")?;
    let slot = static_slot(&builder.program.statics, global)?;
    let declaration = &builder.program.statics[slot];
    if global.write_policy == GlobalWritePolicy::ReadOnly || !has_native_static_cell(declaration) {
        return Err("unsupported Body IR projected static write policy".into());
    }
    let initializes = is_computed_static(declaration);
    let owner = static_owner(declaration);
    let root = static_carrier(builder, global)?;
    let root_parameter = mutable_receiver_type(root.clone())?;
    let original_count = inputs.len();
    let mut operands = inputs;
    let place = projection_inputs(builder, source, root, &mut operands, span)?;
    let name = format!(
        "{}__incan_projected_write{}",
        builder.name,
        builder.static_helper_suffix(slot)
    );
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
    frame.native_claims = builder.lend_claims();
    frame.new_block(span);
    lower(&mut frame, place, slots.into_iter().take(original_count).collect())?;
    forget_owned(&mut frame, 0);
    drop_all_owned(&mut frame, span);
    frame.finish(TerminatorKind::Return, span);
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
    Ok((guarded_static_call(builder, slot, name, true)?, operands))
}

/// Keep structural tuple ordinals and pass every dynamic subscript exactly once.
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
                let evaluated = value_operand(builder, index, span)?;
                let fact = input_fact(&evaluated, &value_type(builder, &evaluated)?);
                operands.push(evaluated);
                let slot = local_id(operands.len())?;
                PlaceElem::Index(Box::new(SourceOperand::place(
                    SourcePlace::from_local(slot),
                    fact,
                    true,
                )))
            }
            _ => step.clone(),
        };
        container = projected;
        place.projection.push(step);
    }
    Ok(place)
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
