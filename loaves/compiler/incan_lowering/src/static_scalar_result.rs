//! Read the scalar storage selected when the checked result's operation recipe closed.

use incan_mir_plan_native::{CalleeKind, Constant, ExternalFunction, Operand, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{BodyIrModule, GlobalPlace, Rvalue};

use super::static_initial_operand;
use crate::closure_lifting::synthesize;
use crate::computed_statics::{initialize_module_statics, static_owner, unit_operand};
use crate::frame::{Builder, emit_declared_external, literal, place_type, read_place, temporary, terminate_call};
use crate::plan_indices::plan_index;
use crate::static_guards::{FieldCopy, field_copier};

/// Load a copied scalar using the cell, ABI and initialization policy closed for the checked result.
pub(super) fn read_result(
    builder: &mut Builder,
    global: &GlobalPlace,
    input: internal_models_native::namespace_operation_sites::OperationInput,
    span: &SourceSpan,
) -> Result<Operand, String> {
    use incan_mir_plan_native::operation_recipe::{OperationEffect, OperationResult, OperationRoute};
    let claim = builder.require_operation(input)?;
    let recipe = claim.recipe();
    let (OperationRoute::ScalarRead(read), OperationResult::Temporary(carrier)) = (&recipe.route, &recipe.result)
    else {
        return Err("checked scalar result has an incompatible native recipe".into());
    };
    let statics = std::sync::Arc::clone(&builder.program.statics);
    let cell = statics
        .get(read.slot)
        .filter(|cell| cell.canonical == global.identity && cell.ty == global.ty)
        .ok_or("checked scalar result changed its cell declaration")?;
    let Some(OperationEffect::Target { callee, .. }) = claim.effects().get(read.target) else {
        return Err("checked scalar result has no declared load".into());
    };
    if let Some(helper) = read.helper {
        emit_selected_scalar_reader(builder, claim.effects(), helper, carrier, span)?;
    }
    if read.initialize {
        initialize_module_statics(builder, &static_owner(cell), span);
    }
    let output = match &callee.kind {
        CalleeKind::External(path) => {
            let (parameters, operands) = if read.literal {
                let initial = static_initial_operand(builder, &cell.initial, carrier, span)?;
                (
                    vec![PlanType::U64, PlanType::Int, carrier.clone()],
                    vec![
                        unit_operand(span),
                        literal(Constant::Int(plan_index(read.slot)), span),
                        initial,
                    ],
                )
            } else {
                (Vec::new(), Vec::new())
            };
            let output = temporary(builder, carrier.clone(), span);
            emit_declared_external(
                builder,
                ExternalFunction {
                    path: path.clone(),
                    type_arguments: Vec::new(),
                    parameters,
                    return_type: carrier.clone(),
                    span: callee.span.clone(),
                },
                operands,
                output.clone(),
                span,
            );
            output
        }
        CalleeKind::StaticLoad(_) | CalleeKind::LinkedStaticMethod(..) => {
            let output = temporary(builder, carrier.clone(), span);
            terminate_call(builder, callee.kind.clone(), Vec::new(), output.clone(), span);
            output
        }
        _ => return Err("checked scalar result lost its load ABI".into()),
    };
    Ok(read_place(output, false, span))
}

/// Prepare the replacement only after its whole cell and exact write ABI have been admitted.
pub(super) fn write_result(
    module: &BodyIrModule,
    builder: &mut Builder,
    global: &GlobalPlace,
    value: &Rvalue,
    span: &SourceSpan,
) -> Result<(), String> {
    use incan_mir_plan_native::operation_recipe::{OperandAccess, OperandSource, OperationEffect, OperationRoute};
    use internal_models_native::namespace_operation_sites::OperationInput;

    let claim = builder.require_operation(OperationInput::Result)?;
    let recipe = claim.recipe();
    let (OperationRoute::ScalarWrite(write), [operand]) = (&recipe.route, recipe.operands.as_slice()) else {
        return Err("checked scalar write has an incompatible native recipe".into());
    };
    let carrier = operand
        .ty
        .as_ref()
        .filter(|_| operand.source == OperandSource::Written(0) && operand.access == OperandAccess::Copy)
        .ok_or("checked scalar write has no copied input carrier")?;
    let statics = std::sync::Arc::clone(&builder.program.statics);
    let cell = statics
        .get(write.slot)
        .filter(|cell| cell.canonical == global.identity && cell.ty == global.ty)
        .ok_or("checked scalar write changed its cell declaration")?;
    let Some(OperationEffect::Target { callee, .. }) = claim.effects().get(write.target) else {
        return Err("checked scalar write has no declared store".into());
    };
    if !matches!(&callee.kind, CalleeKind::External(_) | CalleeKind::StaticStore(_)) {
        return Err("checked scalar write lost its store ABI".into());
    }

    // Evaluate the source replacement before taking the module's cell or its runtime storage.
    let target = temporary(builder, carrier.clone(), span);
    crate::assignments::lower_local_assignment(module, builder, target.clone(), None, value, span)?;
    if &place_type(&builder.locals, &target) != carrier {
        return Err("invalid Body IR static replacement carrier".into());
    }
    if write.initialize {
        initialize_module_statics(builder, &static_owner(cell), span);
    }
    let output = temporary(builder, PlanType::Unit, span);
    let replacement = read_place(target, false, span);
    if let CalleeKind::External(path) = &callee.kind {
        let (parameters, operands) = if write.literal {
            (
                vec![PlanType::U64, PlanType::Int, carrier.clone()],
                vec![
                    unit_operand(span),
                    literal(Constant::Int(plan_index(write.slot)), span),
                    replacement,
                ],
            )
        } else {
            (vec![carrier.clone()], vec![replacement])
        };
        emit_declared_external(
            builder,
            ExternalFunction {
                path: path.clone(),
                type_arguments: Vec::new(),
                parameters,
                return_type: PlanType::Unit,
                span: callee.span.clone(),
            },
            operands,
            output,
            span,
        );
    } else {
        terminate_call(builder, callee.kind.clone(), vec![replacement], output, span);
    }
    Ok(())
}

/// Materialize the declared linked scalar guard reader from its selected loan and copy result.
fn emit_selected_scalar_reader(
    builder: &mut Builder,
    effects: &[incan_mir_plan_native::operation_recipe::OperationEffect],
    helper: usize,
    carrier: &PlanType,
    span: &SourceSpan,
) -> Result<(), String> {
    let selected = builder.recipe_helper(effects, helper)?;
    let crate::closure_evaluator::LiftedDeclaration::StaticCollectionRead(header) = selected.as_ref() else {
        return Err("checked scalar recipe has a different guarded reader".into());
    };
    let [receiver] = header.parameters.as_slice() else {
        return Err("checked scalar guard has no receiver".into());
    };
    if &header.result != carrier {
        return Err("checked scalar guard changed its result carrier".into());
    }
    if !builder.synthesized.iter().any(|existing| existing.name == header.name) {
        synthesize(
            builder,
            field_copier(
                header.name.clone(),
                receiver.ty.clone(),
                carrier.clone(),
                Vec::new(),
                FieldCopy::Copy,
                span,
            ),
        );
    }
    Ok(())
}
