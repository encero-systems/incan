//! The native Race statement: two owned futures raced through the SDK's source-order race with planned winner
//! callbacks. These are the Race steps of the Incan `statements` module.

use incan_mir_plan_native::{CalleeKind, Operand, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{
    Block, BodyIrModule, Operand as SourceOperand, OwnershipFact, Place as SourcePlace, RaceArm, Rvalue,
    StatementKind as SourceStatementKind,
};

use crate::async_::{BoxedFutureDeclaration, await_future, construct_planned_future, future_constructor_name};
use crate::checked_values::scalar_place;
use crate::closure_evaluator::ClosureEvaluator;
use crate::closure_inputs::bind_closure_input;
use crate::closure_lifting::{adopt_lifted, lifted_frame, synthesize};
use crate::frame::{Builder, place_type, read_place, temporary};
use crate::generator_expressions::step_pointer;
use crate::helper_sites::HelperSite;
use crate::nominal_frames::whole_slot;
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
    if destination.as_ref().and_then(whole_slot).is_none() {
        return Err("unsupported Body IR native Race without a whole result local".into());
    }
    let [first, second] = arms else {
        return Err("unsupported Body IR native Race arm count".into());
    };
    let target = match destination {
        Some(place) => scalar_place(builder, place, span)?,
        None => return Err("unsupported Body IR Race without destination".into()),
    };
    let output = place_type(&builder.locals, &target);
    if !numeric_carrier(&output) && output != PlanType::Bool && output != PlanType::Unit {
        return Err("unsupported Body IR Race owned result".into());
    }
    let suffix = builder.helper_site_suffix();
    let mut operands = Vec::with_capacity(4);
    let mut inputs = Vec::with_capacity(2);
    let mut futures = Vec::with_capacity(2);
    for (index, arm) in [first, second].into_iter().enumerate() {
        if !matches!(&arm.awaitable, SourceOperand::Place(read)
            if read.fact == OwnershipFact::Move && whole_slot(&read.place).is_some())
        {
            return Err("unsupported Body IR native Race without an owned future local".into());
        }
        let future = source_future_place(builder, &arm.awaitable, span)?;
        let binding = builder.plan_local(arm.binding);
        let input = builder.locals[table_position(binding)].ty.clone();
        let evaluator = race_evaluator(
            &builder.name,
            &format!("{suffix}{}", HelperSite::RaceArm(index).suffix()),
            &input,
            &output,
            span,
        )?;
        let callback = builder.at_helper_site(HelperSite::RaceArm(index), |builder| {
            race_callback(module, builder, arm, evaluator, span)
        })?;
        inputs.push(input);
        futures.push(place_type(&builder.locals, &future));
        operands.push(read_place(future, true, span));
        operands.push(callback);
    }
    let (Ok(inputs), Ok(futures)) = (<[_; 2]>::try_from(inputs), <[_; 2]>::try_from(futures)) else {
        return Err("unsupported Body IR native Race arm count".into());
    };
    let (callee, parameters) = race_constructor_parts(&inputs, futures, &output);
    let future = temporary(builder, PlanType::Future(vec![output.clone()]), span);
    let constructor = BoxedFutureDeclaration::new(
        future_constructor_name(&builder.name, &suffix),
        callee,
        parameters,
        output,
        span.clone(),
    );
    construct_planned_future(builder, constructor.lower(), operands, future.clone(), span);
    await_future(builder, future, target, span)
}

/// Lift an arm's explicit Body IR block; enclosing lexical values stay refused until captures are retained.
fn race_callback(
    module: &BodyIrModule,
    builder: &mut Builder,
    arm: &RaceArm,
    evaluator: ClosureEvaluator,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let signature = evaluator.signature();
    let [parameter] = signature.parameters else {
        return Err("a race callback takes its future's one output".into());
    };
    let input = &parameter.ty;
    let output = signature.return_type;
    let name = signature.name;
    let mut lifted = lifted_frame(builder, name, std::iter::once(input), output.clone(), span);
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
    lower_race_callback(module, &mut lifted, &arm.body)?;
    let value = return_operand(&mut lifted, &arm.result, span)?;
    finish_return(&mut lifted, value, span)?;
    for nested in std::mem::take(&mut lifted.synthesized) {
        synthesize(builder, nested);
    }
    adopt_lifted(builder, &mut lifted);
    let pointer = step_pointer(builder, name, vec![input.clone(), output.clone()], span);
    synthesize(builder, evaluator.finish(lifted.locals, lifted.blocks));
    Ok(pointer)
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
    ClosureEvaluator::checked(&name, &[], &[input.clone(), result.clone()], 1, span)
}

/// Lower straight-line winner callbacks; unretained control transfers and suspension remain refused.
fn lower_race_callback(module: &BodyIrModule, builder: &mut Builder, body: &Block) -> Result<(), String> {
    for (index, group) in crate::assertion_messages::statement_groups(&body.stmts) {
        let statement = group.statement;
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
                lower_statement(module, builder, group, index)?;
            }
            _ => lower_statement(module, builder, group, index)?,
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

    use super::{HelperSite, lower_native_race};
    use crate::native_type_identity::constructor_index;
    use crate::program_context::synthetic_program_context;
    use crate::string_input::{SyntheticFrame, synthetic_builder};

    /// A race needs a whole result local before it lowers either future, and then emits one callback per arm and the
    /// boxed constructor.
    #[test]
    fn a_race_refuses_a_projected_result_before_it_emits_its_helpers() -> Result<(), String> {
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
        let whole = Some(Place::from_local(LocalId(5)));
        let before = (
            builder.locals.len(),
            builder.blocks.len(),
            builder.synthesized.len(),
            builder.externals.len(),
        );
        let projected = builder.at_helper_site(HelperSite::Statement(0), |builder| {
            lower_native_race(&module, builder, &Some(destination), &arms, &span)
        });
        assert!(matches!(projected, Err(reason) if reason.contains("without a whole result local")));
        assert_eq!(
            before,
            (
                builder.locals.len(),
                builder.blocks.len(),
                builder.synthesized.len(),
                builder.externals.len()
            )
        );

        builder.at_helper_site(HelperSite::Statement(0), |builder| {
            lower_native_race(&module, builder, &whole, &arms, &span)
        })?;
        let helpers: Vec<_> = builder.synthesized.iter().map(|helper| helper.name.as_str()).collect();
        assert_eq!(
            helpers,
            [
                "__incan_race_callback_probe_s0_r0",
                "__incan_race_callback_probe_s0_r1",
                "__incan_future_ctor_probe_s0",
            ]
        );
        Ok(())
    }
}
