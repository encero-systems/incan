//! Restore the checked API projection and scope every noncanonical coordinate to its published source receipt.

use incan_semantics_core::HirSourceSpan;
use internal_models_native::library_checked_signature;
use internal_models_native::library_fact_values::{canonical_field_bytes, project};
use internal_models_native::library_signature_positions::{self, MemberPosition, MemberStep};

use crate::api_metadata::ApiDeclaration;
use crate::typechecker::{CheckedCellProjection, NamespaceCell, to_atom, to_cell};

use super::signature_positions;

/// Store the declared checked signature, vacating authored spans only when its source receipt supplies an overlay.
pub(super) fn split(declaration: &ApiDeclaration, capture: bool) -> Result<(Vec<u8>, Vec<MemberPosition>), String> {
    let mut cell = declaration.project();
    let mut positions = Vec::new();
    prepare(&mut cell, &mut Vec::new(), &mut positions, capture)?;
    positions.sort_unstable_by(|left, right| left.path.cmp(&right.path));
    Ok((library_checked_signature::encode(to_atom(cell))?, positions))
}

/// Restore authored coordinates only from the typed receipt bound to this declaration.
pub(super) fn restore<T: serde::de::DeserializeOwned>(
    signature: &[u8],
    positions: Option<&[u8]>,
    identity: &str,
) -> Result<T, String> {
    let mut cell = projected(signature)?;
    if let Some(positions) = positions {
        apply(&mut cell, library_signature_positions::decode(positions, identity)?)?;
    }
    let declaration = ApiDeclaration::restore(cell)?;
    // The existing declaration reader also serves generic named and scoped callers.
    internal_models_native::library_fact_values::restore(project(&declaration)?)
}

/// Decode only canonical fields while computing the producer's established semantic digest.
pub(super) fn canonical_signature(signature: &[u8]) -> Result<Vec<u8>, String> {
    let mut value = project(&ApiDeclaration::restore(projected(signature)?)?)?;
    signature_positions::strip(&mut value);
    canonical_field_bytes(&value)
}

/// Restore the namespace's typed projection without consulting any authored positions.
fn projected(signature: &[u8]) -> Result<NamespaceCell, String> {
    to_cell(library_checked_signature::decode(signature)?).map_err(|error| error.to_string())
}

/// Extract the authored coordinate fields in the typed order shared by roots and scoped declarations.
pub(super) fn vacate(cell: &mut NamespaceCell) -> Result<Vec<MemberPosition>, String> {
    let mut positions = Vec::new();
    prepare(cell, &mut Vec::new(), &mut positions, true)?;
    positions.sort_unstable_by(|left, right| left.path.cmp(&right.path));
    Ok(positions)
}

/// Apply the selected members to the vacant coordinates of one exact checked signature.
pub(super) fn apply(cell: &mut NamespaceCell, positions: Vec<MemberPosition>) -> Result<(), String> {
    for member in positions {
        apply_position(cell, &member.path, member.span.ok_or("checked source span was absent")?)?;
    }
    Ok(())
}

/// Keep documentation in its separate records and optionally vacate coordinates during this same cell traversal.
fn prepare(
    cell: &mut NamespaceCell,
    path: &mut Vec<MemberStep>,
    positions: &mut Vec<MemberPosition>,
    capture: bool,
) -> Result<(), String> {
    match cell {
        NamespaceCell::Record(fields) | NamespaceCell::Variant(_, fields) => {
            if capture && is_source_span(fields) {
                let span = HirSourceSpan::restore(std::mem::replace(cell, HirSourceSpan::default().project()))?;
                positions.push(MemberPosition {
                    path: path.clone(),
                    span: Some(span),
                });
            } else {
                for (field, child) in fields {
                    if matches!(*field, 0x6e50_d98d_2431 | 0xf7ea_2f6a_ddd6) {
                        *child = NamespaceCell::None;
                        continue;
                    }
                    path.push(MemberStep::Field(*field));
                    prepare(child, path, positions, capture)?;
                    path.pop();
                }
            }
        }
        NamespaceCell::List(values) | NamespaceCell::Tuple(values) => {
            for (index, child) in values.iter_mut().enumerate() {
                let index = u32::try_from(index).map_err(|error| error.to_string())?;
                path.push(MemberStep::Index(index));
                prepare(child, path, positions, capture)?;
                path.pop();
            }
        }
        NamespaceCell::Some(child) => prepare(child, path, positions, capture)?,
        NamespaceCell::Map(entries) => {
            for (index, child) in entries.iter_mut().flat_map(|(key, value)| [key, value]).enumerate() {
                let index = u32::try_from(index).map_err(|error| error.to_string())?;
                path.push(MemberStep::Index(index));
                prepare(child, path, positions, capture)?;
                path.pop();
            }
        }
        _ => {}
    }
    Ok(())
}

/// Select checked span fields by their declared storage identity, including canonical declaration identities.
fn is_source_span(fields: &[(u64, NamespaceCell)]) -> bool {
    use crate::typechecker::source_span_field_ids;
    let ids = source_span_field_ids();
    fields.len() == ids.len()
        && ids
            .iter()
            .all(|identity| fields.iter().any(|(field, _)| field == identity))
}

/// Restore a span only into the exact vacant member reached by the overlay's registered selectors.
fn apply_position(cell: &mut NamespaceCell, path: &[MemberStep], span: HirSourceSpan) -> Result<(), String> {
    if let NamespaceCell::Some(value) = cell {
        return apply_position(value, path, span);
    }
    let Some((step, rest)) = path.split_first() else {
        if let NamespaceCell::Record(fields) = cell
            && is_source_span(fields)
        {
            let previous = std::mem::replace(cell, span.project());
            if HirSourceSpan::restore(previous)? == HirSourceSpan::default() {
                return Ok(());
            }
        }
        return Err("checked source overlay selected a non-vacant span".into());
    };
    let next = match (cell, step) {
        (NamespaceCell::Record(fields) | NamespaceCell::Variant(_, fields), MemberStep::Field(identity)) => fields
            .iter_mut()
            .find(|(field, _)| field == identity)
            .map(|(_, value)| value),
        (NamespaceCell::List(values) | NamespaceCell::Tuple(values), MemberStep::Index(index)) => {
            usize::try_from(*index).ok().and_then(|index| values.get_mut(index))
        }
        (NamespaceCell::Map(entries), MemberStep::Index(index)) => {
            let entry = usize::try_from(index / 2).ok().and_then(|index| entries.get_mut(index));
            entry.map(|(key, value)| if index % 2 == 0 { key } else { value })
        }
        _ => None,
    };
    apply_position(
        next.ok_or("checked source overlay selected an absent member")?,
        rest,
        span,
    )
}
