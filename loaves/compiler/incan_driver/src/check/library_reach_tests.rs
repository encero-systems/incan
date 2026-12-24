//! A library's check covers the modules its build compiles, imported by its root or not.

use std::fs;

use incan_frontend::checker_records::GraphBodyRecords;

use super::check_report;
use crate::session::RustFactsSetup;
use crate::unit::UnitDescription;

/// A type error in a library module nothing imports fails the library's check, as it fails its build.
#[test]
fn a_library_check_reports_an_unimported_modules_type_error() -> Result<(), String> {
    let scratch = tempfile::tempdir().map_err(|error| error.to_string())?;
    let dir = scratch.path();
    let source = dir.join("src");
    fs::create_dir_all(&source).map_err(|error| error.to_string())?;
    fs::write(source.join("lib.incn"), "pub def value() -> int:\n    return 1\n").map_err(|error| error.to_string())?;
    fs::write(
        source.join("extra.incn"),
        "pub def shown() -> int:\n    return 2\n\n\ndef broken() -> int:\n    return \"x\"\n",
    )
    .map_err(|error| error.to_string())?;
    let text = |path: &std::path::Path| path.to_string_lossy().into_owned();
    let unit = internal_models_native::UnitRecord {
        kind: "library".into(),
        source: text(&source.join("lib.incn")),
        project_root: text(dir),
        source_root: text(&source),
        package: "unimported_library".into(),
        version: "0.1.0".into(),
        profile: "debug".into(),
        ..Default::default()
    };
    let unit = UnitDescription::from_record(unit, &dir.join("lib.unit")).map_err(|error| error.message)?;
    let report =
        check_report(&unit, &RustFactsSetup::default(), GraphBodyRecords::default()).map_err(|error| error.message)?;
    assert!(!report.ok, "the check passed a library its build refuses");
    assert!(
        report
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.primary_span.file.ends_with("extra.incn")
                && diagnostic.message.contains("Return type mismatch")),
        "{:?}",
        report.diagnostics
    );
    Ok(())
}
