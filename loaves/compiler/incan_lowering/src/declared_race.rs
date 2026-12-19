//! Emit a race through the chosen constructor and evaluator declarations.

use incan_mir_plan_native::operation_recipe::{
    OperandAccess, OperandSource, OperationOperand, OperationRecipe, OperationResult, OperationRoute,
};
use incan_mir_plan_native::{Operand, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{BodyIrModule, OwnershipFact, Place as SourcePlace, RaceArm};
use internal_models_native::namespace_operation_sites::{LexicalComponent, OperationInput};

use crate::async_::{await_future, construct_planned_future};
use crate::checked_values::scalar_place;
use crate::closure_evaluator::{ClosureEvaluator, LiftedDeclaration};
use crate::closure_lifting::{adopt_lifted, bind_closure_input, lifted_frame, synthesize};
use crate::frame::{Builder, read_place, temporary};
use crate::generator_expressions::step_pointer;
use crate::helper_sites::HelperSite;
use crate::nominal_frames::whole_slot;
use crate::numerics::numeric_carrier;
use crate::statements::{finish_return, return_operand};

/// Read the closed race before evaluating any of its operands or emitting a helper.
pub(super) fn lower(
    module: &BodyIrModule,
    builder: &mut Builder,
    destination: Option<&SourcePlace>,
    arms: &[RaceArm],
    span: &SourceSpan,
) -> Result<(), String> {
    let claim = builder.require_operation(OperationInput::Primary)?;
    let recipe = claim.recipe();
    let OperationRoute::Race(race) = &recipe.route else {
        return Err("checked race has another native operation recipe".into());
    };
    let (destination, futures) = exact_inputs(recipe, destination, arms, race.bindings)?;
    let constructor = builder.recipe_helper(claim.effects(), race.constructor)?;
    let LiftedDeclaration::BoxFuture(constructor) = constructor.as_ref() else {
        return Err("native race recipe lost its boxed constructor declaration".into());
    };
    let PlanType::Future(outputs) = constructor.signature().return_type else {
        return Err("native race constructor has an invalid return carrier".into());
    };
    let [output] = outputs.as_slice() else {
        return Err("native race constructor has an invalid output arity".into());
    };
    if !numeric_carrier(output) && *output != PlanType::Bool && *output != PlanType::Unit {
        return Err("unsupported Body IR Race owned result".into());
    }

    let [first, second] = race.callbacks;
    claim.verify_evaluator(first, LexicalComponent::RaceArm(0))?;
    claim.verify_evaluator(second, LexicalComponent::RaceArm(1))?;
    let callbacks = [
        builder.recipe_helper(claim.effects(), first)?,
        builder.recipe_helper(claim.effects(), second)?,
    ];
    let target = scalar_place(builder, destination, span)?;
    let mut operands = Vec::with_capacity(4);
    for (index, ((future, arm), evaluator)) in futures.into_iter().zip(arms).zip(callbacks).enumerate() {
        let LiftedDeclaration::Evaluator(evaluator) = evaluator.as_ref() else {
            return Err("native race recipe lost its evaluator declaration".into());
        };
        let future = scalar_place(builder, future, span)?;
        let callback = builder.at_helper_site(HelperSite::RaceArm(index), |builder| {
            emit_callback(module, builder, arm, evaluator, span)
        })?;
        operands.push(read_place(future, true, span));
        operands.push(callback);
    }
    let future = temporary(builder, constructor.signature().return_type.clone(), span);
    construct_planned_future(builder, constructor.lower_borrowed(), operands, future.clone(), span);
    await_future(builder, future, target, span)
}

/// Check that the opened source still supplies the exact local slots proved by the closed declaration.
fn exact_inputs<'a>(
    recipe: &OperationRecipe,
    destination: Option<&'a SourcePlace>,
    arms: &'a [RaceArm],
    bindings: [usize; 2],
) -> Result<(&'a SourcePlace, [&'a SourcePlace; 2]), String> {
    let OperationResult::Local(result) = recipe.result else {
        return Err("native race recipe has no checked result local".into());
    };
    let destination = destination
        .filter(|place| whole_slot(place) == Some(result))
        .ok_or("unsupported Body IR native Race without a whole result local")?;
    let ([first, second], [left, right]) = (arms, recipe.operands.as_slice()) else {
        return Err("native race recipe disagrees with checked arm count".into());
    };
    let futures = [
        checked_move(first, left, bindings[0])?,
        checked_move(second, right, bindings[1])?,
    ];
    Ok((destination, futures))
}

/// Verify the exact moved local without using the executable to choose the arm's storage.
fn checked_move<'a>(arm: &'a RaceArm, operand: &OperationOperand, binding: usize) -> Result<&'a SourcePlace, String> {
    use incan_semantics_core::body_ir::Operand as SourceOperand;

    if let SourceOperand::Place(read) = &arm.awaitable
        && let OperandSource::Local(future) = operand.source
        && operand.access == OperandAccess::Move
        && read.fact == OwnershipFact::Move
        && whole_slot(&read.place) == Some(future)
        && arm.binding.index() == binding
    {
        return Ok(&read.place);
    }
    Err("native race recipe disagrees with the checked future or binding local".into())
}

/// Lower the checked winner under the already issued evaluator identity and native input ABI.
fn emit_callback(
    module: &BodyIrModule,
    builder: &mut Builder,
    arm: &RaceArm,
    evaluator: &ClosureEvaluator,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let scope = match &evaluator.operations {
        Some(table) => Some(crate::operation_cursor::OperationCursor::for_evaluator(table)?),
        None if evaluator.scope_issued => return Err("checked race evaluator has no admitted operation scope".into()),
        None => None,
    };
    let signature = evaluator.signature();
    let [parameter] = signature.parameters else {
        return Err("native race evaluator has an invalid input count".into());
    };
    let input = &parameter.ty;
    let output = signature.return_type;
    let mut lifted = lifted_frame(builder, signature.name, std::iter::once(input), output.clone(), span);
    lifted.operation_cursor = scope;
    if let Some(table) = &evaluator.operations {
        for (index, effect) in table.effects.iter().enumerate() {
            if let incan_mir_plan_native::operation_recipe::OperationEffect::Helper { position, .. } = effect {
                lifted
                    .operation_helpers
                    .insert(*position, builder.recipe_helper(&table.effects, index)?);
            }
        }
    }
    let binding = i64::from(arm.binding.0) + 2;
    let root = i64::from(arm.body.scope.0);
    let mut forbidden = Vec::new();
    for (local, scope) in &lifted.scoped_locals {
        if *local != binding && !lifted.scope_within(*scope, root) {
            forbidden.push(*local);
        }
    }
    lifted.forbidden_reads.extend(forbidden);
    bind_closure_input(&mut lifted, binding, 1, input, input, span)?;
    super::lower_race_callback(module, &mut lifted, &arm.body)?;
    let value = return_operand(&mut lifted, &arm.result, span)?;
    finish_return(&mut lifted, value, span)?;
    for nested in std::mem::take(&mut lifted.synthesized) {
        synthesize(builder, nested);
    }
    adopt_lifted(builder, &mut lifted);
    synthesize(builder, evaluator.finish_borrowed(lifted.locals, lifted.blocks));
    Ok(step_pointer(
        builder,
        signature.name,
        vec![input.clone(), output.clone()],
        span,
    ))
}
