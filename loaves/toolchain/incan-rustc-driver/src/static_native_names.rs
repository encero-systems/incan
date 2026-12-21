//! Resolve native static helpers from the checked storage owner before injecting rustc declarations.

use std::collections::{BTreeMap, BTreeSet};

use incan_mir_plan_native::PlanExport;
use incan_semantics_core::body_ir::LINKED_STATIC_ACCESSOR_PREFIX;
use sha2::{Digest, Sha256};

use crate::error::PlanError;
use crate::plan::StaticCell;

/// The checked storage symbols of a native unit, addressed by the Plan's storage slots.
pub(crate) struct StaticNativeNames {
    cells: BTreeMap<i64, StaticNativeName>,
    exports: BTreeMap<String, String>,
}

impl StaticNativeNames {
    /// Index the exact declared cells and translate only the legacy paths used by their selected Loaf aliases.
    pub(crate) fn new(statics: &[StaticCell], exports: &[PlanExport]) -> Self {
        let mut seen = BTreeSet::new();
        let mut shared = BTreeSet::new();
        for cell in statics {
            if !seen.insert(cell.initializer.as_str()) {
                shared.insert(cell.initializer.as_str());
            }
        }
        let cells = statics
            .iter()
            .map(|cell| {
                let mut owner = hex::encode(Sha256::digest(cell.initializer.as_bytes()));
                // Checked declarations give each cell its own initializer. Older standalone Plans can explicitly
                // share one initializer across distinct cells. Their declared slot is part of that record's identity.
                if shared.contains(cell.initializer.as_str()) {
                    use std::fmt::Write as _;
                    let _ = write!(owner, "_slot_{}", cell.slot);
                }
                (cell.slot, StaticNativeName { owner })
            })
            .collect::<BTreeMap<_, _>>();
        let exports = exports
            .iter()
            .filter_map(|export| {
                if !export.name.starts_with(LINKED_STATIC_ACCESSOR_PREFIX) {
                    return None;
                }
                let (operation, slot) = exported_cell_address(&export.path)?;
                let cell = cells.get(&slot)?;
                Some((export.path.clone(), format!("crate::{}", cell.accessor(operation))))
            })
            .collect();
        Self { cells, exports }
    }

    /// Find a native owner through the exact storage address admitted by the Plan or checked declaration table.
    pub(crate) fn cell(&self, slot: i64) -> Result<&StaticNativeName, PlanError> {
        self.cells
            .get(&slot)
            .ok_or_else(|| PlanError::UnknownCallee(format!("static slot {slot}")))
    }

    /// Resolve a recorded producer alias without changing its published public name.
    pub(crate) fn export_path<'a>(&'a self, path: &'a str) -> &'a str {
        self.exports.get(path).map_or(path, String::as_str)
    }
}

/// Read the producer-local slot of one of the checked storage alias operations.
fn exported_cell_address(path: &str) -> Option<(&str, i64)> {
    let (operation, text) = path.strip_prefix("crate::__incan_static_")?.rsplit_once('_')?;
    if !matches!(operation, "load" | "store" | "force" | "with_ref" | "with_mut") {
        return None;
    }
    let slot: i64 = text.parse().ok()?;
    (slot.to_string() == text).then_some((operation, slot))
}

/// Native symbols for a cell whose executable initializer may still be pending.
pub(crate) struct StaticNativeName {
    owner: String,
}

impl StaticNativeName {
    /// Name the lock without the placement of this storage among other cells of its unit.
    pub(crate) fn storage(&self) -> String {
        format!("__INCAN_STATIC_{}", self.owner)
    }

    /// Name a declaration-owned native operation on this storage.
    pub(crate) fn accessor(&self, operation: &str) -> String {
        format!("__incan_static_{operation}_{}", self.owner)
    }

    /// Authorize a guarded dispatch under a distinct native declaration.
    pub(crate) fn method(&self, method: &str) -> String {
        format!("__incan_static_method_{}_{method}", self.owner)
    }

    /// Name the completion flag of the module whose first declared cell owns it.
    pub(crate) fn completion_flag(&self) -> String {
        format!("__INCAN_MODULE_COMPLETE_{}", self.owner)
    }

    /// Name the completion query or publication emitted beside the owning declaration.
    pub(crate) fn completion(&self, operation: &str) -> String {
        format!("__incan_module_{operation}_{}", self.owner)
    }
}

#[cfg(test)]
mod tests {
    use super::{LINKED_STATIC_ACCESSOR_PREFIX, PlanError, PlanExport, StaticCell, StaticNativeNames};
    use crate::plan::PlanType;
    use incan_mir_plan_native::plan::static_accessor_name;
    use incan_mir_plan_native::source_span;

    /// A cell's plan location is independent of its own initializer's symbol.
    fn declaration(initializer: &str, slot: i64) -> StaticCell {
        StaticCell {
            initializer: initializer.into(),
            slot,
            ty: PlanType::Int,
            span: source_span("declared.incn", 1, 1),
            module_completion: true,
        }
    }

    /// Moving a native slot keeps its helpers and hidden public aliases bound to the same checked owner.
    #[test]
    fn native_static_helpers_keep_their_declared_storage_identity() -> Result<(), PlanError> {
        let alias = |slot| PlanExport {
            name: format!("{LINKED_STATIC_ACCESSOR_PREFIX}with_ref_source"),
            path: format!("crate::{}", static_accessor_name(slot, "with_ref")),
            declaration: None,
        };
        let before = StaticNativeNames::new(&[declaration("held", 0)], &[alias(0)]);
        let after = StaticNativeNames::new(&[declaration("added", 0), declaration("held", 1)], &[alias(1)]);
        assert_eq!(before.cell(0)?.storage(), after.cell(1)?.storage());
        assert_eq!(
            before.cell(0)?.method("copy_field"),
            after.cell(1)?.method("copy_field")
        );
        assert_eq!(
            before.cell(0)?.completion("initialized"),
            after.cell(1)?.completion("initialized")
        );
        assert_eq!(before.export_path(&alias(0).path), after.export_path(&alias(1).path));
        assert_eq!(
            format!("crate::{}", after.cell(1)?.accessor("with_ref")),
            after.export_path(&alias(1).path)
        );

        let shared = StaticNativeNames::new(&[declaration("once", 0), declaration("once", 1)], &[]);
        assert_ne!(shared.cell(0)?.storage(), shared.cell(1)?.storage());
        Ok(())
    }
}
