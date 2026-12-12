//! Prepare the bounded native declaration set for a compiler graph activation.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::io::{self, Write};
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
use incan_frontend::rust_abi_cache::{NativeFacts, NativeLookup, encode_native_facts, select_rust_type};
use incan_lang::interop::{RustFunctionSig, RustItemKind, RustTraitAssoc, RustVisibility, rust_thread_safety_key};
use serde::Serialize;

use crate::native_plan_report::PlanDigest;
use crate::rust_facts::{RustcFacts, TypeRouteDemand};

/// One selected lookup and its graph witnesses. The native cache or its linked Loaf owns the record bytes.
#[derive(Default, Serialize)]
struct SelectedSlot<'a> {
    path: &'a str,
    item_digest: Option<String>,
    kind: Option<&'a str>,
    identity: Option<&'a str>,
    alias: Option<&'a str>,
    defining_library: Option<&'a str>,
    definition_digest: Option<String>,
    alias_digest: Option<String>,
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
                local_headers: None,
            })
        })
        .map_err(|error| error.message)?;
    let modules = collect_source_modules(&unit, &session).map_err(|error| error.render_human())?;
    let paths = rust_paths(&unit, &session, &modules)?;
    let published = session.loaves().published_rust_record_paths()?;
    let mut uncovered = session.uncovered_rust_paths(&paths).map_err(|error| error.message)?;
    uncovered.extend(uncovered_signature_paths(
        session.loaves(),
        &paths,
        &dependencies.externs,
    ));
    uncovered.extend(uncovered_storage_paths(
        session.loaves(),
        &paths,
        &published,
        &dependencies.externs,
    ));
    let routes = tracing::trace_span!(
        target: "incan::invocation", "rust_record_export::type_route_demand", paths = paths.len(),
    )
    .in_scope(|| {
        type_route_demand(
            session.loaves(),
            &paths,
            &uncovered,
            &unit.rust_crates,
            &dependencies.externs,
        )
    });
    session.loaves().validate_demands()?;
    let native = if uncovered.is_empty() && routes.missing.is_empty() && routes.types.is_empty() {
        NativeFacts::new()
    } else {
        let reader = RustcFacts {
            sysroot: PathBuf::from(sysroot),
            target: dependencies.compilation_target(),
            externs: dependencies.externs,
            search: dependencies.directories,
        };
        reader.extract_paths(&uncovered, &paths, routes)?
    };
    let mut inventory = paths;
    inventory.extend(uncovered.iter().cloned());
    inventory.extend(published);
    inventory.extend(native.items.keys().filter(|path| !path.starts_with('\0')).cloned());
    let directory = Path::new(output);
    let payload = directory.join("facts.rustabi");
    let bytes = tracing::trace_span!(
        target: "incan::invocation", "rust_record_export::encode_abi", items = native.items.len(),
    )
    .in_scope(|| encode_native_facts(&native))?;
    std::fs::write(&payload, bytes)?;
    let mut index = Arc::clone(session.loaves());
    Arc::make_mut(&mut index).add_rust_fact_cache(&uncovered, LoafIndex::read_rust_abi_cache(&payload)?);
    write_slots(&index, &inventory, directory)?;
    Ok(())
}

/// Collect selector demand without changing the source-visible import scope. Only an unbound nominal or
/// the first facts of a declared crate can require public names from another bound crate.
fn type_route_demand<'a>(
    index: &'a LoafIndex,
    paths: &BTreeSet<String>,
    uncovered: &BTreeSet<String>,
    declared: &BTreeSet<String>,
    externs: &[(String, PathBuf)],
) -> TypeRouteDemand<'a> {
    let types = RefCell::new(BTreeSet::new());
    for path in paths {
        index.observe_rust_type_names(path, |definition, id| {
            types.borrow_mut().insert((definition.to_owned(), id));
        });
    }
    let mut types = types.into_inner();
    let native_roots = uncovered.iter().filter_map(|path| {
        let (root, _) = path.split_once("::")?;
        (!matches!(root, "std" | "core" | "alloc")).then_some(root)
    });
    let mut native_roots = native_roots.peekable();
    if types.is_empty() && native_roots.peek().is_none() {
        return TypeRouteDemand {
            index,
            types,
            missing: BTreeSet::new(),
        };
    }

    let roots = index.rust_public_roots().collect::<Vec<_>>();
    let known = roots.iter().copied().collect::<std::collections::BTreeMap<_, _>>();
    types.retain(|(definition, id)| {
        !definition.split_once("::").is_some_and(|(root, _)| {
            known
                .get(root)
                .is_some_and(|known| known.crate_id == id.crate_id && known.paths.contains_key(id))
        })
    });
    let lacks_names = native_roots.any(|root| !known.contains_key(root));
    let missing = if types.is_empty() && !lacks_names {
        BTreeSet::new()
    } else {
        externs
            .iter()
            .map(|(root, _)| root)
            .filter(|root| declared.contains(root.as_str()) && !known.contains_key(root.as_str()))
            .cloned()
            .collect()
    };
    types.retain(|(path, id)| {
        !missing.is_empty()
            || matches!(
                select_rust_type(path, *id, roots.iter().copied()),
                Some(Cow::Owned(selected)) if index.rust_abi_item(&selected).is_none()
            )
    });
    TypeRouteDemand { index, types, missing }
}

/// Follow callable surfaces already admitted from a linked library. The checker may need a foreign receiver's
/// methods without any authored import of its type. Only those missing paths enter the bounded rustc session.
fn uncovered_signature_paths(
    index: &LoafIndex,
    authored: &BTreeSet<String>,
    externs: &[(String, PathBuf)],
) -> BTreeSet<String> {
    let roots = externs.iter().map(|(name, _)| name.as_str()).collect::<BTreeSet<_>>();
    let mut paths = BTreeSet::new();
    for path in authored {
        let Some((root, _)) = path.split_once("::") else {
            continue;
        };
        if !index.has_linked_rust_abi(root) {
            continue;
        }
        let Some(metadata) = index.rust_abi_item(path) else {
            continue;
        };
        item_signature_paths(&metadata.kind, &roots, &mut paths);
    }
    paths.retain(|path| index.rust_abi_item(path).is_none());
    paths
}

/// Demand missing storage independently of an admitted item signature. Use linked public spellings so a type
/// behind a re-export remains reachable without granting access to its defining module.
pub(crate) fn uncovered_storage_paths(
    index: &LoafIndex,
    authored: &BTreeSet<String>,
    published: &BTreeSet<String>,
    externs: &[(String, PathBuf)],
) -> BTreeSet<String> {
    let roots = externs.iter().map(|(name, _)| name.as_str()).collect::<BTreeSet<_>>();
    if roots.is_empty() {
        return BTreeSet::new();
    }
    let mut surface = authored
        .union(published)
        .filter(|path| path.split_once("::").is_some_and(|(root, _)| roots.contains(root)))
        .cloned()
        .collect::<BTreeSet<_>>();
    let mut visited = BTreeSet::new();
    let mut storage = BTreeSet::new();
    while let Some(path) = surface.pop_first() {
        if !visited.insert(path.clone()) {
            continue;
        }
        let Some(item) = index
            .rust_abi_item(&path)
            .filter(|item| item.visibility == RustVisibility::Public)
        else {
            continue;
        };
        if let RustItemKind::Type(info) = &item.kind {
            if let Some(alias) = &info.alias_target {
                type_paths(alias, &roots, &mut surface);
            } else {
                let owner = item.definition_path.as_deref().unwrap_or(&path);
                if !index.has_rust_thread_safety(owner) {
                    storage.insert(rust_thread_safety_key(&path));
                }
            }
        }
        if authored.contains(&path) || published.contains(&path) {
            item_signature_paths(&item.kind, &roots, &mut surface);
        }
    }
    storage
}

/// Follow public signature edges already admitted by the same reader that selects the storage owner.
fn item_signature_paths(kind: &RustItemKind, roots: &BTreeSet<&str>, paths: &mut BTreeSet<String>) {
    match kind {
        RustItemKind::Function(function) => signature_paths(function, roots, paths),
        RustItemKind::Type(info) => {
            for method in &info.methods {
                signature_paths(&method.signature, roots, paths);
            }
            if let Some(target) = &info.alias_target {
                type_paths(target, roots, paths);
            }
        }
        RustItemKind::Trait(info) => {
            for item in &info.items {
                if let RustTraitAssoc::Function { signature, .. } = item {
                    signature_paths(signature, roots, paths);
                }
            }
        }
        RustItemKind::Constant { type_display } => type_paths(type_display, roots, paths),
        _ => {}
    }
}

/// Name the linked native types in a callable's checked argument and result displays.
fn signature_paths(signature: &RustFunctionSig, roots: &BTreeSet<&str>, paths: &mut BTreeSet<String>) {
    for parameter in &signature.params {
        type_paths(&parameter.type_display, roots, paths);
    }
    type_paths(&signature.return_type, roots, paths);
}

/// Collect crate-qualified names from a checked display. Rustc resolves these candidates against the exact
/// native bindings, including rejecting paths that do not name a source-visible item.
fn type_paths(display: &str, roots: &BTreeSet<&str>, paths: &mut BTreeSet<String>) {
    for token in display.split(|ch: char| !(ch == ':' || ch == '_' || ch.is_alphanumeric())) {
        let path = token.trim_matches(':');
        if let Some((root, _)) = path.split_once("::")
            && roots.contains(root)
        {
            paths.insert(path.to_owned());
        }
    }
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
            let generated = crate::frontend::checked_program::collect_test_entries(&entry, collected.sources, session)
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

/// Publish freshness witnesses for the selected lookups without persisting their declaration bytes again.
fn write_slots(
    index: &LoafIndex,
    paths: &BTreeSet<String>,
    directory: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let _writing = tracing::trace_span!(
        target: "incan::invocation", "rust_record_export::write_slots", inventory = paths.len(),
    )
    .entered();
    let mut file = io::BufWriter::new(std::fs::File::create(directory.join("selectors.jsonl"))?);
    // The installed compiler binds these frozen namespaces through the same ABI reader.
    let paths = paths
        .iter()
        .map(String::as_str)
        .filter(|path| !matches!(path.split("::").next(), Some("std" | "core" | "alloc")));
    for (path, lookup) in index.rust_abi_records(paths) {
        let slot = match lookup.as_ref() {
            Some(lookup) => selected_slot(path, lookup)?,
            None => SelectedSlot {
                path,
                ..SelectedSlot::default()
            },
        };
        serde_json::to_writer(&mut file, &slot)?;
        file.write_all(b"\n")?;
    }
    index.validate_demands()?;
    file.flush()?;
    Ok(())
}

/// Bind the projected item and original signature independently so public name selection and interface edits remain
/// observable to the checker. Body changes do not affect either witness.
fn selected_slot<'a>(path: &'a str, lookup: &'a NativeLookup) -> Result<SelectedSlot<'a>, serde_json::Error> {
    let selected = lookup.declaration.as_ref();
    let definition_digest = selected
        .filter(|_| incan_lang::interop::metadata::rust_thread_safety_owner(path).is_none())
        .map(|record| {
            signature_digest(&(
                &record.definition,
                &record.defining_library,
                lookup.item.visibility,
                lookup.defining_signature(),
            ))
        })
        .transpose()?;
    let alias = selected.and_then(|record| record.alias.as_ref());
    let alias_digest = selected
        .zip(alias)
        .map(|(record, alias)| signature_digest(&(alias, &record.exporting_library, &record.definition)))
        .transpose()?;
    Ok(SelectedSlot {
        path,
        item_digest: Some(signature_digest(&lookup.item)?),
        kind: selected.map(|record| record.definition.kind.name()),
        identity: selected.map(|record| record.definition.identity.as_str()),
        alias: alias.map(|key| key.identity.as_str()),
        defining_library: selected.map(|record| record.defining_library.as_str()),
        definition_digest,
        alias_digest,
    })
}

/// Fingerprint the complete projected value without materializing another serialization of the Rust item.
fn signature_digest(value: &impl Serialize) -> Result<String, serde_json::Error> {
    let mut writer = PlanDigest::new(io::sink());
    serde_json::to_writer(&mut writer, value)?;
    Ok(hex::encode(writer.finish().1))
}
