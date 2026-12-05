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
fn completing_attempt() -> Finishing {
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
        sources: Vec::new(),
        files: Vec::new(),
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
