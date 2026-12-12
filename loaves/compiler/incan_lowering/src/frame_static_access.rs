//! Publish whole checked cell reads before their executable opens.

use incan_mir_plan_native::CalleeKind;
use incan_semantics_core::body_ir::{
    ArgumentElement, CallableTarget, Callee, FormatPart, GlobalPlace, Operand, OwnershipFact, Place, Rvalue, Statement,
    StatementKind, StaticDeclaration,
};
use incan_semantics_core::{SemanticSourceTargetKind, SymbolOrigin};
use internal_models_native::namespace_nominal_records::StaticAccessFacts;

use crate::computed_statics::has_native_static_cell;
use crate::decls::static_slot_for;
use crate::function_frames::FrameSelection;
use crate::static_storage::local_cell_snapshot;

/// Record runtime-backed scalar reads in operand order and the destination store after its input.
pub(crate) fn visit_scalar_accesses(
    statement: &Statement,
    statics: &[StaticDeclaration],
    mut retain: impl FnMut(&'static str),
) {
    let mut read = |operand: &Operand| {
        if let Operand::Place(operand) = operand
            && let Some(path) = scalar_cell_path(&operand.place, statics, false)
        {
            retain(path);
        }
    };
    match &statement.kind {
        StatementKind::Assign { place, rvalue } => {
            match rvalue {
                Rvalue::Use(input) | Rvalue::UnaryOp(_, input) => read(input),
                Rvalue::BinaryOp(_, left, right) => {
                    read(left);
                    read(right);
                }
                Rvalue::Format(parts) => {
                    for part in parts {
                        if let FormatPart::Expr { operand, .. } = part {
                            read(operand);
                        }
                    }
                }
                _ => {}
            }
            if let Some(path) = scalar_cell_path(place, statics, true) {
                retain(path);
            }
        }
        StatementKind::Call { args, .. } => args.iter().filter_map(ArgumentElement::as_one).for_each(read),
        StatementKind::Return { value: Some(value) } => read(value),
        StatementKind::If { cond, .. }
        | StatementKind::Assert {
            kind: incan_semantics_core::body_ir::AssertionKind::Condition { cond },
            ..
        } => read(cond),
        _ => {}
    }
}

/// Select only the local runtime cell whose checked scalar type determines an exact ABI.
fn scalar_cell_path(place: &Place, statics: &[StaticDeclaration], store: bool) -> Option<&'static str> {
    if !place.projection.is_empty() {
        return None;
    }
    let storage = place.global()?;
    let slot = crate::decls::static_slot(statics, storage).ok()?;
    let declaration = &statics[slot];
    if storage.identity.kind != SemanticSourceTargetKind::Static
        || has_native_static_cell(declaration)
        || crate::computed_statics::linked_static(declaration).is_some()
    {
        return None;
    }
    let incan_semantics_core::IncanType::Primitive(carrier) = &storage.ty else {
        return None;
    };
    let carrier = crate::types::primitive_type(carrier).ok()?;
    crate::decls::ScalarCellOperation::select(&carrier, store)
        .ok()
        .map(|operation| operation.path())
}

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
                    if target.builtin == Some(incan_lang::lang::builtins::BuiltinFnId::Len) =>
                {
                    args.as_slice()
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
