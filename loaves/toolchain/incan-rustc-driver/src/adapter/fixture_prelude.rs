//! Select the installed Callable prelude for native Rust fixtures.

use std::sync::{Arc, OnceLock};

use incan_driver::unit::UnitDescription;
use incan_frontend::loaf_index::LoafIndex;

/// Bind the same compiled prelude owner that Oven selects for an ordinary source unit.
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
            let selected = unit
                .loaves
                .iter()
                .find(|loaf| loaf.standard && loaf.name == prelude)
                .ok_or("Oven's unit descriptor has no standard prelude")?;
            let entry = LoafIndex::standard(prelude, &selected.dir).map_err(|why| why.to_string())?;
            LoafIndex::new([entry]).map(Arc::new).map_err(|why| why.to_string())
        })
        .clone()
}
