//! Guarded source method calls projected before any checked executable is opened.

use incan_semantics_core::{IncanType, SemanticSourceTargetKind, SymbolOrigin, encode_incan_symbol_identity};
use internal_models_native::namespace_nominal_records::{
    NominalFrameVersion, StaticAccessFacts, StaticFieldWriteFacts, StaticMethodFacts, StaticReceiverProjection,
};

use super::{Cell, Project, closure_sites, collections, native_calls, restore_identity};

/// Write the checked static receiver and its selected method, retaining their independent provenance.
pub(super) fn project_static_method(call: &StaticMethodFacts, version: NominalFrameVersion) -> Cell {
    let mut fields = vec![
        encode_incan_symbol_identity(&call.target).project(),
        call.member.project(),
        encode_incan_symbol_identity(&call.storage).project(),
        call.storage_type.project(),
        call.mutable.project(),
        call.start.project(),
    ];
    if version.has_static_projection() {
        let projection = call
            .projection
            .as_ref()
            .map(|projection| project_projection(projection, version));
        fields.push(projection.map_or(Cell::None, |projection| Cell::Some(Box::new(projection))));
    }
    Cell::Tuple(fields)
}

/// Admit the selector only when it names a source method and a retained static cell.
pub(super) fn restore_static_method(value: Cell, version: NominalFrameVersion) -> Result<StaticMethodFacts, String> {
    let Cell::Tuple(mut fields) = value else {
        return Err("invalid namespace guarded method".into());
    };
    let projection = if version.has_static_projection() {
        match fields.pop().ok_or("missing namespace static receiver projection")? {
            Cell::None => None,
            Cell::Some(projection) => Some(restore_projection(*projection, version)?),
            _ => return Err("invalid namespace static receiver projection".into()),
        }
    } else {
        None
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
    let mutable = bool::restore(mutable)?;
    if mutable && projection.is_some() {
        return Err("namespace projected static method requires a shared receiver".into());
    }
    Ok(StaticMethodFacts {
        target,
        member: String::restore(member)?,
        storage,
        storage_type: IncanType::restore(ty)?,
        mutable,
        projection,
        start: usize::restore(start)?,
    })
}

/// Project the canonical field path and lexical address shared by guarded forwarders and writers.
fn project_projection(projection: &StaticReceiverProjection, version: NominalFrameVersion) -> Cell {
    Cell::Tuple(vec![
        collections::project_fields(&projection.fields),
        projection.statement.project(),
        Cell::List(
            projection
                .branches
                .iter()
                .map(|branch| closure_sites::project_closure_branch(branch, version))
                .collect(),
        ),
    ])
}

/// Restore the guarded fields with the exact lexical branch path that names the native forwarder.
fn restore_projection(value: Cell, version: NominalFrameVersion) -> Result<StaticReceiverProjection, String> {
    let Cell::Tuple(fields) = value else {
        return Err("invalid namespace static receiver projection".into());
    };
    let [fields, statement, Cell::List(branches)]: [_; 3] = fields
        .try_into()
        .map_err(|_| "invalid namespace static receiver projection fields")?
    else {
        return Err("invalid namespace static receiver projection source".into());
    };
    let fields = collections::restore_fields(fields)?;
    if fields.is_empty() {
        return Err("namespace static receiver projection has no selected field".into());
    }
    Ok(StaticReceiverProjection {
        fields,
        statement: usize::restore(statement)?,
        branches: branches
            .into_iter()
            .map(|row| closure_sites::restore_closure_branch(row, version))
            .collect::<Result<_, _>>()?,
    })
}

/// Keep one whole-cell access's identity and checked type independently of the executable value it reads.
pub(super) fn project_static_access(access: &StaticAccessFacts) -> Cell {
    Cell::Tuple(vec![
        encode_incan_symbol_identity(&access.storage).project(),
        access.storage_type.project(),
        access.start.project(),
    ])
}

/// Admit only a canonical checked cell selected by a read.
pub(super) fn restore_static_access(value: Cell) -> Result<StaticAccessFacts, String> {
    let Cell::Tuple(fields) = value else {
        return Err("invalid namespace static access".into());
    };
    let [storage, storage_type, start] = fields
        .try_into()
        .map_err(|_| "invalid namespace static access fields")?;
    let storage = restore_identity(&String::restore(storage)?)?;
    if !matches!(storage.origin, SymbolOrigin::Module(_) | SymbolOrigin::Package { .. })
        || !matches!(
            storage.kind,
            SemanticSourceTargetKind::Static | SemanticSourceTargetKind::Const
        )
    {
        return Err("invalid namespace static access identity".into());
    }
    Ok(StaticAccessFacts {
        storage,
        storage_type: IncanType::restore(storage_type)?,
        start: usize::restore(start)?,
    })
}

/// Retain the checked field replacement independently of its executable and preserve its written operand.
pub(super) fn project_static_write(write: &StaticFieldWriteFacts, version: NominalFrameVersion) -> Cell {
    Cell::Tuple(vec![
        project_static_access(&write.storage),
        project_projection(&write.field, version),
        write.operand.as_ref().map_or(Cell::None, |operand| {
            Cell::Some(Box::new(native_calls::project_native_operand(operand, version)))
        }),
    ])
}

/// Restore one guarded write with an exact static identity and a canonically selected field.
pub(super) fn restore_static_write(value: Cell, version: NominalFrameVersion) -> Result<StaticFieldWriteFacts, String> {
    let Cell::Tuple(fields) = value else {
        return Err("invalid namespace static field write".into());
    };
    let [storage, field, operand] = fields
        .try_into()
        .map_err(|_| "invalid namespace static field write fields")?;
    let storage = restore_static_access(storage)?;
    if storage.storage.kind != SemanticSourceTargetKind::Static {
        return Err("invalid namespace static field write identity".into());
    }
    let operand = match operand {
        Cell::None => None,
        Cell::Some(operand) => Some(native_calls::restore_native_operand(*operand, version)?),
        _ => return Err("invalid namespace static field write operand".into()),
    };
    if operand.as_ref().is_some_and(|operand| operand.parameter != 0) {
        return Err("invalid namespace static field write operand slot".into());
    }
    Ok(StaticFieldWriteFacts {
        storage,
        field: restore_projection(field, version)?,
        operand,
    })
}
