//! Preserve fixed and carrier-selected runtime calls in the same declaration order.

use internal_models_native::namespace_nominal_records::{NominalFrameVersion, RuntimeCallFacts};

use super::{Cell, Project};

/// Encode the optional carrier only in rows whose schema admits it.
pub(super) fn project(calls: &[RuntimeCallFacts], version: NominalFrameVersion) -> Cell {
    Cell::List(
        calls
            .iter()
            .map(|call| {
                let mut fields = vec![call.path.project(), call.start.project()];
                if version.has_typed_runtime() {
                    fields.push(call.local.project());
                }
                Cell::Tuple(fields)
            })
            .collect(),
    )
}

/// Restore runtime positions from either the fixed or the carrier-selected row schema.
pub(super) fn restore(value: Cell, version: NominalFrameVersion) -> Result<Vec<RuntimeCallFacts>, String> {
    let Cell::List(rows) = value else {
        return Err("invalid namespace runtime call list".into());
    };
    rows.into_iter()
        .map(|call| {
            let Cell::Tuple(mut fields) = call else {
                return Err("invalid namespace runtime call".into());
            };
            let local = if version.has_typed_runtime() {
                Option::<usize>::restore(fields.pop().ok_or("missing namespace runtime carrier")?)?
            } else {
                None
            };
            let [path, start] = fields.try_into().map_err(|_| "invalid namespace runtime call fields")?;
            Ok(RuntimeCallFacts {
                path: String::restore(path)?,
                start: usize::restore(start)?,
                local,
            })
        })
        .collect()
}
