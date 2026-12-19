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
use crate::generator_expressions::step_pointer;
use crate::helper_sites::HelperSite;
use crate::numerics::numeric_carrier;
use crate::plan_indices::table_position;
use crate::statements::{finish_return, lower_statement, return_operand, source_future_place};

/// Run two owned native futures through the SDK's source-order race with planned winner callbacks.
pub fn lower_native_race(
    module: &BodyIrModule,
    builder: &mut Builder,
    destination: &Option<SourcePlace>,
    arms: &[RaceArm],
    span: &SourceSpan,
) -> Result<(), String> {
    let target = race_destination(builder, destination, span)?;
    let ty = place_type(&builder.locals, &target);
    if !numeric_carrier(&ty) && ty != PlanType::Bool && ty != PlanType::Unit {
        return Err("unsupported Body IR Race owned result".into());
    }
    if arms.len() != 2 {
        return Err("unsupported Body IR native Race arm count".into());
    }
    let mut futures: Vec<Place> = Vec::with_capacity(2);
    let mut inputs: Vec<PlanType> = Vec::with_capacity(2);
    let mut callbacks: Vec<Operand> = Vec::with_capacity(2);
    for (index, arm) in arms.iter().enumerate() {
        futures.push(source_future_place(builder, &arm.awaitable, span)?);
        let binding = builder.plan_local(arm.binding);
        let input = builder.locals[table_position(binding)].ty.clone();
        inputs.push(input.clone());
        callbacks.push(builder.at_helper_site(HelperSite::RaceArm(index), |builder| {
            race_callback(module, builder, arm, input, &ty, span)
        })?);
    }
    let inputs: [PlanType; 2] = inputs.try_into().map_err(|_| "invalid native race binding count")?;
    let [first_future, second_future]: [Place; 2] =
        futures.try_into().map_err(|_| "invalid native race future count")?;
    let future_types = [&first_future, &second_future].map(|future| place_type(&builder.locals, future));
    let (callee, parameters) = race_constructor_parts(&inputs, future_types, &ty);
    let future = temporary(builder, PlanType::Future(vec![ty.clone()]), span);
    let mut callbacks = callbacks.into_iter();
    let (Some(first), Some(second)) = (callbacks.next(), callbacks.next()) else {
        return Err("unsupported Body IR native Race arm count".into());
    };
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

/// Require the frontend's shared race result slot before building any winner branch.
fn race_destination(
    builder: &mut Builder,
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<Place, String> {
    match destination {
        Some(place) => scalar_place(builder, place, span),
        None => Err("unsupported Body IR Race without destination".into()),
    }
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
