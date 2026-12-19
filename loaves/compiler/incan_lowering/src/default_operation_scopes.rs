//! Place one checked default's recipe references under its original call input.

use incan_mir_plan_native::operation_recipe::{
    CallOperation, ComparisonInstruction, FormatOperation, GuardedComparisonBody, OperandSource, OperationRecipe,
    OperationRoute,
};

/// Place the default's targets and preceding results while preserving local checked operand positions.
pub(crate) fn offset_operation(recipe: &mut OperationRecipe, effects: usize, results: usize) {
    for operand in &mut recipe.operands {
        if let OperandSource::PriorResult(position) = &mut operand.source {
            *position += results;
        }
    }
    place_effects(recipe, |position| position + effects);
}

/// Keep every reference to an effect on the same occurrence through placement of its owner's table.
pub(crate) fn place_effects(recipe: &mut OperationRecipe, place: impl Fn(usize) -> usize) {
    let update = |effect: &mut usize| *effect = place(*effect);
    match &mut recipe.route {
        OperationRoute::Compare(comparison) => match &mut comparison.instruction {
            ComparisonInstruction::Inline => {}
            ComparisonInstruction::Native(effect) => update(effect),
            ComparisonInstruction::Guarded(guarded) => {
                update(&mut guarded.effect);
                update(&mut guarded.helper);
                match &mut guarded.body {
                    GuardedComparisonBody::Borrowed { target, .. } | GuardedComparisonBody::Sliced { target, .. } => {
                        update(target);
                    }
                    GuardedComparisonBody::Tags | GuardedComparisonBody::NoneTag => {}
                }
            }
        },
        OperationRoute::Collection(collection) => {
            if let Some(effect) = &mut collection.effect {
                update(effect);
            }
        }
        OperationRoute::Membership(membership) => {
            update(&mut membership.predicate);
            if let Some(view) = &mut membership.view {
                update(&mut view.effect);
            }
        }
        OperationRoute::ScalarRead(read) | OperationRoute::ScalarWrite(read) => {
            update(&mut read.target);
            if let Some(helper) = &mut read.helper {
                update(helper);
            }
        }
        OperationRoute::Race(race) => {
            for callback in &mut race.callbacks {
                update(callback);
            }
            update(&mut race.constructor);
        }
        OperationRoute::Closure(closure) => {
            update(&mut closure.evaluator);
            if let Some(constructor) = &mut closure.constructor {
                update(constructor);
            }
        }
        OperationRoute::Call(CallOperation::ForwardPointer { evaluator, constructor }) => {
            update(evaluator);
            update(constructor);
        }
        OperationRoute::Call(CallOperation::Declared(effect))
        | OperationRoute::Format(FormatOperation::Native(effect)) => {
            update(effect);
        }
        _ => {}
    }
}
