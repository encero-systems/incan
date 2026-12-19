//! Guarded static operations projected before any checked executable is opened.

use std::collections::BTreeSet;

use incan_semantics_core::{IncanType, SemanticSourceTargetKind, SymbolOrigin, encode_checked_declaration_identity};
use internal_models_native::namespace_nominal_records::{
    NominalFrameProfile, NominalFrameVersion, NominalOperationDirectory, StaticAccessFacts, StaticCollectionOperation,
    StaticCollectionReadFacts, StaticFieldWriteFacts, StaticMatchBinding, StaticMethodFacts, StaticReceiverProjection,
};

use super::{Cell, Project, closure_sites, collections, native_calls, restore_identity};

/// Write the checked static receiver and its selected method, retaining their independent provenance.
pub(super) fn project_static_method(call: &StaticMethodFacts, version: NominalFrameVersion) -> Cell {
    let mut fields = vec![
        encode_checked_declaration_identity(&call.target).project(),
        call.member.project(),
        encode_checked_declaration_identity(&call.storage).project(),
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
            Cell::Some(projection) => Some(restore_projection(*projection, version, false)?),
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
fn restore_projection(
    value: Cell,
    version: NominalFrameVersion,
    accepts_whole: bool,
) -> Result<StaticReceiverProjection, String> {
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
    if fields.is_empty() && !accepts_whole {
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
        encode_checked_declaration_identity(&access.storage).project(),
        access.storage_type.project(),
        access.start.project(),
    ])
}

/// Admit only a canonical checked cell selected by a read.
pub(super) fn restore_static_access(value: Cell, version: NominalFrameVersion) -> Result<StaticAccessFacts, String> {
    let Cell::Tuple(fields) = value else {
        return Err("invalid namespace static access".into());
    };
    let [storage, storage_type, start] = fields
        .try_into()
        .map_err(|_| "invalid namespace static access fields")?;
    let access = StaticAccessFacts {
        storage: restore_identity(&String::restore(storage)?)?,
        storage_type: IncanType::restore(storage_type)?,
        start: usize::restore(start)?,
    };
    if !matches!(
        access.storage.origin,
        SymbolOrigin::Module(_) | SymbolOrigin::Package { .. }
    ) || !(matches!(
        access.storage.kind,
        SemanticSourceTargetKind::Static | SemanticSourceTargetKind::Const
    ) || version.has_static_snapshots() && access.is_callable_cell())
    {
        return Err("invalid namespace static access identity".into());
    }
    Ok(access)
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
    let storage = restore_static_access(storage, version)?;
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
        field: restore_projection(field, version, false)?,
        operand,
    })
}

/// Preserve a guarded operation and its checked receiver, inputs and destination.
pub(super) fn project_static_collection_read(read: &StaticCollectionReadFacts, version: NominalFrameVersion) -> Cell {
    let (method, comparison) = match read.operation {
        StaticCollectionOperation::Membership => (None, None),
        StaticCollectionOperation::DictionaryEntry => (None, Some(11)),
        StaticCollectionOperation::PatternMatch => (None, Some(12)),
        StaticCollectionOperation::Dictionary(method) => (
            Some(incan_lang::lang::surface::dict_methods::as_str(method).to_owned()),
            None,
        ),
        StaticCollectionOperation::TextComparison(comparison) => {
            (None, Some(super::collections::comparison_tag(comparison)))
        }
        StaticCollectionOperation::StructuralComparison(comparison) => {
            (None, Some(19 + super::collections::comparison_tag(comparison)))
        }
        StaticCollectionOperation::FieldCopy => (None, Some(6)),
        StaticCollectionOperation::DictionaryWrite(method) => (
            Some(incan_lang::lang::surface::dict_methods::as_str(method).to_owned()),
            Some(10),
        ),
        StaticCollectionOperation::SetWrite(method) => (
            Some(incan_lang::lang::surface::set_methods::as_str(method).to_owned()),
            Some(18),
        ),
        StaticCollectionOperation::ListSnapshotWrite(method) => (
            Some(incan_lang::lang::surface::list_methods::as_str(method).to_owned()),
            Some(13),
        ),
        StaticCollectionOperation::ListSnapshotSlice => (None, Some(14)),
        StaticCollectionOperation::ListSnapshotIndex => (None, Some(15)),
        StaticCollectionOperation::ScalarRead => (None, Some(16)),
        StaticCollectionOperation::ScalarWrite => (None, Some(17)),
        StaticCollectionOperation::Format(style) => (
            None,
            Some(match style {
                incan_semantics_core::body_ir::FormatStyle::Display => 7,
                incan_semantics_core::body_ir::FormatStyle::Debug => 8,
                incan_semantics_core::body_ir::FormatStyle::TypeParameterDisplay => 9,
            }),
        ),
    };
    let mut fields = vec![
        project_static_access(&read.storage),
        project_projection(&read.receiver, version),
        method.project(),
        read.arity.project(),
        read.result.project(),
        Cell::List(
            read.operands
                .iter()
                .map(|operand| native_calls::project_native_operand(operand, version))
                .collect(),
        ),
    ];
    if version.has_static_observations() {
        fields.push(comparison.project());
    }
    if version.has_static_matches() {
        fields.push(Cell::List(
            read.match_bindings
                .iter()
                .map(|binding| Cell::Tuple(vec![binding.local.project(), binding.copy_payload.project()]))
                .collect(),
        ));
    }
    if version.has_operation_sites() {
        fields.push(read.reversed.project());
    }
    Cell::Tuple(fields)
}

/// Admit only receiver selections that can forward the checked operation through their shared static guard.
pub(super) fn restore_static_collection_read(
    value: Cell,
    profile: NominalFrameProfile,
) -> Result<StaticCollectionReadFacts, String> {
    let version = profile.demands();
    let Cell::Tuple(mut fields) = value else {
        return Err("invalid namespace guarded collection read".into());
    };
    let reversed = if version.has_operation_sites() {
        bool::restore(fields.pop().ok_or("missing checked guarded comparison operand order")?)?
    } else {
        false
    };
    let match_bindings = if version.has_static_matches() {
        let Some(Cell::List(bindings)) = fields.pop() else {
            return Err("missing namespace guarded match bindings".into());
        };
        bindings
            .into_iter()
            .map(restore_match_binding)
            .collect::<Result<Vec<_>, _>>()?
    } else {
        Vec::new()
    };
    let comparison = if version.has_static_observations() {
        Option::<usize>::restore(fields.pop().ok_or("missing namespace static observation")?)?
    } else {
        None
    };
    let [access, receiver, method, arity, result, Cell::List(operands)]: [_; 6] = fields
        .try_into()
        .map_err(|_| "invalid namespace guarded collection read fields")?
    else {
        return Err("invalid namespace guarded collection operands".into());
    };
    let storage = restore_static_access(access, version)?;
    let method = Option::<String>::restore(method)?;
    let operation = match (method, comparison) {
        (None, None) => StaticCollectionOperation::Membership,
        (None, Some(6)) => StaticCollectionOperation::FieldCopy,
        (None, Some(11)) if version.has_guarded_entries() => StaticCollectionOperation::DictionaryEntry,
        (None, Some(12)) if version.has_static_matches() => StaticCollectionOperation::PatternMatch,
        (None, Some(14)) if version.has_static_snapshots() => StaticCollectionOperation::ListSnapshotSlice,
        (None, Some(15)) if version.has_static_snapshots() => StaticCollectionOperation::ListSnapshotIndex,
        (None, Some(16)) if version.has_static_snapshots() => StaticCollectionOperation::ScalarRead,
        (None, Some(17)) if version.has_static_snapshots() => StaticCollectionOperation::ScalarWrite,
        (None, Some(7)) => StaticCollectionOperation::Format(incan_semantics_core::body_ir::FormatStyle::Display),
        (None, Some(8)) => StaticCollectionOperation::Format(incan_semantics_core::body_ir::FormatStyle::Debug),
        (None, Some(9)) => {
            StaticCollectionOperation::Format(incan_semantics_core::body_ir::FormatStyle::TypeParameterDisplay)
        }
        (None, Some(comparison @ 19..=24)) if version >= NominalFrameVersion::GuardedStructuralComparisons => {
            StaticCollectionOperation::StructuralComparison(super::collections::restore_comparison(comparison - 19)?)
        }
        (None, Some(comparison)) => {
            StaticCollectionOperation::TextComparison(super::collections::restore_comparison(comparison)?)
        }
        (Some(method), Some(10)) => StaticCollectionOperation::DictionaryWrite(
            incan_lang::lang::surface::dict_methods::from_str(&method)
                .ok_or("invalid namespace guarded dictionary write")?,
        ),
        (Some(method), Some(18)) if version >= NominalFrameVersion::GuardedSetWrites => {
            StaticCollectionOperation::SetWrite(
                incan_lang::lang::surface::set_methods::from_str(&method)
                    .ok_or("invalid namespace guarded set write")?,
            )
        }
        (Some(method), Some(13)) if version.has_static_snapshots() => StaticCollectionOperation::ListSnapshotWrite(
            incan_lang::lang::surface::list_methods::from_str(&method)
                .ok_or("invalid namespace static vector method")?,
        ),
        (Some(method), None) => StaticCollectionOperation::Dictionary(
            incan_lang::lang::surface::dict_methods::from_str(&method)
                .ok_or("invalid namespace guarded dictionary method")?,
        ),
        _ => return Err("conflicting namespace guarded read kinds".into()),
    };
    let arity = usize::restore(arity)?;
    let result = Option::<usize>::restore(result)?;
    let operands = operands
        .into_iter()
        .map(|operand| native_calls::restore_native_operand(operand, version))
        .collect::<Result<Vec<_>, _>>()?;
    let receiver = restore_projection(receiver, version, true)?;
    let mut matched_locals = BTreeSet::new();
    if storage.storage.kind != SemanticSourceTargetKind::Static
        || reversed
            && !matches!(
                operation,
                StaticCollectionOperation::TextComparison(_) | StaticCollectionOperation::StructuralComparison(_)
            )
        || !operation.accepts_arity(arity)
        || matches!(operation, StaticCollectionOperation::StructuralComparison(_))
            && arity == 0
            && !matches!(
                profile.operation_directory(),
                NominalOperationDirectory::Expanded
                    | NominalOperationDirectory::Compact
                    | NominalOperationDirectory::Inline
            )
        || matches!(operation, StaticCollectionOperation::TextComparison(_)) && result.is_some()
        || matches!(
            operation,
            StaticCollectionOperation::FieldCopy
                | StaticCollectionOperation::Format(_)
                | StaticCollectionOperation::DictionaryWrite(_)
                | StaticCollectionOperation::SetWrite(_)
                | StaticCollectionOperation::StructuralComparison(_)
                | StaticCollectionOperation::DictionaryEntry
                | StaticCollectionOperation::PatternMatch
        ) && result.is_some()
        || matches!(operation, StaticCollectionOperation::SetWrite(_)) && !receiver.fields.is_empty()
        || operation.uses_whole_cell_selection() && result.is_some()
        || operation == StaticCollectionOperation::PatternMatch && !receiver.fields.is_empty()
        || operation.uses_whole_cell_selection() && !receiver.fields.is_empty()
        || operation != StaticCollectionOperation::PatternMatch && !match_bindings.is_empty()
        || match_bindings
            .iter()
            .any(|binding| !matched_locals.insert(binding.local))
        || operands.iter().any(|operand| operand.parameter >= arity)
        || operands.windows(2).any(|pair| pair[0].parameter >= pair[1].parameter)
    {
        return Err("invalid namespace guarded collection selection".into());
    }
    Ok(StaticCollectionReadFacts {
        storage,
        receiver,
        operation,
        reversed,
        arity,
        result,
        operands,
        match_bindings,
    })
}

/// Restore one ordered, typed result slot of the guarded match.
fn restore_match_binding(value: Cell) -> Result<StaticMatchBinding, String> {
    let Cell::Tuple(fields) = value else {
        return Err("invalid namespace guarded match binding".into());
    };
    let [local, copy] = fields
        .try_into()
        .map_err(|_| "invalid namespace guarded match binding fields")?;
    Ok(StaticMatchBinding {
        local: usize::restore(local)?,
        copy_payload: bool::restore(copy)?,
    })
}
