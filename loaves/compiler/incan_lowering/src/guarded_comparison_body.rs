//! Emit an observation using the comparison issued beside its static guard.

use incan_mir_plan_native::operation_recipe::{
    ComparisonInstruction, GuardedArgument, GuardedComparisonBody, OperationEffect, OperationRoute,
};
use incan_mir_plan_native::{
    CalleeKind, ExternalFunction, Operand, Place, PlanType, RvalueKind, SourceSpan, assign as plan_assign,
};
use incan_semantics_core::body_ir::BinOp;
use internal_models_native::namespace_nominal_records::CheckedComparison;
use internal_models_native::namespace_operation_sites::OperationInput;

use crate::closure_evaluator::LiftedDeclaration;
use crate::frame::{Builder, read_place, temporary};
use crate::static_observations::StaticObservation;

/// Read the guarded Option tag with the exact issued receiver, projection and no-input helper.
pub(crate) fn observe_none(
    builder: &mut Builder,
    comparison: CheckedComparison,
    span: &SourceSpan,
) -> Result<Option<Operand>, String> {
    let claim = builder.require_operation(OperationInput::Primary)?;
    let OperationRoute::Compare(selected) = &claim.recipe().route else {
        return Err("guarded None comparison has another native recipe".into());
    };
    if selected.operator != comparison {
        return Err("guarded None comparison has another checked operator".into());
    }
    let recipe = match &selected.instruction {
        ComparisonInstruction::Inline => return Ok(None),
        ComparisonInstruction::Guarded(recipe)
            if recipe.argument == GuardedArgument::Omitted && matches!(recipe.body, GuardedComparisonBody::NoneTag) =>
        {
            recipe
        }
        _ => return Err("guarded None comparison has another checked operand instruction".into()),
    };
    let Some(OperationEffect::Target { callee, .. }) = claim.effects().get(recipe.effect) else {
        return Err("guarded None comparison has no declared guard".into());
    };
    let helper = builder.recipe_helper(claim.effects(), recipe.helper)?;
    let LiftedDeclaration::StaticCollectionRead(signature) = helper.as_ref() else {
        return Err("guarded None comparison has another declared helper".into());
    };
    let [receiver] = signature.parameters.as_slice() else {
        return Err("guarded None comparison has an invalid native receiver ABI".into());
    };
    let observation = StaticObservation::from_projection(recipe.slot, &receiver.ty, &recipe.projection, span)?;
    let output = observation.emit_declared(
        builder,
        signature,
        callee.kind.clone(),
        Vec::new(),
        span,
        |frame, source| {
            let result = temporary(frame, PlanType::Bool, span);
            let comparison =
                crate::operators::compare_none_at(frame, &source, comparison == CheckedComparison::Equal, span)?;
            frame.emit(plan_assign(result.clone(), comparison, span));
            Ok(read_place(result, false, span))
        },
    )?;
    Ok(Some(read_place(output, false, span)))
}

/// Execute only the comparison selected while the static receiver and argument shared their declaration scope.
pub(crate) fn emit(
    builder: &mut Builder,
    operator: BinOp,
    body: &GuardedComparisonBody,
    effects: &[OperationEffect],
    [left, right]: [Place; 2],
    span: &SourceSpan,
) -> Result<Operand, String> {
    match body {
        GuardedComparisonBody::NoneTag => Err("None tag comparison requires only its declared receiver".into()),
        GuardedComparisonBody::Tags => {
            let left = crate::operators::enum_comparison_tag(builder, &left, span);
            let right = crate::operators::enum_comparison_tag(builder, &right, span);
            let result = temporary(builder, PlanType::Bool, span);
            let comparison = RvalueKind::Binary(
                crate::operators::binary_operator(operator)?,
                read_place(left, false, span),
                read_place(right, false, span),
            );
            builder.emit(plan_assign(result.clone(), comparison, span));
            Ok(read_place(result, false, span))
        }
        GuardedComparisonBody::Borrowed {
            target,
            reference,
            negate,
        } => {
            let declaration = external(effects, *target, reference)?;
            let operands = vec![
                borrow(builder, left, reference, span),
                borrow(builder, right, reference, span),
            ];
            let result = temporary(builder, PlanType::Bool, span);
            builder
                .claim_declared(declaration, span)?
                .emit_result(builder, operands, result.clone(), span)?;
            if *negate {
                Ok(crate::operators::negated_result(builder, result, span))
            } else {
                Ok(read_place(result, false, span))
            }
        }
        GuardedComparisonBody::Sliced {
            target,
            element,
            vectors,
        } => {
            let reference = PlanType::SliceRef(vec![element.clone()]);
            let declaration = external(effects, *target, &reference)?;
            let operands = [left, right]
                .into_iter()
                .zip(vectors)
                .map(|(place, vector)| {
                    let Some(vector) = vector else {
                        return Ok(read_place(place, false, span));
                    };
                    let loan = borrow(builder, place, vector, span);
                    crate::operand_borrows::list_slice_view(builder, loan, std::slice::from_ref(element), false, span)
                })
                .collect::<Result<Vec<_>, String>>()?;
            let result = temporary(builder, PlanType::Bool, span);
            builder
                .claim_declared(declaration, span)?
                .emit_result(builder, operands, result.clone(), span)?;
            Ok(read_place(result, false, span))
        }
    }
}

/// Materialize a loan of a place whose exact reference carrier was supplied by declaration preparation.
fn borrow(builder: &mut Builder, source: Place, reference: &PlanType, span: &SourceSpan) -> Operand {
    let loan = temporary(builder, reference.clone(), span);
    builder.emit(plan_assign(loan.clone(), RvalueKind::Borrow(source), span));
    read_place(loan, false, span)
}

/// Attach the comparison's fixed result ABI to its exact closed native call.
fn external(effects: &[OperationEffect], position: usize, reference: &PlanType) -> Result<ExternalFunction, String> {
    let Some(OperationEffect::Target { callee, .. }) = effects.get(position) else {
        return Err("guarded comparison lost its declared native target".into());
    };
    let (path, type_arguments) = match &callee.kind {
        CalleeKind::External(path) => (path, Vec::new()),
        CalleeKind::Instantiated(path, types) => (path, types.clone()),
        _ => return Err("guarded comparison target does not accept a borrowed ABI".into()),
    };
    Ok(ExternalFunction {
        path: path.clone(),
        type_arguments,
        parameters: vec![reference.clone(), reference.clone()],
        return_type: PlanType::Bool,
        span: callee.span.clone(),
    })
}
