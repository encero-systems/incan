//! The native Race statement: two owned futures raced through the SDK's source-order race with planned winner
//! callbacks. These are the Race steps of the Incan `statements` module.

use incan_mir_plan_native::{CalleeKind, Operand, Place, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{
    Block, BodyIrModule, Place as SourcePlace, RaceArm, Rvalue, StatementKind as SourceStatementKind,
};

use crate::async_::{await_future, construct_boxed_future};
use crate::checked_values::scalar_place;
use crate::closure_evaluator::ClosureEvaluator;
use crate::closure_lifting::{adopt_lifted, bind_closure_input, lifted_frame, synthesize};
use crate::frame::{Builder, place_type, read_place, temporary};
use crate::frame_races::{RaceArmSelection, RaceSelection};
use crate::generator_expressions::step_pointer;
use crate::helper_sites::HelperSite;
use crate::numerics::numeric_carrier;
use crate::plan_indices::table_position;
use crate::statements::{finish_return, lower_statement, return_operand};

/// Run two owned native futures through the SDK's source-order race with planned winner callbacks.
pub fn lower_native_race(
    module: &BodyIrModule,
    builder: &mut Builder,
    destination: &Option<SourcePlace>,
    arms: &[RaceArm],
    span: &SourceSpan,
) -> Result<(), String> {
    let selected = RaceSelection::checked(destination.as_ref(), arms)?;
    let target = scalar_place(builder, selected.destination, span)?;
    let ty = place_type(&builder.locals, &target);
    if !numeric_carrier(&ty) && ty != PlanType::Bool && ty != PlanType::Unit {
        return Err("unsupported Body IR Race owned result".into());
    }
    let mut lower_arm = |index, selected: RaceArmSelection<'_>| {
        let future = scalar_place(builder, selected.future, span)?;
        let binding = builder.plan_local(selected.arm.binding);
        let input = builder.locals[table_position(binding)].ty.clone();
        let callback = builder.at_helper_site(HelperSite::RaceArm(index), |builder| {
            race_callback(module, builder, selected.arm, input.clone(), &ty, span)
        })?;
        Ok::<_, String>((future, input, callback))
    };
    let [first, second] = selected.arms;
    let (first_future, first_input, first) = lower_arm(0, first)?;
    let (second_future, second_input, second) = lower_arm(1, second)?;
    let future_types = [&first_future, &second_future].map(|future| place_type(&builder.locals, future));
    let (callee, parameters) = race_constructor_parts(&[first_input, second_input], future_types, &ty);
    let future = temporary(builder, PlanType::Future(vec![ty.clone()]), span);
    let operands = vec![
        read_place(first_future, true, span),
        first,
        read_place(second_future, true, span),
        second,
    ];
    construct_boxed_future(builder, callee, parameters, ty, operands, future.clone(), span)?;
    await_future(builder, future, target, span)
}

/// Select the race shim's exact ABI from the checked futures, callback arguments and result.
pub(crate) fn race_constructor_parts(
    [first, second]: &[PlanType; 2],
    [first_future, second_future]: [PlanType; 2],
    result: &PlanType,
) -> (CalleeKind, Vec<PlanType>) {
    let types = vec![
        first.clone(),
        second.clone(),
        result.clone(),
        first_future.clone(),
        second_future.clone(),
    ];
    let parameters = vec![
        first_future,
        PlanType::FunctionPointer(vec![first.clone(), result.clone()]),
        second_future,
        PlanType::FunctionPointer(vec![second.clone(), result.clone()]),
    ];
    (
        CalleeKind::Instantiated("incan_native_runtime::race_pair".into(), types),
        parameters,
    )
}

/// Declare the callback ABI with the same lexical suffix used by its race's native frame.
pub(crate) fn race_evaluator(
    owner: &str,
    suffix: &str,
    input: &PlanType,
    result: &PlanType,
    span: &SourceSpan,
) -> Result<ClosureEvaluator, String> {
    let name = format!("__incan_race_callback_{owner}{suffix}");
    ClosureEvaluator::checked(&name, &[], &[input.clone(), result.clone()], &[false], span)
}

/// Lift the explicit Body IR arm under its checked local binding. Enclosing lexical values need checked captures.
fn race_callback(
    module: &BodyIrModule,
    builder: &mut Builder,
    arm: &RaceArm,
    input: PlanType,
    result: &PlanType,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let evaluator = race_evaluator(&builder.name, &builder.helper_site_suffix(), &input, result, span)?;
    let name = evaluator.signature().name.to_owned();
    let mut lifted = lifted_frame(builder, &name, std::iter::once(&input), result.clone(), span);
    let binding = i64::from(arm.binding.0) + 2;
    let root = i64::from(arm.body.scope.0);
    let mut forbidden = Vec::new();
    for (local, scope) in &lifted.scoped_locals {
        if *local != binding && !lifted.scope_within(*scope, root) {
            forbidden.push(*local);
        }
    }
    lifted.forbidden_reads.extend(forbidden);
    bind_closure_input(&mut lifted, binding, 1, &input, &input, span)?;
    lower_race_callback(module, &mut lifted, &arm.body)?;
    let value = return_operand(&mut lifted, &arm.result, span)?;
    finish_return(&mut lifted, value, span)?;
    for nested in std::mem::take(&mut lifted.synthesized) {
        synthesize(builder, nested);
    }
    adopt_lifted(builder, &mut lifted);
    synthesize(builder, evaluator.finish(lifted.locals, lifted.blocks));
    Ok(step_pointer(builder, &name, vec![input, result.clone()], span))
}

/// Lower straight-line winner callbacks; unretained control transfers and suspension remain refused.
fn lower_race_callback(module: &BodyIrModule, builder: &mut Builder, body: &Block) -> Result<(), String> {
    for (index, statement) in body.stmts.iter().enumerate() {
        match &statement.kind {
            SourceStatementKind::If { .. } | SourceStatementKind::Loop { .. } => {
                return Err("unsupported Body IR Race callback control flow".into());
            }
            SourceStatementKind::Return { .. } => return Err("unsupported Body IR Race callback Return".into()),
            SourceStatementKind::Break { .. } => return Err("unsupported Body IR Race callback Break".into()),
            SourceStatementKind::Continue => return Err("unsupported Body IR Race callback Continue".into()),
            SourceStatementKind::Race { .. } => return Err("unsupported Body IR nested Race callback".into()),
            SourceStatementKind::TryPropagate { .. } => {
                return Err("unsupported Body IR Race callback TryPropagate".into());
            }
            SourceStatementKind::Await { .. } => return Err("unsupported Body IR Race callback Await".into()),
            SourceStatementKind::Assign { rvalue, .. } => {
                if let Rvalue::Match { .. } = rvalue {
                    return Err("unsupported Body IR Race callback Match".into());
                }
                lower_statement(module, builder, statement, index)?;
            }
            _ => lower_statement(module, builder, statement, index)?,
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use incan_mir_plan_native::{Local, PlanType, TupleElement, source_span};
    use incan_semantics_core::body_ir::{
        Block, BodyIrModule, Constant, LocalId, Operand, OwnershipFact, Place, PlaceElem, PlaceOperand, RaceArm,
        ScopeId,
    };

    use super::lower_native_race;
    use crate::native_type_identity::constructor_index;
    use crate::program_context::synthetic_program_context;
    use crate::string_input::{SyntheticFrame, synthetic_builder};

    /// An executable that can address a tuple field must still require the whole result slot of the race declaration.
    #[test]
    fn projected_race_result_cannot_emit_an_undeclared_constructor() -> Result<(), String> {
        let module = BodyIrModule::declarations_only("race".into());
        let span = source_span("race.incn", 1, 1);
        let locals = [
            PlanType::Unit,
            PlanType::Future(vec![PlanType::Int]),
            PlanType::Future(vec![PlanType::Int]),
            PlanType::Tuple(vec![TupleElement::Int]),
            PlanType::Int,
            PlanType::Int,
            PlanType::Int,
        ]
        .into_iter()
        .map(|ty| Local { ty, span: span.clone() })
        .collect();
        let constructors = Arc::new(constructor_index(&module.nominal_declarations));
        let mut builder = synthetic_builder(
            synthetic_program_context(&module, constructors),
            SyntheticFrame {
                locals,
                parameter_count: 0,
                file: "race.incn".into(),
                module_identity: "race".into(),
                unions: Vec::new(),
                intrinsics: Vec::new(),
                name: "probe".into(),
                owned: Vec::new(),
            },
        );
        builder.new_block(&span);
        let mut destination = Place::from_local(LocalId(2));
        destination.projection.push(PlaceElem::structural_field("0"));
        let arms = [(0, 3), (1, 4)].map(|(future, binding)| RaceArm {
            awaitable: Operand::Place(PlaceOperand {
                place: Place::from_local(LocalId(future)),
                fact: OwnershipFact::Move,
                last_use: true,
            }),
            binding: LocalId(binding),
            body: Block {
                scope: ScopeId(0),
                stmts: Vec::new(),
            },
            result: Operand::Constant(Constant::Int(1)),
        });
        assert!(matches!(
            lower_native_race(&module, &mut builder, &Some(destination), &arms, &span),
            Err(reason) if reason.contains("without a whole result local")
        ));
        assert!(builder.synthesized.is_empty());
        lower_native_race(
            &module,
            &mut builder,
            &Some(Place::from_local(LocalId(5))),
            &arms,
            &span,
        )?;
        assert_eq!(builder.synthesized.len(), 3);
        Ok(())
    }
}
