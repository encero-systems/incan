//! Project and declare the exact callback frames selected by a native race.

use incan_mir_plan_native::{EnumDeclaration, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{Operand, OwnershipFact, Place, RaceArm};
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

/// One checked race with movable whole-local futures and a positioned result and callback for each arm.
pub(crate) struct RaceSelection<'a> {
    /// Checked result place for executable lowering.
    pub(crate) destination: &'a Place,
    result_slot: usize,
    /// Arms in authored order, shared by callback projection and executable lowering.
    pub(crate) arms: [RaceArmSelection<'a>; 2],
}

/// The source callback and its exact owned input.
pub(crate) struct RaceArmSelection<'a> {
    /// Checked evaluator for this future.
    pub(crate) arm: &'a RaceArm,
    /// Whole place moved into the race.
    pub(crate) future: &'a Place,
    future_slot: usize,
}

impl<'a> RaceSelection<'a> {
    /// Select only the source storage that has an independent native declaration in this checked frame.
    pub(crate) fn checked(destination: Option<&'a Place>, arms: &'a [RaceArm]) -> Result<Self, &'static str> {
        let (destination, result_slot) = destination
            .and_then(|place| whole_slot(place).map(|slot| (place, slot)))
            .ok_or("unsupported Body IR native Race without a whole result local")?;
        let [first, second] = arms else {
            return Err("unsupported Body IR native Race arm count");
        };
        Ok(Self {
            destination,
            result_slot,
            arms: [RaceArmSelection::checked(first)?, RaceArmSelection::checked(second)?],
        })
    }

    /// Keep declaration positions and the selector's owned inputs without retaining the executable arms.
    pub(crate) fn into_facts(self, start: usize, statement: usize, branches: &[ClosureBranch]) -> CollectionCallFacts {
        CollectionCallFacts {
            local: self.result_slot,
            kind: CollectionCallKind::Race(CheckedRace {
                arms: self.arms.map(|arm| CheckedRaceArm {
                    future: arm.future_slot,
                    binding: arm.arm.binding.index(),
                }),
                statement,
                branches: branches.to_vec(),
            }),
            start,
            text_literal: None,
        }
    }
}

impl<'a> RaceArmSelection<'a> {
    /// Extract the checked move from the same local the callback declaration is keyed to.
    fn checked(arm: &'a RaceArm) -> Result<Self, &'static str> {
        if let Operand::Place(read) = &arm.awaitable
            && read.fact == OwnershipFact::Move
            && let Some(future_slot) = whole_slot(&read.place)
        {
            return Ok(Self {
                arm,
                future: &read.place,
                future_slot,
            });
        }
        Err("unsupported Body IR native Race without an owned future local")
    }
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
