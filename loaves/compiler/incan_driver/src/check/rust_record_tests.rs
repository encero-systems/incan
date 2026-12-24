//! Rust imports in the normal check entry point read only the record sets the unit selects.

use std::fs;
use std::path::Path;

use incan_frontend::checker_records::GraphBodyRecords;
use incan_frontend::library_manifest::write_rust_fact_set;
use incan_frontend::rust_abi_cache::NativeFacts;
use incan_lang::interop::{RustFunctionSig, RustItemKind, RustItemMetadata, RustVisibility};

use super::{DiagnosticReport, check_report};
use crate::session::RustFactsSetup;
use crate::unit::UnitDescription;

/// Issue an ordinary source check without a linked native archive or a toolchain ABI set.
fn report(directory: &Path, records: Option<&Path>) -> Result<DiagnosticReport, String> {
    let source = directory.join("main.incn");
    fs::write(
        &source,
        "from rust::selected_native import value\n\ndef main() -> None:\n    println(value())\n",
    )
    .map_err(|error| error.to_string())?;
    let text = |path: &Path| path.to_string_lossy().into_owned();
    let described = internal_models_native::UnitRecord {
        kind: "program".into(),
        source: text(&source),
        project_root: text(directory),
        source_root: text(directory),
        package: "selected_rust_records".into(),
        version: "0.1.0".into(),
        profile: "debug".into(),
        rust_crates: vec!["selected_native".into()],
        graph_rust_demand: records.map(text),
        ..Default::default()
    };
    let unit = UnitDescription::from_record(described, &directory.join("main.unit")).map_err(|error| error.message)?;
    check_report(&unit, &RustFactsSetup::default(), GraphBodyRecords::default()).map_err(|error| error.message)
}

/// The selected record supplies the exact signature despite there being no archive to inspect.
#[test]
fn a_check_reads_the_supplied_record() -> Result<(), String> {
    let scratch = tempfile::tempdir().map_err(|error| error.to_string())?;
    let record = scratch.path().join("selected.incnlib");
    let path = "selected_native::value";
    let facts = NativeFacts::from([(
        path.to_owned(),
        RustItemMetadata {
            canonical_path: path.into(),
            definition_path: None,
            visibility: RustVisibility::Public,
            kind: RustItemKind::Function(RustFunctionSig {
                receiver_contract: None,
                type_params: Vec::new(),
                bounds: Vec::new(),
                params: Vec::new(),
                return_type: "i64".into(),
                is_async: false,
                is_unsafe: false,
            }),
        },
    )]);
    write_rust_fact_set(&record, "rust_facts", &facts).map_err(|error| error.to_string())?;
    let accepted = report(scratch.path(), Some(&record))?;
    assert!(accepted.ok);
    assert!(!report(scratch.path(), None)?.ok);
    Ok(())
}

/// A selected set that cannot be read is a retryable input failure with its own path.
#[test]
fn a_check_names_an_unreadable_selected_record() -> Result<(), String> {
    let scratch = tempfile::tempdir().map_err(|error| error.to_string())?;
    let record = scratch.path().join("unreadable.incnlib");
    fs::write(&record, b"damaged record").map_err(|error| error.to_string())?;
    let refused = report(scratch.path(), Some(&record))?;
    assert!(!refused.ok);
    assert!(!refused.reproducible);
    assert!(
        refused
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains(&*record.to_string_lossy()))
    );
    Ok(())
}
