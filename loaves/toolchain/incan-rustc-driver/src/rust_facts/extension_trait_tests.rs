//! A library's own trait implemented for a standard-library type is listed on that trait, not on the type the
//! toolchain's facts describe. Every reader that asks whether the type implements the trait must find it there.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use incan_driver::check::{CheckOutput, check_unit};
use incan_driver::session::RustFactsSetup;
use incan_driver::unit::UnitDescription;
use incan_frontend::checker_records::GraphBodyRecords;
use incan_frontend::loaf_index::LoafIndex;

use super::declaration_tests::{TestResult, compile};

/// Two extension traits with one method name: one implemented for `Duration`, the other for another type.
const EXTENSIONS: &str = "pub trait Seconds { fn whole_seconds(&self) -> u64; }\nimpl Seconds for core::time::Duration { fn whole_seconds(&self) -> u64 { self.as_secs() } }\npub trait Ticks { fn whole_seconds(&self) -> u64; }\nimpl Ticks for u8 { fn whole_seconds(&self) -> u64 { u64::from(*self) } }\n";

/// The library's graph and fact set as Oven writes them.
fn extension_set(sysroot: &Path, directory: &Path) -> TestResult<(PathBuf, PathBuf)> {
    let rlib = compile(sysroot, &directory.join("rlib"), "time_extensions", EXTENSIONS, &[])?;
    let input = directory.join("time_extensions.rs");
    fs::write(&input, EXTENSIONS)?;
    let graph = directory.join("time_extensions.incngraph");
    crate::rust_codegraph::export(&[
        graph.display().to_string(),
        directory.display().to_string(),
        "--sysroot".into(),
        sysroot.display().to_string(),
        "--crate-name=time_extensions".into(),
        "--crate-type=rlib".into(),
        "--edition=2024".into(),
        input.display().to_string(),
    ])?;
    Ok((
        rlib,
        incan_frontend::rust_abi_cache::graph_fact_set(&graph.with_extension("incngraph")),
    ))
}

/// The facts of `Duration` as the toolchain describes them: read without the extension library, so they list no
/// implementation of its traits.
fn standard_time_facts(sysroot: &Path, root: &Path) -> TestResult<PathBuf> {
    let reader = super::RustcFacts {
        sysroot: sysroot.to_owned(),
        target: None,
        externs: Vec::new(),
        search: Vec::new(),
    };
    let index = LoafIndex::new([])?;
    let paths = BTreeSet::from(["std::time::Duration".to_owned()]);
    let facts = reader.extract_paths(
        &paths,
        &paths,
        super::TypeRouteDemand {
            index: &index,
            types: BTreeSet::new(),
            missing: BTreeSet::new(),
        },
    )?;
    let standard = root.join("std_time.incnlib");
    incan_frontend::library_manifest::write_rust_fact_set(&standard, "rust_facts", &facts)?;
    Ok(standard)
}

/// Check a program that links the extension library and reads its fact set.
fn check(root: &Path, program: &str) -> TestResult<CheckOutput> {
    let sysroot = crate::identity::loaded_test_sysroot()?;
    let (rlib, facts) = extension_set(&sysroot, &root.join("extensions"))?;
    let standard = standard_time_facts(&sysroot, root)?;
    let source = root.join("main.incn");
    fs::write(&source, program)?;
    let text = |path: &Path| path.to_string_lossy().into_owned();
    let described = internal_models_native::UnitRecord {
        kind: "program".into(),
        source: text(&source),
        project_root: text(root),
        source_root: text(root),
        package: "time_consumer".into(),
        version: "0.1.0".into(),
        profile: "release".into(),
        rust_crates: vec!["time_extensions".into()],
        externs: vec![internal_models_native::UnitNativeCrateRecord {
            name: "time_extensions".into(),
            path: text(&rlib),
        }],
        rust_abi: vec![text(&facts), text(&standard)],
        ..Default::default()
    };
    let unit = UnitDescription::from_record(described, &root.join("main.unit")).map_err(|error| error.message)?;
    let rust = RustFactsSetup {
        caches: vec![facts, standard],
        local_headers: None,
    };
    let (report, _) = check_unit(&unit, &rust, GraphBodyRecords::default()).map_err(|error| error.message)?;
    Ok(report)
}

/// The consumer's diagnostic text, for a failed assertion.
fn diagnostics(report: &CheckOutput) -> String {
    format!("{:?} {:?}", report.human_message, report.json)
}

#[test]
fn an_extension_method_of_a_library_trait_is_selected_on_a_standard_type() -> TestResult {
    let root = tempfile::tempdir()?;
    let report = check(
        root.path(),
        "from rust::std::time import Duration\nfrom rust::time_extensions import Seconds, Ticks\n\ndef main() -> None:\n    span = Duration.from_secs(3)\n    println(span.whole_seconds())\n",
    )?;
    assert_eq!(report.exit_code, 0, "{}", diagnostics(&report));
    Ok(())
}

#[test]
fn a_rusttype_adopts_a_library_trait_implemented_for_a_standard_type() -> TestResult {
    let root = tempfile::tempdir()?;
    let report = check(
        root.path(),
        "from rust::std::time import Duration\nfrom rust::time_extensions import Seconds\n\ntype Span = rusttype Duration with Seconds\n\ndef main() -> None:\n    println(1)\n",
    )?;
    assert_eq!(report.exit_code, 0, "{}", diagnostics(&report));
    Ok(())
}
