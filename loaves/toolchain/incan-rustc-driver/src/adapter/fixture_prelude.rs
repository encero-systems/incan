//! Select the installed standard providers for native Rust fixtures.

use std::collections::BTreeSet;
use std::sync::{Arc, OnceLock};

use incan_driver::unit::UnitDescription;
use incan_frontend::loaf_index::LoafIndex;

/// Bind Oven's standard providers and the installed Rust headers supplied to ordinary checking, in the profile the
/// home the tests run against holds them in: an installed home holds release-profile standard Loaves, the private home
/// of a support check only debug-profile ones. The release profile is used wherever the home holds it.
pub(crate) fn selected() -> Result<Arc<LoafIndex>, String> {
    static PRELUDE: OnceLock<Result<Arc<LoafIndex>, String>> = OnceLock::new();
    PRELUDE
        .get_or_init(|| {
            let mut refusals = Vec::new();
            for profile in HELD_PROFILES {
                match load(profile) {
                    Ok(index) => return Ok(index),
                    Err(refusal) => refusals.push(format!("{profile}: {refusal}")),
                }
            }
            Err(refusals.join("; "))
        })
        .clone()
}

/// The profiles a home may hold its standard Loaves in, in the order [`selected`] asks Oven for them.
const HELD_PROFILES: [&str; 2] = ["release", "debug"];

/// Bind the matching debug standard supplies for focused source-level compiler tests.
pub(crate) fn selected_debug() -> Result<Arc<LoafIndex>, String> {
    static PRELUDE: OnceLock<Result<Arc<LoafIndex>, String>> = OnceLock::new();
    PRELUDE.get_or_init(|| load("debug")).clone()
}

/// Describe one fixture with its actual profile and admit the exact standard and native providers Oven selected.
fn load(profile: &str) -> Result<Arc<LoafIndex>, String> {
    let directory = tempfile::tempdir().map_err(|why| why.to_string())?;
    let source = directory.path().join("prelude_probe.incn");
    std::fs::write(&source, "def main() -> None:\n    pass\n").map_err(|why| why.to_string())?;
    let descriptor = super::tests::describe_native_fixture(&source, profile).map_err(|why| why.to_string())?;
    let unit = UnitDescription::parse(&descriptor, &source).map_err(|why| why.message)?;
    from_unit(&unit)
}

/// Admit the fixture's standard providers, frozen native headers and graph-selected Rust facts from its own unit.
/// A trivial prelude probe has no demand for Rust items that only the fixture imports, so executable fixtures pass
/// the same unit they compile. The returned shared index lives through checking and Body IR construction.
pub(super) fn from_unit(unit: &UnitDescription) -> Result<Arc<LoafIndex>, String> {
    let prelude = incan_lang::lang::stdlib::find_namespace(incan_lang::lang::stdlib::STDLIB_PRELUDE_SEGMENT)
        .and_then(|namespace| namespace.package)
        .ok_or("the standard prelude has no owning Loaf")?;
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
    if let Some(path) = &unit.graph_rust_demand {
        let facts = LoafIndex::read_rust_abi_cache(path).map_err(|why| why.to_string())?;
        index.add_rust_fact_cache(&BTreeSet::new(), facts);
    }
    Ok(Arc::new(index))
}

/// Give held opaque Rust declarations their real Rust owners without adding them to the authored fixture archive.
/// The modules carry declarations only; their fields and executable bodies remain owned by rustc.
pub(super) fn native_modules(
    module: &incan_semantics_core::body_ir::BodyIrModule,
) -> Vec<incan_semantics_core::body_ir::BodyIrModule> {
    use incan_semantics_core::body_ir::{BodyIrModule, held_rust_items, native_nominal_module};
    let existing = module
        .nominal_declarations
        .iter()
        .map(|declaration| &declaration.canonical)
        .chain(
            module
                .enum_declarations
                .iter()
                .map(|declaration| &declaration.canonical),
        )
        .collect::<std::collections::BTreeSet<_>>();
    let mut owners = std::collections::BTreeMap::<String, BodyIrModule>::new();
    for declaration in held_rust_items(std::slice::from_ref(module)) {
        if existing.contains(&declaration.canonical) {
            continue;
        }
        let Some(owner) = native_nominal_module(&declaration.canonical) else {
            continue;
        };
        owners
            .entry(owner.clone())
            .or_insert_with(|| BodyIrModule::declarations_only(owner))
            .nominal_declarations
            .push(declaration);
    }
    owners.into_values().collect()
}
