//! Emit an observation using the comparison issued beside its static guard.

use incan_mir_plan_native::operation_recipe::{GuardedComparisonBody, OperationEffect};
use incan_mir_plan_native::{
    CalleeKind, ExternalFunction, Operand, Place, PlanType, RvalueKind, SourceSpan, assign as plan_assign,
};
use incan_semantics_core::body_ir::BinOp;

use crate::frame::{Builder, read_place, temporary};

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
            crate::calls::emit_instantiated_external(builder, declaration, operands, result.clone())?;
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
            crate::calls::emit_instantiated_external(builder, declaration, operands, result.clone())?;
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
