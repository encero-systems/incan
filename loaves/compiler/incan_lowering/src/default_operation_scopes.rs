//! Place one checked default's recipe references under its original call input.

use incan_mir_plan_native::operation_recipe::{
    CallOperation, ComparisonInstruction, FormatOperation, GuardedComparisonBody, OperandSource, OperationRecipe,
    OperationRoute,
};

/// Place the default's targets and preceding results while preserving local checked operand positions.
pub(crate) fn offset_operation(recipe: &mut OperationRecipe, effects: usize, results: usize) {
    for effect in &mut recipe.effects {
        *effect += effects;
    }
    for operand in &mut recipe.operands {
        if let OperandSource::PriorResult(position) = &mut operand.source {
            *position += results;
        }
    }
    match &mut recipe.route {
        OperationRoute::Compare(comparison) => match &mut comparison.instruction {
            ComparisonInstruction::Inline => {}
            ComparisonInstruction::Native(effect) => *effect += effects,
            ComparisonInstruction::Guarded(guarded) => {
                guarded.effect += effects;
                guarded.helper += effects;
                match &mut guarded.body {
                    GuardedComparisonBody::Borrowed { target, .. } | GuardedComparisonBody::Sliced { target, .. } => {
                        *target += effects;
                    }
                    GuardedComparisonBody::Tags => {}
                }
            }
        },
        OperationRoute::Collection(collection) => {
            if let Some(effect) = &mut collection.effect {
                *effect += effects;
            }
        }
        OperationRoute::Race(race) => {
            for callback in &mut race.callbacks {
                *callback += effects;
            }
            race.constructor += effects;
        }
        OperationRoute::Call(CallOperation::ForwardPointer { evaluator, constructor }) => {
            *evaluator += effects;
            *constructor += effects;
        }
        OperationRoute::Call(CallOperation::Declared(effect))
        | OperationRoute::Format(FormatOperation::Native(effect)) => {
            *effect += effects;
        }
        _ => {}
    }
}
