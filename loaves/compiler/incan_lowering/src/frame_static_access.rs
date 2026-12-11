//! Publish whole checked cell reads before their executable opens.

use incan_mir_plan_native::CalleeKind;
use incan_semantics_core::body_ir::{
    ArgumentElement, CallableTarget, Callee, GlobalPlace, Operand, OwnershipFact, Rvalue, Statement, StatementKind,
    StaticDeclaration,
};
use incan_semantics_core::{SemanticSourceTargetKind, SymbolOrigin};
use internal_models_native::namespace_nominal_records::StaticAccessFacts;

use crate::computed_statics::has_native_static_cell;
use crate::decls::static_slot_for;
use crate::function_frames::FrameSelection;
use crate::static_storage::local_cell_snapshot;

/// Retain direct snapshots selected by an assignment, result, or explicitly written source call operand.
pub(crate) fn visit_checked_accesses(
    statement: &Statement,
    statics: &[StaticDeclaration],
    mut retain: impl FnMut(StaticAccessFacts),
) {
    let start = statement.span.start;
    let mut read = |operand: &Operand| {
        if let Operand::Place(read) = operand
            && read.place.projection.is_empty()
            && !matches!(read.fact, OwnershipFact::Unknown | OwnershipFact::MutBorrow)
            && let Some(storage) = read.place.global()
            && let Some(access) = checked_access(storage, statics, start)
        {
            retain(access);
        }
    };
    match &statement.kind {
        StatementKind::Assign {
            rvalue: Rvalue::Use(input),
            ..
        }
        | StatementKind::Return { value: Some(input) } => read(input),
        StatementKind::Call { callee, args, .. } => {
            let inputs = match callee {
                Callee::Method(target) if target.canonical.is_some() && target.operation.is_none() => {
                    args.get(1..).unwrap_or_default()
                }
                Callee::Function(CallableTarget::Named(target))
                    if target.builtin.is_none()
                        && target.canonical.as_ref().is_some_and(|identity| {
                            matches!(identity.origin, SymbolOrigin::Module(_) | SymbolOrigin::Package { .. })
                        }) =>
                {
                    args.as_slice()
                }
                _ => &[],
            };
            for input in inputs.iter().filter_map(ArgumentElement::as_one) {
                read(input);
            }
        }
        _ => {}
    }
}

/// Keep only actual checked storage, independent of symbol aliases and module initialization.
fn checked_access(storage: &GlobalPlace, statics: &[StaticDeclaration], start: usize) -> Option<StaticAccessFacts> {
    let identity = &storage.identity;
    if !matches!(
        identity.kind,
        SemanticSourceTargetKind::Static | SemanticSourceTargetKind::Const
    ) || !matches!(identity.origin, SymbolOrigin::Module(_) | SymbolOrigin::Package { .. })
    {
        return None;
    }
    let slot = crate::decls::static_slot(statics, storage).ok()?;
    let declaration = &statics[slot];
    if !has_native_static_cell(declaration) || crate::computed_statics::linked_static(declaration).is_some() {
        return None;
    }
    Some(StaticAccessFacts {
        storage: identity.clone(),
        storage_type: storage.ty.clone(),
        start,
    })
}

/// Resolve the canonical cell in the same unit and choose the native snapshot operation.
pub(crate) fn declare_access(
    frame: &FrameSelection<'_>,
    access: &StaticAccessFacts,
) -> Result<Option<CalleeKind>, String> {
    let slot = static_slot_for(&frame.program.statics, &access.storage, &access.storage_type)?;
    let declaration = &frame.program.statics[slot];
    Ok(if has_native_static_cell(declaration) {
        local_cell_snapshot(declaration, slot)
    } else {
        None
    })
}
