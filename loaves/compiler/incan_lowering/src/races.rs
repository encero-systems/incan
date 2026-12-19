//! The native Race statement: two owned futures raced through the SDK's source-order race with planned winner
//! callbacks. These are the Race steps of the Incan `statements` module.

use incan_mir_plan_native::{CalleeKind, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{
    Block, BodyIrModule, Place as SourcePlace, RaceArm, Rvalue, StatementKind as SourceStatementKind,
};

use crate::closure_evaluator::ClosureEvaluator;
use crate::frame::Builder;
use crate::helper_sites::HelperSite;
use crate::statements::lower_statement;

#[path = "declared_race.rs"]
mod declared;

/// Run the futures and callbacks selected before this race's executable body opened.
pub fn lower_native_race(
    module: &BodyIrModule,
    builder: &mut Builder,
    destination: &Option<SourcePlace>,
    arms: &[RaceArm],
    span: &SourceSpan,
) -> Result<(), String> {
    declared::lower(module, builder, destination.as_ref(), arms, span)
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

    use incan_mir_plan_native::operation_recipe::OperationRoute;
    use incan_mir_plan_native::{Local, PlanType, TupleElement, source_span};
    use incan_semantics_core::body_ir::{
        Block, BodyIrModule, Constant, LocalId, Operand, OwnershipFact, Place, PlaceElem, PlaceOperand, RaceArm,
        ScopeId,
    };
    use internal_models_native::namespace_nominal_records::CollectionCallKind;

    use super::{HelperSite, lower_native_race, race_constructor_parts, race_evaluator};
    use crate::async_::BoxedFutureDeclaration;
    use crate::closure_evaluator::LiftedDeclaration;
    use crate::frame_races::RaceSelection;
    use crate::native_type_identity::constructor_index;
    use crate::operation_cursor::OperationCursor;
    use crate::operation_recipes::OperationClosure;
    use crate::program_context::synthetic_program_context;
    use crate::string_input::{SyntheticFrame, synthetic_builder};

    /// Require the declared race position, arm owners, and whole result before lowering either future input.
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
        let whole = Some(Place::from_local(LocalId(5)));
        let selected = RaceSelection::checked(whole.as_ref(), &arms)?.into_facts(0, 0, &[]);
        let CollectionCallKind::Race(race) = selected.kind else {
            return Err("fixture lost its checked race".into());
        };
        let mut closure = OperationClosure::default();
        closure.race(None, &race, selected.local, 0)?;
        builder.operation_cursor = Some(OperationCursor::new(closure.finish(0))?);

        let mut helpers = std::collections::BTreeMap::new();
        for arm in 0..2 {
            let callback = race_evaluator("probe", &format!("_s0_r{arm}"), &PlanType::Int, &PlanType::Int, &span)?;
            helpers.insert(arm, Arc::new(LiftedDeclaration::Evaluator(callback)));
        }
        let future_types = [
            PlanType::Future(vec![PlanType::Int]),
            PlanType::Future(vec![PlanType::Int]),
        ];
        let (callee, parameters) =
            race_constructor_parts(&[PlanType::Int, PlanType::Int], future_types, &PlanType::Int);
        helpers.insert(
            2,
            Arc::new(LiftedDeclaration::BoxFuture(BoxedFutureDeclaration::new(
                "__incan_future_ctor_probe_s0".into(),
                callee,
                parameters,
                PlanType::Int,
                span.clone(),
            ))),
        );
        builder.operation_helpers = Some(Arc::new(helpers));

        let before = (
            builder.locals.len(),
            builder.blocks.len(),
            builder.synthesized.len(),
            builder.externals.len(),
        );
        let wrong_site = builder.at_helper_site(HelperSite::Statement(1), |builder| {
            lower_native_race(&module, builder, &whole, &arms, &span)
        });
        assert!(matches!(wrong_site, Err(reason) if reason.contains("Statement(1)] input Primary")));
        assert_eq!(
            before,
            (
                builder.locals.len(),
                builder.blocks.len(),
                builder.synthesized.len(),
                builder.externals.len()
            )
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

        let valid = builder.operation_cursor.take();
        let mut closure = OperationClosure::default();
        closure.race(None, &race, selected.local, 0)?;
        let mut swapped = closure.finish(0);
        let OperationRoute::Race(row) = &mut swapped.operations[0].route else {
            return Err("fixture lost its declared race".into());
        };
        row.callbacks.swap(0, 1);
        builder.operation_cursor = Some(OperationCursor::new(swapped)?);
        let wrong_arm = builder.at_helper_site(HelperSite::Statement(0), |builder| {
            lower_native_race(&module, builder, &whole, &arms, &span)
        });
        assert!(matches!(wrong_arm, Err(reason) if reason.contains("wrong checked position for RaceArm(0)")));
        assert_eq!(
            before,
            (
                builder.locals.len(),
                builder.blocks.len(),
                builder.synthesized.len(),
                builder.externals.len()
            )
        );

        builder.operation_cursor = valid;
        builder.at_helper_site(HelperSite::Statement(0), |builder| {
            lower_native_race(&module, builder, &whole, &arms, &span)
        })?;
        assert_eq!(builder.synthesized.len(), 3);
        Ok(())
    }
}
