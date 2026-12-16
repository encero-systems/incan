//! Select the installed standard providers for native Rust fixtures.

use std::sync::{Arc, OnceLock};

use incan_driver::unit::UnitDescription;
use incan_frontend::loaf_index::LoafIndex;

/// Bind Oven's standard provider closure so checked fixtures can use its compiled public types.
pub(super) fn selected() -> Result<Arc<LoafIndex>, String> {
    static PRELUDE: OnceLock<Result<Arc<LoafIndex>, String>> = OnceLock::new();
    PRELUDE
        .get_or_init(|| {
            let prelude = incan_lang::lang::stdlib::find_namespace(incan_lang::lang::stdlib::STDLIB_PRELUDE_SEGMENT)
                .and_then(|namespace| namespace.package)
                .ok_or("the standard prelude has no owning Loaf")?;
            let directory = tempfile::tempdir().map_err(|why| why.to_string())?;
            let source = directory.path().join("prelude_probe.incn");
            std::fs::write(&source, "def main() -> None:\n    pass\n").map_err(|why| why.to_string())?;
            let descriptor =
                super::tests::describe_native_fixture(&source, "release").map_err(|why| why.to_string())?;
            let unit = UnitDescription::parse(&descriptor, &source).map_err(|why| why.message)?;
            if !unit.loaves.iter().any(|loaf| loaf.standard && loaf.name == prelude) {
                return Err("Oven's unit descriptor has no standard prelude".into());
            }
            let entries = unit
                .loaves
                .iter()
                .filter(|loaf| loaf.standard)
                .map(|loaf| LoafIndex::standard(&loaf.name, &loaf.dir).map_err(|why| why.to_string()))
                .collect::<Result<Vec<_>, _>>()?;
            LoafIndex::new(entries).map(Arc::new).map_err(|why| why.to_string())
        })
        .clone()
}
