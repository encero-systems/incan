//! Wire selectors for the checked receiver and identity of explicit Clone calls.

use incan_semantics_core::encode_checked_declaration_identity;
use internal_models_native::namespace_nominal_records::{CloneCallFacts, CloneReceiverStep, NominalFrameVersion};

use super::{Cell, Project, collections, restore_identity};

/// Retain the checked Clone receiver and exact trait slot, without evaluating the selected place.
pub(super) fn project_clone_call(call: &CloneCallFacts, version: NominalFrameVersion) -> Cell {
    let mut fields = vec![
        call.local.project(),
        call.trait_slot
            .as_ref()
            .map(encode_checked_declaration_identity)
            .project(),
        call.checked_slot.project(),
        call.start.project(),
    ];
    if version.has_projected_clone() {
        fields.push(project_place_steps(&call.projection, version));
    }
    Cell::Tuple(fields)
}

/// Reopen the checked facts used to select the clone ABI.
pub(super) fn restore_clone_call(value: Cell, version: NominalFrameVersion) -> Result<CloneCallFacts, String> {
    let Cell::Tuple(mut fields) = value else {
        return Err("invalid namespace clone operation".into());
    };
    let projection = if version.has_projected_clone() {
        restore_place_steps(
            fields.pop().ok_or("missing namespace clone receiver projection")?,
            version,
        )?
    } else {
        Vec::new()
    };
    let [local, trait_slot, checked_slot, start] = fields
        .try_into()
        .map_err(|_| "invalid namespace clone operation fields")?;
    let trait_slot = Option::<String>::restore(trait_slot)?
        .as_deref()
        .map(restore_identity)
        .transpose()?;
    let checked_slot = bool::restore(checked_slot)?;
    if checked_slot && trait_slot.is_none() {
        return Err("checked clone slot has no standard declaration".into());
    }
    Ok(CloneCallFacts {
        local: usize::restore(local)?,
        projection,
        trait_slot,
        checked_slot,
        start: usize::restore(start)?,
    })
}

/// Project ordered canonical fields and checked index inputs without evaluating the selected place.
pub(super) fn project_place_steps(steps: &[CloneReceiverStep], version: NominalFrameVersion) -> Cell {
    Cell::List(
        steps
            .iter()
            .map(|step| {
                let (field, key, tuple) = match step {
                    CloneReceiverStep::Field(field) => (
                        Cell::Some(Box::new(Cell::Tuple(vec![
                            field.name.project(),
                            encode_checked_declaration_identity(&field.identity).project(),
                        ]))),
                        Cell::None,
                        None,
                    ),
                    CloneReceiverStep::Index(key) => (
                        Cell::None,
                        Cell::Some(Box::new(collections::project_text_input(*key))),
                        None,
                    ),
                    CloneReceiverStep::TupleField(slot) => (Cell::None, Cell::None, Some(*slot)),
                    CloneReceiverStep::LiteralIndex(index) => (
                        Cell::None,
                        Cell::Some(Box::new(collections::project_text_input(
                            internal_models_native::namespace_nominal_records::CheckedTextInput::Other,
                        ))),
                        Some(*index),
                    ),
                };
                let mut fields = vec![field, key];
                if version.has_tuple_index_paths() {
                    fields.push(tuple.project());
                }
                Cell::Tuple(fields)
            })
            .collect(),
    )
}

/// Restore an ordered checked place path in the same form used by executable declaration selection.
pub(super) fn restore_place_steps(value: Cell, version: NominalFrameVersion) -> Result<Vec<CloneReceiverStep>, String> {
    let Cell::List(steps) = value else {
        return Err("invalid namespace checked place projection".into());
    };
    steps
        .into_iter()
        .map(|step| restore_clone_step(step, version))
        .collect()
}

/// Restore exactly one canonical field or indexed selection in a Clone receiver.
fn restore_clone_step(value: Cell, version: NominalFrameVersion) -> Result<CloneReceiverStep, String> {
    let Cell::Tuple(mut fields) = value else {
        return Err("invalid namespace clone receiver step".into());
    };
    let tuple = if version.has_tuple_index_paths() {
        Option::<usize>::restore(fields.pop().ok_or("missing namespace tuple field selector")?)?
    } else {
        None
    };
    let [field, key] = fields
        .try_into()
        .map_err(|_| "invalid namespace clone receiver step fields")?;
    match (field, key, tuple) {
        (Cell::None, Cell::None, Some(slot)) => Ok(CloneReceiverStep::TupleField(slot)),
        (Cell::None, Cell::Some(key), Some(slot)) if version.has_literal_index_paths() => {
            if collections::restore_text_input(*key)?
                != internal_models_native::namespace_nominal_records::CheckedTextInput::Other
            {
                return Err("invalid namespace literal index with another key".into());
            }
            Ok(CloneReceiverStep::LiteralIndex(slot))
        }
        (Cell::Some(field), Cell::None, None) => {
            let fields = collections::restore_fields(Cell::List(vec![*field]))?;
            let [field] = fields
                .try_into()
                .map_err(|_| "invalid namespace clone receiver field")?;
            Ok(CloneReceiverStep::Field(field))
        }
        (Cell::None, Cell::Some(key), None) => Ok(CloneReceiverStep::Index(collections::restore_text_input(*key)?)),
        _ => Err("invalid namespace clone receiver step selection".into()),
    }
}
