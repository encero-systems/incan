//! Select the installed standard providers for native Rust fixtures.

use std::sync::{Arc, OnceLock};

use incan_driver::unit::UnitDescription;
use incan_frontend::loaf_index::LoafIndex;

/// Bind Oven's standard providers and the installed Rust headers supplied to ordinary checking.
pub(crate) fn selected() -> Result<Arc<LoafIndex>, String> {
    static PRELUDE: OnceLock<Result<Arc<LoafIndex>, String>> = OnceLock::new();
    PRELUDE.get_or_init(|| load("release")).clone()
}

/// Bind the matching debug standard supplies for focused source-level compiler tests.
pub(crate) fn selected_debug() -> Result<Arc<LoafIndex>, String> {
    static PRELUDE: OnceLock<Result<Arc<LoafIndex>, String>> = OnceLock::new();
    PRELUDE.get_or_init(|| load("debug")).clone()
}

/// Describe one fixture with its actual profile and admit the exact standard and native providers Oven selected.
fn load(profile: &str) -> Result<Arc<LoafIndex>, String> {
    let prelude = incan_lang::lang::stdlib::find_namespace(incan_lang::lang::stdlib::STDLIB_PRELUDE_SEGMENT)
        .and_then(|namespace| namespace.package)
        .ok_or("the standard prelude has no owning Loaf")?;
    let directory = tempfile::tempdir().map_err(|why| why.to_string())?;
    let source = directory.path().join("prelude_probe.incn");
    std::fs::write(&source, "def main() -> None:\n    pass\n").map_err(|why| why.to_string())?;
    let descriptor = super::tests::describe_native_fixture(&source, profile).map_err(|why| why.to_string())?;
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
    let mut index = LoafIndex::new(entries).map_err(|why| why.to_string())?;
    for path in &unit.rust_abi {
        index.admit_rust_abi_cache(path).map_err(|why| why.to_string())?;
    }
    index.declare_rust_crates(unit.rust_crates.iter().cloned());
    index.bind_rust_crates(
        unit.externs
            .iter()
            .map(|native| (native.name.as_str(), native.path.as_path())),
    );
    Ok(Arc::new(index))
}
