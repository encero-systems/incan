//! Native syntax projections into the shared discovery models.

use super::{module_crate_requests, surface_digest};
use incan_driver::modules::SourceFileSurface;
use incan_frontend::parsed_module::ParsedModule;
use std::path::Path;

/// A program's written model has the name its checked declaration has, package included, as a library's does. Only a
/// library publishes it.
#[test]
fn a_written_model_keeps_its_package_in_a_program_and_a_library() -> Result<(), Box<dyn std::error::Error>> {
    let modules = [parsed(
        "pub model Score:\n    pub value: int\n\n\npub def whole() -> int:\n    return 1\n",
    )?];
    let loaves = std::sync::Arc::default();
    let written = |package, publishes| {
        super::mixed_declarations(
            &modules,
            &modules[0].file_path,
            &loaves,
            "pair_native",
            package,
            publishes,
        )
    };
    let library = written(Some("pair"), true)?.plan;
    let program = written(Some("pair"), false)?.plan;
    let script = written(None, false)?.plan;
    assert_eq!(program.models[0].name, library.models[0].name);
    assert_ne!(program.models[0].name, script.models[0].name);
    assert!(library.models[0].public && !library.exports.is_empty());
    assert!(program.exports.is_empty());

    // ---- A function of a second module: its native name, and the source name Rust calls ----
    let mut helper = parsed("pub def other(n: int) -> int:\n    return n\n")?;
    helper.path_segments = vec!["helper".into()];
    helper.file_path = "/project/src/helper.incn".into();
    let [entry] = modules;
    let path = entry.file_path.clone();
    let written = super::mixed_declarations(&[helper, entry], &path, &loaves, "pair_native", Some("pair"), false)?;
    let names: Vec<_> = written
        .plan
        .functions
        .iter()
        .map(|function| function.name.as_str())
        .collect();
    assert_eq!(names[1], "whole");
    assert!(names[0].starts_with("__incan_module"), "{names:?}");
    assert_eq!(written.source_names, [("other".to_owned(), names[0].to_owned())]);
    Ok(())
}

/// Written request facts and collection digests survive body edits but change with dependency syntax.
#[test]
fn typed_imports_and_surfaces_preserve_collection_identity() -> Result<(), Box<dyn std::error::Error>> {
    let source =
        "from rust::time @ \"0.3\" with [\"formatting\"] import Instant\n\ndef value() -> int:\n    return 1\n";
    let module = parsed(source)?;
    let requests = module_crate_requests(&module, "src/main.incn");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].crate_name, "time");
    assert_eq!(requests[0].version.as_deref(), Some("0.3"));
    assert_eq!(requests[0].features, ["formatting"]);
    assert_eq!(requests[0].source, "src/main.incn");

    // ---- Collection contribution identity ----
    let surface = SourceFileSurface {
        path: module.file_path.clone(),
        modules: vec!["/project/src/helper.incn".into()],
        absent: vec!["/project/src/missing.incn".into()],
    };
    let project = Path::new("/project");
    let digest = surface_digest(&surface, &module, project)?;
    assert_eq!(
        surface_digest(&surface, &parsed(&source.replace("return 1", "return 2"))?, project)?,
        digest
    );
    assert_ne!(
        surface_digest(&surface, &parsed(&source.replace("0.3", "0.4"))?, project)?,
        digest
    );
    assert_ne!(
        surface_digest(&surface, &parsed(&source.replace("formatting", "parsing"))?, project)?,
        digest
    );
    let plain = parsed("import rust::std\n")?;
    assert!(module_crate_requests(&plain, "src/main.incn")[0].version.is_none());
    assert_eq!(
        super::source_path(Path::new("with spaces/main.incn"))?,
        "with spaces/main.incn"
    );

    // ---- Native writer entry points ----
    let output = std::process::Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "rust_imports::tests::writer_entries",
            "--ignored",
            "--nocapture",
        ])
        .output()?;
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("source discovery writers verified"));
    Ok(())
}

/// Isolate process-wide console redirection while exercising both native writer entry paths for every reply kind.
#[test]
#[ignore = "isolated source discovery console fixture"]
fn writer_entries() -> Result<(), Box<dyn std::error::Error>> {
    // ---- Source unit without native dependency selection ----
    let root = tempfile::tempdir()?;
    let entry = root.path().join("main.incn");
    std::fs::write(&entry, "import rust::std\n\ndef value() -> int:\n    return 1\n")?;
    let document = internal_models_native::UnitRecord {
        kind: "program".into(),
        source: super::source_path(&entry)?,
        project_root: super::source_path(root.path())?,
        source_root: super::source_path(root.path())?,
        package: "source_discovery".into(),
        version: "0.1.0".into(),
        profile: "debug".into(),
        ..Default::default()
    };
    let path = root.path().join("main.unit");
    std::fs::write(
        &path,
        internal_models_native::encode_unit_document(&document).map_err(|why| format!("{why:?}"))?,
    )?;
    let descriptor = super::source_path(&path)?;
    let source = super::source_path(&entry)?;

    // ---- Resident and cold source collection replies ----
    for (ordinal, flags) in [
        vec![],
        vec!["--source-graph".to_owned()],
        vec!["--source-surfaces".to_owned(), source.clone()],
    ]
    .into_iter()
    .enumerate()
    {
        let mut arguments = vec![descriptor.clone()];
        arguments.extend(flags);
        let cold = captured(root.path(), &format!("cold-{ordinal}"), || {
            super::export(&arguments, false)
        })?;
        let resident = captured(root.path(), &format!("resident-{ordinal}"), || {
            super::export(&arguments, true)
        })?;
        assert!(cold.starts_with(b"CRMB"));
        assert_eq!(
            cold, resident,
            "discovery entry mode {ordinal} changed its reply between activations"
        );
    }

    // ---- Formatter discovery reply ----
    let files = captured(root.path(), "files", || {
        crate::source_files(&[source.clone()]).map(|_| ())
    })?;
    let expected = internal_models::encode_source_files(&internal_models::SourceFiles { paths: vec![source] })?;
    assert_eq!(files, expected);
    println!("source discovery writers verified");
    Ok(())
}

/// Flush and restore the same console capture a resident activation uses before reading the exact reply bytes.
fn captured(
    root: &Path,
    name: &str,
    run: impl FnOnce() -> Result<(), Box<dyn std::error::Error>>,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let output = root.join(format!("{name}.out"));
    let error = root.join(format!("{name}.err"));
    let capture = crate::console::Capture::open_current(&output, &error)?;
    let outcome = run();
    capture.restore()?;
    outcome?;
    assert!(std::fs::read(error)?.is_empty());
    Ok(std::fs::read(output)?)
}

/// Parse only written syntax, matching discovery before any native dependency has been selected.
fn parsed(source: &str) -> Result<ParsedModule, Box<dyn std::error::Error>> {
    let tokens = incan_frontend::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    Ok(ParsedModule {
        name: "main".into(),
        path_segments: vec!["main".into()],
        file_path: "/project/src/main.incn".into(),
        physical_import_path: None,
        native_trivia: Vec::new(),
        document_tokens: None,
        source_positions: incan_frontend::diagnostics::SourcePositionIndex::new(source),
        source: source.to_owned(),
        ast: incan_frontend::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?,
        gated_exports: Vec::new(),
    })
}
