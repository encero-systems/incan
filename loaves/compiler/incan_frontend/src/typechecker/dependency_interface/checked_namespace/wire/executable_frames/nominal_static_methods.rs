//! Guarded source method calls projected before any checked executable is opened.

use incan_semantics_core::{IncanType, SemanticSourceTargetKind, SymbolOrigin, encode_incan_symbol_identity};
use internal_models_native::namespace_nominal_records::{
    NominalFrameVersion, StaticAccessFacts, StaticMethodFacts, StaticReceiverProjection,
};

use super::{Cell, Project, closure_sites, collections, restore_identity};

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
        let projection = call.projection.as_ref().map(|projection| {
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
        });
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
