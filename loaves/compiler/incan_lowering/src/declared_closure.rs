//! Emit a closure from its placed evaluator and declared capture instructions.

use incan_mir_plan_native::operation_recipe::{
    OperandAccess, OperandSource, OperationOperand, OperationResult, OperationRoute,
};
use incan_mir_plan_native::{Callee, CalleeKind, Place, PlanType, RvalueKind, SourceSpan, assign as plan_assign};
use incan_semantics_core::body_ir::{BodyIrModule, Operand as SourceOperand, OwnershipFact};

use super::{ClosureExpression, assign_callable, capture_operand, construct_environment, lift_closure, synthesize};
use crate::frame::{Builder, read_place, temporary, value_type};
use crate::partial_callables::{default_flags, record_partial};
use crate::plan_indices::{plan_index, table_position};

/// Bind the exact placed evaluator before generating its closure object or pointer.
pub(super) fn lower_declared_closure(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: Place,
    closure: &ClosureExpression<'_>,
    claim: &crate::operation_cursor::OperationClaim,
    span: &SourceSpan,
) -> Result<(), String> {
    use crate::closure_evaluator::LiftedDeclaration;
    use internal_models_native::namespace_operation_sites::LexicalComponent;

    let recipe = claim.recipe();
    let (OperationRoute::Closure(binding), OperationResult::Local(result)) = (&recipe.route, &recipe.result) else {
        return Err("closure binding has another native operation recipe".into());
    };
    let capture_count = recipe.operands.len();
    if target.local != plan_index(*result) + 1 || capture_count != closure.captures.len() {
        return Err("checked closure binding disagrees with its result or capture layout".into());
    }
    for (instruction, value) in recipe.operands.iter().zip(closure.captures) {
        verify_capture(instruction, value)?;
    }
    claim.verify_evaluator(binding.evaluator, LexicalComponent::Evaluator)?;
    let evaluator = builder.recipe_helper(claim.effects(), binding.evaluator)?;
    let LiftedDeclaration::Evaluator(evaluator) = evaluator.as_ref() else {
        return Err("checked closure binding has a mismatched evaluator declaration".into());
    };
    let abi = evaluator.signature();
    if abi.parameters.len() != capture_count + closure.parameters.len() || !evaluator.scope_issued {
        return Err("checked closure binding disagrees with its evaluator scope or arity".into());
    }
    let (captures, parameters) = abi.parameters.split_at(capture_count);
    let constructor = binding
        .constructor
        .map(|effect| builder.recipe_helper(claim.effects(), effect))
        .transpose()?;
    let constructor = match constructor.as_deref() {
        Some(LiftedDeclaration::Constructor(constructor))
            if constructor
                .signature()
                .parameters
                .iter()
                .map(|parameter| &parameter.ty)
                .eq(captures.iter().map(|parameter| &parameter.ty)) =>
        {
            Some(constructor)
        }
        Some(_) => return Err("checked closure binding has a mismatched environment declaration".into()),
        None if capture_count == 0 => None,
        None => return Err("checked closure binding has no capture environment".into()),
    };
    let mut operands = Vec::with_capacity(capture_count);
    let instructions = recipe.operands.iter().zip(closure.captures).zip(closure.capture_locals);
    for (((instruction, value), &binding), carrier) in instructions.zip(captures) {
        // A retained loan is lent from its checked place, field path included; a scalar is copied or moved whole.
        let (value, ty) = match instruction.access {
            OperandAccess::Shared | OperandAccess::Exclusive => capture_operand(builder, value, binding, span)?,
            _ => {
                let value = crate::checked_values::scalar_operand(builder, value, span)?;
                let ty = value_type(builder, &value)?;
                (value, ty)
            }
        };
        if ty != carrier.ty {
            return Err("checked closure capture disagrees with its declared carrier".into());
        }
        operands.push(value);
    }
    let (locals, blocks) = lift_closure(module, builder, evaluator, capture_count, closure)?;
    synthesize(builder, evaluator.finish_borrowed(locals, blocks));
    let signature = parameters
        .iter()
        .map(|parameter| parameter.ty.clone())
        .chain(std::iter::once(abi.return_type.clone()))
        .collect();
    if let Some(constructor) = constructor {
        return construct_environment(
            builder,
            target,
            constructor.lower_borrowed(),
            captures.iter().map(|capture| &capture.ty),
            operands,
            signature,
            default_flags(closure.parameters),
            span,
        );
    }
    bind_closure_item(builder, target, abi.name.to_owned(), signature, binding.pointer, span)
}

/// Check the exact written capture local and its copy, move or loan instruction before materializing any
/// environment input. A copied or moved scalar is the whole local; a loan may select a field of it.
fn verify_capture(instruction: &OperationOperand, value: &SourceOperand) -> Result<(), String> {
    let SourceOperand::Place(read) = value else {
        return Err("checked closure capture has a mismatched input position or access".into());
    };
    let source = match (&instruction.access, read.fact) {
        (OperandAccess::Copy, OwnershipFact::Copy) | (OperandAccess::Move, OwnershipFact::Move) => {
            crate::nominal_frames::whole_slot(&read.place)
        }
        (OperandAccess::Shared, OwnershipFact::Borrow) | (OperandAccess::Exclusive, OwnershipFact::MutBorrow) => {
            read.place.local_id().map(|local| local.index())
        }
        _ => None,
    };
    match (&instruction.source, source) {
        (OperandSource::Local(expected), Some(source)) if source == *expected => Ok(()),
        _ => Err("checked closure capture has a mismatched input position or access".into()),
    }
}

/// Identify the direct scalar binding shape when a prepared closure operation is missing.
pub(super) fn selects_scalar_captures(builder: &Builder, closure: &ClosureExpression<'_>) -> bool {
    closure
        .captures
        .iter()
        .zip(closure.capture_locals)
        .all(|(value, binding)| {
            matches!(value, SourceOperand::Place(read)
            if crate::nominal_frames::whole_slot(&read.place).is_some()
                && matches!(read.fact, OwnershipFact::Copy | OwnershipFact::Move))
                && builder
                    .locals
                    .get(table_position(builder.plan_local(*binding)))
                    .is_some_and(|local| {
                        matches!(
                            local.ty,
                            PlanType::Int | PlanType::Float | PlanType::Bool | PlanType::Unit
                        )
                    })
        })
}

/// Bind the already emitted evaluator as a named function item or a concrete function pointer.
pub(super) fn bind_closure_item(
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
    record_partial(builder, target.local, Vec::new());
    builder.emit(plan_assign(target, item, span));
    Ok(())
}
