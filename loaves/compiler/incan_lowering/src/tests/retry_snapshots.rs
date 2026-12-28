//! A completed instance-lowering attempt releases its retry-only snapshot before the published plan is assembled.

use std::cell::Cell;
use std::sync::Arc;

use incan_semantics_core::body_ir::BodyIrModule;

use super::{Finishing, Inventories};
use crate::native_type_identity::ConstructorIndex;
use crate::options::ClosedCarrierSignatures;
use crate::program_context::synthetic_program_context;
use crate::program_entries::no_emitted_frames;

thread_local! {
    /// The retry snapshots alive on this thread, and how many it has taken.
    static SNAPSHOTS: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
}

/// A retry snapshot's place among the live ones on this thread, given back when the snapshot is released.
pub(super) struct HeldSnapshot;

impl HeldSnapshot {
    /// Count one more snapshot alive and taken.
    pub(super) fn take() -> Self {
        SNAPSHOTS.with(|counts| {
            let (live, taken) = counts.get();
            counts.set((live + 1, taken + 1));
        });
        Self
    }
}

impl Drop for HeldSnapshot {
    fn drop(&mut self) {
        SNAPSHOTS.with(|counts| {
            let (live, taken) = counts.get();
            counts.set((live.saturating_sub(1), taken));
        });
    }
}

/// An attempt over an empty unit: it has no generic instance to lower, so it completes.
fn completing_attempt() -> Finishing<'static> {
    let module = Arc::new(BodyIrModule::declarations_only("app".into()));
    let constructors = Arc::new(ConstructorIndex::default());
    Finishing {
        template_constructors: constructors.clone(),
        constructors: constructors.clone(),
        source_context: module.clone(),
        template_references: Vec::new(),
        context: module.clone(),
        program: synthetic_program_context(&module, constructors),
        owners: Vec::new(),
        sources: Default::default(),
        files: Default::default(),
        entry_owner: "app".into(),
        entry_file: "app.incn".into(),
        intrinsics: Vec::new(),
        closed_carrier_signatures: ClosedCarrierSignatures::default(),
        inventories: Inventories::default(),
        emitted_frames: no_emitted_frames(),
        statics: Vec::new(),
        unions: Vec::new(),
        retained_nominals: Vec::new(),
        products: None,
    }
}

/// A declaration-owned runtime call suspends the unit with its ordinary roster still pending.
#[test]
fn runtime_declaration_suspends_before_ordinary_frames() -> Result<(), crate::LoweringError> {
    let mut finishing = completing_attempt();
    let path = "incan_native_runtime::initialize_binding";
    Arc::make_mut(&mut finishing.context).runtime_binding_scopes = vec![("incan_native_runtime".into(), Vec::new())];
    finishing
        .inventories
        .externals
        .push(incan_mir_plan_native::ExternalFunction {
            loan_contract: Default::default(),
            path: path.into(),
            type_arguments: Vec::new(),
            parameters: Vec::new(),
            return_type: incan_mir_plan_native::PlanType::Unit,
            span: incan_mir_plan_native::source_span("app.incn", 1, 1),
        });
    let outcome = finishing.start_ordinary(
        super::OrdinaryInputs {
            entry: 0,
            tests: Default::default(),
            owner_count: 0,
            checked_links: Default::default(),
            scalar_bodies: Default::default(),
            scalar_products: None,
            report: None,
        },
        "program",
        false,
        &mut crate::PlanAdmissions::default(),
    )?;
    let super::UnitAttempt::NeedsRuntime(continuation, requirements) = outcome else {
        return Err("runtime declaration did not suspend ordinary planning".into());
    };
    assert!(continuation.ordinary.is_some());
    assert!(continuation.emitted_frames.body_positions.is_empty());
    assert_eq!(requirements.len(), 1);
    assert_eq!(requirements[0].path, path);
    Ok(())
}

/// A completed attempt takes one retry snapshot and has released it when it returns, while the attempt it returns is
/// still alive: `finish_unit_plan` then assembles the published plan without the retry-only copies of the inventories.
#[test]
fn a_completed_attempt_releases_its_retry_snapshot_before_publication() -> Result<(), String> {
    SNAPSHOTS.with(|counts| counts.set((0, 0)));
    let attempt = completing_attempt().lower_generic_instances(0)?;
    let (live, taken) = SNAPSHOTS.with(Cell::get);
    assert!(attempt.is_ok(), "an empty unit needed runtime declarations");
    assert_eq!(taken, 1, "the attempt took no retry snapshot");
    assert_eq!(live, 0, "the completed attempt still holds its retry snapshot");
    Ok(())
}
