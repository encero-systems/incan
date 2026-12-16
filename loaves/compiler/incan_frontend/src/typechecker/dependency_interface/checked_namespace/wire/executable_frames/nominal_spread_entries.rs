//! Encode the ordered checked operands of an aggregate that contains a spread.

use incan_semantics_core::IncanType;
use internal_models_native::namespace_nominal_records::{CheckedLiteralEntry, NativeOperandFacts, NominalFrameVersion};

use super::{Cell, Project, native_calls};

/// Preserve the source role and any carrier-sensitive operand materialization.
pub(super) fn project(entries: &[CheckedLiteralEntry], version: NominalFrameVersion) -> Cell {
    let optional = |input: &Option<NativeOperandFacts>| {
        input.as_ref().map_or(Cell::None, |input| {
            Cell::Some(Box::new(native_calls::project_native_operand(input, version)))
        })
    };
    Cell::List(
        entries
            .iter()
            .map(|entry| {
                let (tag, first, second, source) = match entry {
                    CheckedLiteralEntry::Value(value) => (0usize, optional(value), Cell::None, Cell::None),
                    CheckedLiteralEntry::Pair([key, value]) => (1, optional(key), optional(value), Cell::None),
                    CheckedLiteralEntry::Spread(source) => (2, optional(source), Cell::None, Cell::None),
                    CheckedLiteralEntry::FrozenSetSpread(source) => {
                        (3, Cell::None, Cell::None, Cell::Some(Box::new(source.project())))
                    }
                };
                let mut fields = vec![tag.project(), first, second];
                if version.has_frozen_observations() {
                    fields.push(source);
                }
                Cell::Tuple(fields)
            })
            .collect(),
    )
}

/// Restore exactly the written positions eligible for one checked aggregate entry.
pub(super) fn restore(value: Cell, version: NominalFrameVersion) -> Result<Vec<CheckedLiteralEntry>, String> {
    let Cell::List(rows) = value else {
        return Err("invalid namespace aggregate entries".into());
    };
    let optional = |value, parameter| match value {
        Cell::None => Ok(None),
        Cell::Some(value) => {
            let input = native_calls::restore_native_operand(*value, version)?;
            if input.parameter != parameter {
                return Err(String::from("invalid namespace aggregate operand position"));
            }
            Ok(Some(input))
        }
        _ => Err(String::from("invalid namespace aggregate operand")),
    };
    rows.into_iter()
        .map(|entry| {
            let Cell::Tuple(mut fields) = entry else {
                return Err("invalid namespace aggregate entry".into());
            };
            let source = if version.has_frozen_observations() {
                fields.pop().ok_or("invalid namespace aggregate entry source")?
            } else {
                Cell::None
            };
            let [tag, first, second] = fields
                .try_into()
                .map_err(|_| "invalid namespace aggregate entry fields")?;
            let first = optional(first, 0)?;
            match (usize::restore(tag)?, second, source) {
                (0, Cell::None, Cell::None) => Ok(CheckedLiteralEntry::Value(first)),
                (1, second, Cell::None) => Ok(CheckedLiteralEntry::Pair([first, optional(second, 1)?])),
                (2, Cell::None, Cell::None) => Ok(CheckedLiteralEntry::Spread(first)),
                (3, Cell::None, Cell::Some(source)) if first.is_none() => {
                    Ok(CheckedLiteralEntry::FrozenSetSpread(IncanType::restore(*source)?))
                }
                _ => Err("invalid namespace aggregate entry selection".into()),
            }
        })
        .collect()
}
