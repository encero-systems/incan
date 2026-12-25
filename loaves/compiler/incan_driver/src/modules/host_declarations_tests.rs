//! An executable of the host-authority package compiled from its own sources checks the host declarations of those
//! sources.

use std::fs;
use std::path::Path;

use incan_lang::lang::stdlib::HOST_AUTHORITY_PACKAGE;

use super::collect_source_graph_reads;
use crate::session::CompilationSession;
use crate::unit::UnitDescription;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A test unit of `package` whose entry is `src/main.incn` under `project`.
fn test_unit(project: &Path, package: &str) -> Result<UnitDescription, Box<dyn std::error::Error>> {
    let text = |path: &Path| path.to_string_lossy().into_owned();
    let record = internal_models_native::UnitRecord {
        kind: "test".into(),
        source: text(&project.join("src/main.incn")),
        project_root: text(project),
        source_root: text(&project.join("src")),
        package: package.into(),
        version: "0.1.0".into(),
        profile: "debug".into(),
        ..Default::default()
    };
    Ok(UnitDescription::from_record(record, &project.join("main.unit"))?)
}

/// The host declaration module the collection of `package`'s entry admitted, as module segments, if any.
fn collected_host_module(project: &Path, package: &str) -> Result<Option<Vec<String>>, Box<dyn std::error::Error>> {
    let unit = test_unit(project, package)?;
    let session = CompilationSession::for_formatting(&unit).map_err(|error| error.message)?;
    let (reads, collected) = collect_source_graph_reads(unit.source.clone(), &session);
    let modules = collected.map_err(|failure| failure.render_human())?;
    let host = project.join("src/runtime/host/fs.incn");
    let found = modules.iter().find(|module| module.file_path == host);
    if let Some(module) = found {
        assert!(
            module.source.contains("checkout_only"),
            "the collected module is not the checkout's source"
        );
        assert!(
            reads.read.contains(&host),
            "the host module's read is not part of the graph's identity"
        );
    }
    Ok(found.map(|module| module.path_segments.clone()))
}

/// The entry imports no host module, and the checkout's `host.fs` declares a capability no installed package has: the
/// test unit of the host-authority package checks that module from these sources, a unit of any other package does
/// not reach it.
#[test]
fn a_host_package_test_checks_the_host_declarations_of_its_own_sources() -> TestResult {
    let root = tempfile::tempdir()?;
    let sources = root.path().join("src");
    fs::create_dir_all(sources.join("runtime/host"))?;
    fs::write(sources.join("main.incn"), "def main() -> None:\n    println(\"one\")\n")?;
    fs::write(
        sources.join("runtime/host/fs.incn"),
        "pub capability checkout_only:\n    description = \"Only in this checkout\"\n",
    )?;
    let segments = collected_host_module(root.path(), HOST_AUTHORITY_PACKAGE)?;
    assert_eq!(
        segments,
        Some(vec!["runtime".to_owned(), "host".to_owned(), "fs".to_owned()])
    );
    assert_eq!(collected_host_module(root.path(), "app")?, None);
    Ok(())
}
