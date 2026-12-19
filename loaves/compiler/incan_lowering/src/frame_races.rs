//! Project and declare the exact callback frames selected by a native race.

use incan_mir_plan_native::{EnumDeclaration, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{Operand, OwnershipFact, RaceArm, Statement, StatementKind};
use internal_models_native::namespace_nominal_records::{
    CheckedRace, CheckedRaceArm, ClosureBranch, CollectionCallFacts, CollectionCallKind,
};

use crate::async_::{BoxedFutureDeclaration, future_constructor_name};
use crate::closure_evaluator::LiftedDeclaration;
use crate::frame_collection_uses::selected_field_type;
use crate::function_frames::FrameSelection;
use crate::helper_sites::HelperSite;
use crate::nominal_frames::whole_slot;
use crate::races::{race_constructor_parts, race_evaluator};

/// Retain the checked two-arm selection and borrow the corresponding scoped source bodies.
pub(crate) fn checked_race<'a>(
    statement: &'a Statement,
    position: usize,
    branches: &[ClosureBranch],
) -> Option<(CollectionCallFacts, &'a [RaceArm; 2])> {
    let StatementKind::Race {
        destination: Some(destination),
        arms,
    } = &statement.kind
    else {
        return None;
    };
    let arms: &[RaceArm; 2] = arms.as_slice().try_into().ok()?;
    let select = |arm: &RaceArm| {
        let Operand::Place(read) = &arm.awaitable else {
            return None;
        };
        (read.fact == OwnershipFact::Move).then_some(CheckedRaceArm {
            future: whole_slot(&read.place)?,
            binding: arm.binding.index(),
        })
    };
    Some((
        CollectionCallFacts {
            local: whole_slot(destination)?,
            kind: CollectionCallKind::Race(CheckedRace {
                arms: [select(&arms[0])?, select(&arms[1])?],
                statement: position,
                branches: branches.to_vec(),
            }),
            start: statement.span.start,
            text_literal: None,
        },
        arms,
    ))
}

/// Name one callback's independently retained namespace scope from its enclosing frame and checked address.
pub(crate) fn race_arm_owner(parent: &str, suffix: &str, arm: usize) -> String {
    format!("{parent}/race{suffix}{}", HelperSite::RaceArm(arm).suffix())
}

/// Close a race's callback declarations and its boxed constructor before opening any executable arm.
pub(crate) fn declare_race(
    frame: &FrameSelection<'_>,
    result: usize,
    race: &CheckedRace,
    intrinsics: &[EnumDeclaration],
    native_owner: &str,
    span: &SourceSpan,
) -> Result<Vec<LiftedDeclaration>, String> {
    let [first, second] = &race.arms;
    let close = |slot| selected_field_type(frame, slot, &[], intrinsics);
    let inputs = [close(first.binding)?, close(second.binding)?];
    let futures = [close(first.future)?, close(second.future)?];
    for (future, input) in futures.iter().zip(&inputs) {
        if matches!(future, PlanType::Future(outputs) if outputs.as_slice() != std::slice::from_ref(input)) {
            return Err("checked race future disagrees with its binding".into());
        }
    }
    let result = close(result)?;
    let (callee, parameters) = race_constructor_parts(&inputs, futures, &result);
    let suffix = HelperSite::closure_suffix(&race.branches, race.statement);
    let mut declarations = Vec::with_capacity(3);
    for (index, input) in inputs.iter().enumerate() {
        let arm = format!("{suffix}{}", HelperSite::RaceArm(index).suffix());
        declarations.push(LiftedDeclaration::Evaluator(race_evaluator(
            native_owner,
            &arm,
            input,
            &result,
            span,
        )?));
    }
    declarations.push(LiftedDeclaration::BoxFuture(BoxedFutureDeclaration::new(
        future_constructor_name(native_owner, &suffix),
        callee,
        parameters,
        result,
        span.clone(),
    )));
    Ok(declarations)
}
