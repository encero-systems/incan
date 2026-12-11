//! Guarded source method calls projected before any checked executable is opened.

use incan_semantics_core::{IncanType, SemanticSourceTargetKind, SymbolOrigin, encode_incan_symbol_identity};
use internal_models_native::namespace_nominal_records::StaticMethodFacts;

use super::{Cell, Project, restore_identity};

/// Write the checked static receiver and its selected method, retaining their independent provenance.
pub(super) fn project_static_method(call: &StaticMethodFacts) -> Cell {
    Cell::Tuple(vec![
        encode_incan_symbol_identity(&call.target).project(),
        call.member.project(),
        encode_incan_symbol_identity(&call.storage).project(),
        call.storage_type.project(),
        call.mutable.project(),
        call.start.project(),
    ])
}

/// Admit the selector only when it names a source method and a retained static cell.
pub(super) fn restore_static_method(value: Cell) -> Result<StaticMethodFacts, String> {
    let Cell::Tuple(fields) = value else {
        return Err("invalid namespace guarded method".into());
    };
    let [target, member, storage, ty, mutable, start] = fields
        .try_into()
        .map_err(|_| "invalid namespace guarded method fields")?;
    let target = restore_identity(&String::restore(target)?)?;
    let storage = restore_identity(&String::restore(storage)?)?;
    if target.kind != SemanticSourceTargetKind::Method
        || !matches!(target.origin, SymbolOrigin::Module(_) | SymbolOrigin::Package { .. })
        || storage.kind != SemanticSourceTargetKind::Static
        || !matches!(storage.origin, SymbolOrigin::Module(_) | SymbolOrigin::Package { .. })
    {
        return Err("invalid namespace guarded method selection".into());
    }
    Ok(StaticMethodFacts {
        target,
        member: String::restore(member)?,
        storage,
        storage_type: IncanType::restore(ty)?,
        mutable: bool::restore(mutable)?,
        start: usize::restore(start)?,
    })
}
