//! Prepare the bounded native declaration set for a compiler graph activation.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use incan_driver::diagnostics::CliDiagnosticFailure;
use incan_driver::modules::{
    collect_library_modules_detailed_with_vocabulary_source, collect_modules_detailed_with_session,
};
use incan_driver::session::{CompilationSession, RustFactsSetup};
use incan_driver::sources::captured_source_options;
use incan_driver::unit::{UnitDescription, UnitKind};
use incan_frontend::loaf_index::LoafIndex;
use incan_frontend::parsed_module::ParsedModule;
use incan_frontend::rust_abi_cache::{NativeFacts, encode_native_facts};
use internal_models_native::library_declaration_rows::{LibraryDeclarationRow, encode_library_declaration};
use serde::Serialize;

use crate::rust_facts::RustcFacts;

/// One selected slot and its signature-side record, with the provenance of the winning lookup.
#[derive(Serialize)]
struct SelectedSlot<'a> {
    path: &'a str,
    item: Option<&'a incan_lang::interop::RustItemMetadata>,
    kind: Option<&'a str>,
    identity: Option<&'a str>,
    alias: Option<&'a str>,
    defining_library: Option<&'a str>,
    exporting_library: Option<&'a str>,
    declaration_record: Option<String>,
    alias_record: Option<String>,
}

/// Extract uncovered Rust imports once, then export projection slots through the same winning resolver as checking.
pub(crate) fn prepare(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let [path, sysroot, output, options @ ..] = arguments else {
        return Err("usage: incan-rustc-driver --prepare-rust-records UNIT SYSROOT DIRECTORY [OPTIONS]".into());
    };
    let (captured, native) = captured_source_options(options)?;
    let mut unit = UnitDescription::read(Path::new(path)).map_err(|error| error.message)?;
    unit.captured_sources = captured.map(Path::to_path_buf);
    let dependencies = crate::frontend::dependencies(&unit, native)?;
    let session = CompilationSession::for_native_program(&unit)
        .and_then(|session| {
            session.with_rust_facts(&RustFactsSetup {
                caches: dependencies.rust_abi.clone(),
            })
        })
        .map_err(|error| error.message)?;
    let modules = collect_source_modules(&unit, &session).map_err(|error| error.render_human())?;
    let paths = rust_paths(&unit, &session, &modules)?;
    let uncovered = session.uncovered_rust_paths(&paths).map_err(|error| error.message)?;
    let mut inventory = paths;
    inventory.extend(uncovered.iter().cloned());
    inventory.extend(session.loaves().published_rust_record_paths()?);
    let native = if uncovered.is_empty() {
        NativeFacts::new()
    } else {
        let reader = RustcFacts {
            sysroot: PathBuf::from(sysroot),
            target: dependencies.compilation_target(),
            externs: dependencies.externs,
            search: dependencies.directories,
        };
        reader.extract_paths(&uncovered)?
    };
    inventory.extend(native.items.keys().filter(|path| !path.starts_with('\0')).cloned());
    let directory = Path::new(output);
    let payload = directory.join("facts.rustabi");
    std::fs::write(&payload, encode_native_facts(&native)?)?;
    let mut index = Arc::clone(session.loaves());
    Arc::make_mut(&mut index).add_rust_fact_cache(&uncovered, LoafIndex::read_rust_abi_cache(&payload)?);
    write_slots(&index, &inventory, directory)?;
    Ok(())
}

/// Collect the same authored source modules as checking, preserving source diagnostics for the demand caller.
fn collect_source_modules(
    unit: &UnitDescription,
    session: &CompilationSession,
) -> Result<Vec<ParsedModule>, CliDiagnosticFailure> {
    if unit.kind == UnitKind::Library {
        collect_library_modules_detailed_with_vocabulary_source(unit.source.clone(), session, None)
    } else {
        collect_modules_detailed_with_session(unit.source.clone(), session)
    }
}

/// Read the import demand of the checker's source collection, including generated test overlays.
fn rust_paths(
    unit: &UnitDescription,
    session: &CompilationSession,
    modules: &[ParsedModule],
) -> Result<BTreeSet<String>, String> {
    let mut paths = incan_driver::session::imported_rust_paths(modules);
    if unit.kind == UnitKind::Test {
        let entry = unit.source.canonicalize().map_err(|error| error.to_string())?;
        let collected = crate::test_unit::collect(unit, session)?;
        if collected.sources.iter().any(|(path, _)| path == &entry) {
            let generated = crate::frontend::checked_program::collect_test_entries(
                &entry,
                collected.sources,
                collected.frame.as_deref(),
                session,
            )
            .map_err(|error| error.render_human())?;
            paths.extend(incan_driver::session::imported_rust_paths(&generated));
        }
    }
    Ok(paths)
}

/// Print exact import demand, or JSON null for a source diagnostic owned by the subsequent checker or graph export.
/// Failures to read the descriptor, initialize the session or collect sources for non-diagnostic reasons still fail.
pub(crate) fn demand(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let [path] = arguments else {
        return Err("usage: incan-rustc-driver --rust-record-demand UNIT".into());
    };
    let unit = UnitDescription::read(Path::new(path)).map_err(|error| error.message)?;
    let session = CompilationSession::for_formatting(&unit).map_err(|error| error.message)?;
    let paths = match collect_source_modules(&unit, &session) {
        Ok(modules) => Some(rust_paths(&unit, &session, &modules)?),
        Err(failure) if failure.reproducible() => None,
        Err(failure) => return Err(failure.render_human().into()),
    };
    println!("{}", serde_json::to_string(&paths)?);
    Ok(())
}

/// Keep native body digests out of the selected checking slots, including generic items and visible aliases.
fn write_slots(
    index: &LoafIndex,
    paths: &BTreeSet<String>,
    directory: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut file = std::io::BufWriter::new(std::fs::File::create(directory.join("slots.jsonl"))?);
    use std::io::Write;
    for path in paths {
        // The installed compiler binds these frozen namespaces through the same ABI reader.
        if matches!(path.split("::").next(), Some("std" | "core" | "alloc")) {
            continue;
        }
        let item = index.rust_abi_item(path);
        let declaration = index.rust_abi_origin(path);
        let selected = declaration.as_deref();
        let slot = SelectedSlot {
            path,
            item: item.as_deref(),
            kind: selected.map(|record| record.definition.kind.name()),
            identity: selected.map(|record| record.definition.identity.as_str()),
            alias: selected
                .and_then(|record| record.alias.as_ref())
                .map(|key| key.identity.as_str()),
            defining_library: selected.map(|record| record.defining_library.as_str()),
            exporting_library: selected.and_then(|record| record.exporting_library.as_deref()),
            declaration_record: match (item.as_deref(), selected) {
                (Some(item), Some(record))
                    if incan_lang::interop::metadata::rust_thread_safety_owner(path).is_none() =>
                {
                    Some(hex::encode(encode_library_declaration(
                        &record.definition,
                        LibraryDeclarationRow {
                            language: "rust".into(),
                            library: record.defining_library.clone(),
                            exported: item.visibility == incan_lang::interop::RustVisibility::Public,
                            signature: serde_json::to_vec(&item.kind)?,
                            references: Vec::new(),
                            storage: None,
                            body_digest: None,
                        },
                    )?))
                }
                _ => None,
            },
            alias_record: selected.map(alias_record).transpose()?.flatten(),
        };
        serde_json::to_writer(&mut file, &slot)?;
        file.write_all(b"\n")?;
    }
    index.validate_demands()?;
    file.flush()?;
    Ok(())
}

/// Publish the alias under its own key, with the definition it selects as its only reference.
fn alias_record(record: &incan_frontend::rust_abi_cache::NativeDeclaration) -> Result<Option<String>, String> {
    let Some(alias) = &record.alias else {
        return Ok(None);
    };
    let library = record
        .exporting_library
        .clone()
        .ok_or("Rust alias lacks its exporting library")?;
    let row = LibraryDeclarationRow {
        language: "rust".into(),
        library,
        exported: true,
        signature: Vec::new(),
        references: vec![record.definition.clone()],
        storage: None,
        body_digest: None,
    };
    encode_library_declaration(alias, row).map(hex::encode).map(Some)
}
