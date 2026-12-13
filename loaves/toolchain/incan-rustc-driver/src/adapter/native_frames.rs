//! Positioned executable retirement keeps the declaration and any independently retained product intact.

use super::active_plan::{NativeBodySource, PositionedBodySource};
use crate::native_declarations::{DeclarationIndexes, DeclarationInputs};
use crate::plan::{Function, Plan, PlanType, Terminator, TerminatorKind};
use incan_mir_plan_native::{BasicBlock, FunctionSlot, source_span};
use std::sync::{Arc, Mutex};

/// MIR claims the executable once. Releasing it leaves the separate declaration and retained product usable.
#[test]
fn native_frame_retires_at_its_final_mir_reader() -> Result<(), Box<dyn std::error::Error>> {
    let span = source_span("readers.incn", 1, 1);
    let function = Function::new(
        "producer".into(),
        Vec::new(),
        PlanType::Unit,
        Vec::new(),
        vec![BasicBlock {
            statements: Vec::new(),
            terminator: Terminator {
                kind: TerminatorKind::Return,
                span: span.clone(),
            },
            cleanup: false,
            span: span.clone(),
        }],
        span.clone(),
    );
    let mut slot = FunctionSlot::from(function);
    let retained = slot.share_body();
    let pending = PositionedBodySource(Mutex::new(vec![Some(slot.share_body())]));
    slot.release_executable();
    assert_eq!(slot.name, retained.name);
    assert!(slot.blocks.is_empty());

    let plan = Plan::new(Vec::new(), Vec::new(), Vec::new(), Vec::new(), span);
    let indexes = DeclarationIndexes::new(&plan.functions, &plan.externals);
    let declarations = DeclarationInputs::from_plan(&plan, &indexes);
    let reader = pending.claim(0, &declarations)?;
    assert!(Arc::ptr_eq(&reader, &retained));
    assert!(pending.claim(0, &declarations).is_err());
    let last = Arc::downgrade(&reader);
    assert_eq!(retained.blocks.len(), 1);
    drop(retained);
    drop(reader);
    assert!(last.upgrade().is_none());
    Ok(())
}
