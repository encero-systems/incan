//! Prepare the bounded native declaration set for a compiler graph activation.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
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
use incan_frontend::library_manifest::write_rust_fact_set;
use incan_frontend::loaf_index::{LoafIndex, RustLookupWitness};
use incan_frontend::parsed_module::ParsedModule;
use incan_frontend::rust_abi_cache::{NativeFacts, select_rust_type};
use incan_lang::interop::metadata::rust_lookup_is_frozen;
use incan_lang::interop::{RustFunctionSig, RustItemKind, RustTraitAssoc, RustVisibility, rust_thread_safety_key};

use crate::rust_facts::{RustcFacts, TypeRouteDemand};

/// The marker of an activation's extraction in its directory, beside the set's `.incnfacts` and `.incnrecords`.
const EXTRACTION_MARKER: &str = "facts.incnlib";
/// The library an activation's extraction is published under. It holds the facts of the crates it was asked about.
pub(crate) const EXTRACTION_SET: &str = "rust_facts";

/// The checked activation's compact Rust evidence, separate from its owner rows.
pub(crate) use internal_models::rust_read_witnesses_filename;

/// Prior lookup selectors validated by the preparation, and the caller-owned output for their current proofs.
struct Replay<'a> {
    demand: &'a Path,
    report: &'a Path,
}

/// Options consumed before the ordinary captured-source and native target options.
#[derive(Default)]
struct Selection<'a> {
    replay: Option<Replay<'a>>,
    cached: Option<&'a Path>,
    own: Option<&'a str>,
    exact_demand: Option<&'a Path>,
}

impl<'a> Selection<'a> {
    /// Bind an existing extraction or request a new one, with optional exact replay and own-facet demand.
    fn options(mut rest: &'a [String]) -> (Self, &'a [String]) {
        let mut selected = Self::default();
        loop {
            match rest {
                [flag, demand, report, options @ ..] if flag == "--rust-lookup-replay" => {
                    selected.replay = Some(Replay {
                        demand: Path::new(demand),
                        report: Path::new(report),
                    });
                    rest = options;
                }
                [flag, cache, options @ ..] if flag == "--reuse-rust-extraction" => {
                    selected.cached = Some(Path::new(cache));
                    rest = options;
                }
                [flag, demand, options @ ..] if flag == "--rust-exact-test-demand" => {
                    selected.exact_demand = Some(Path::new(demand));
                    rest = options;
                }
                [flag, native, options @ ..] if flag == "--own-rust-facet" => {
                    selected.own = Some(native);
                    rest = options;
                }
                _ => return (selected, rest),
            }
        }
    }
}

/// Make the native candidates available to checking and validate only the saved graph's actual selectors.
pub(crate) fn prepare(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let [path, sysroot, output, options @ ..] = arguments else {
        return Err("usage: incan-rustc-driver --prepare-rust-records UNIT SYSROOT DIRECTORY [OPTIONS]".into());
    };
    let (selection, options) = Selection::options(options);
    let (captured, native) = captured_source_options(options)?;
    let mut unit = UnitDescription::read(Path::new(path)).map_err(|error| error.message)?;
    let _linked_crates = unit.enter_linked_crates();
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
    let directory = Path::new(output);
    let mut index = Arc::clone(session.loaves());
    if let Some(cache) = selection.cached {
        let decoded = LoafIndex::read_rust_abi_cache(cache)?;
        Arc::make_mut(&mut index).add_rust_fact_cache(&BTreeSet::new(), decoded);
        if selection.own.is_some() {
            return Err("a reused extraction already supplies its own-facet proof".into());
        }
    } else {
        let own = extract(
            &unit,
            &session,
            dependencies,
            sysroot,
            directory,
            selection.own,
            selection.exact_demand,
            &mut index,
        )?;
        if let Some(own) = own {
            Arc::make_mut(&mut index).capture_rust_lookup_witnesses(&Default::default());
            validate_slots(
                &index,
                own,
                &directory.join(internal_models::own_rust_witnesses_filename()),
            )?;
        }
    }
    if let Some(replay) = selection.replay {
        Arc::make_mut(&mut index).capture_rust_lookup_witnesses(&Default::default());
        let paths = read_lookup_demand(replay.demand)?;
        validate_slots(&index, paths, replay.report)?;
    }
    Ok(())
}

/// Extract the native support needed for a first check. Only providers ask for a separate own-facet proof.
fn extract(
    unit: &UnitDescription,
    session: &CompilationSession,
    dependencies: crate::frontend::Dependencies,
    sysroot: &str,
    directory: &Path,
    own: Option<&str>,
    exact_demand: Option<&Path>,
    index: &mut Arc<LoafIndex>,
) -> Result<Option<BTreeSet<String>>, Box<dyn std::error::Error>> {
    let paths = if let Some(demand) = exact_demand {
        if unit.kind != UnitKind::Test {
            return Err("exact test demand requires a test unit".into());
        }
        read_lookup_demand(demand)?
    } else {
        let modules = collect_source_modules(unit, session).map_err(|error| error.render_human())?;
        rust_paths(unit, session, &modules, None)?
    };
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
    // Callable-product admission independently needs a facade signature before selecting its producer directory.
    let own = own.map(|root| {
        paths
            .iter()
            .chain(&uncovered)
            .chain(published.iter())
            .chain(native.items.keys())
            .filter(|path| path.split_once("::").is_some_and(|(owner, _)| owner == root))
            .cloned()
            .collect()
    });
    let payload = directory.join(EXTRACTION_MARKER);
    tracing::trace_span!(
        target: "incan::invocation", "rust_record_export::write_facts", items = native.items.len(),
    )
    .in_scope(|| write_rust_fact_set(&payload, EXTRACTION_SET, &native))?;
    let decoded = LoafIndex::read_rust_abi_cache(&payload)?;
    Arc::make_mut(index).add_rust_fact_cache(&uncovered, decoded);
    Ok(own)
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
    staged: Option<&crate::test_unit::TestLayout>,
) -> Result<BTreeSet<String>, String> {
    let mut paths = incan_driver::session::imported_rust_paths(modules);
    if unit.kind == UnitKind::Test {
        let entry = crate::test_conftest::resolved_source(&unit.source)?;
        let local;
        let layout = match staged {
            Some(layout) => layout,
            None => {
                local = crate::test_unit::TestLayout::from(crate::test_unit::collect(unit, session)?);
                &local
            }
        };
        if layout.sources.contains_key(&entry) {
            let modules = crate::frontend::checked_program::collect_test_entries(&entry, &layout.sources, session)
                .map_err(|error| error.render_human())?;
            paths.extend(incan_driver::session::imported_rust_paths(&modules));
        }
    }
    Ok(paths)
}

/// Write exact typed import demand, or explicit unavailability for a source diagnostic owned by later checking.
/// Failures to read the descriptor, initialize the session or collect sources for non-diagnostic reasons still fail.
pub(crate) fn demand(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let [path] = arguments else {
        return Err("usage: incan-rustc-driver --rust-record-demand UNIT".into());
    };
    let unit = UnitDescription::read(Path::new(path)).map_err(|error| error.message)?;
    let _linked_crates = unit.enter_linked_crates();
    let session = CompilationSession::for_formatting(&unit).map_err(|error| error.message)?;
    let paths = match collect_source_modules(&unit, &session) {
        Ok(modules) => Some(crate::test_planning::with_demand(&unit, |layout| {
            rust_paths(&unit, &session, &modules, layout)
        })?),
        Err(failure) if failure.reproducible() => None,
        Err(failure) => return Err(failure.render_human().into()),
    };
    let bytes = internal_models::encode_rust_record_demand_reply(&internal_models::RustRecordDemandReply {
        paths: paths.map(|paths| paths.into_iter().collect()),
    })?;
    io::stdout().lock().write_all(&bytes)?;
    Ok(())
}

/// Revalidate reported selectors through the ordinary resolver and publish only their compact witnesses.
fn validate_slots(index: &LoafIndex, paths: BTreeSet<String>, output: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let (frozen, mutable): (Vec<_>, Vec<_>) = paths
        .iter()
        .map(String::as_str)
        .partition(|path| rust_lookup_is_frozen(path));
    let mut witnesses = BTreeMap::new();
    for (path, witness) in index.validate_rust_lookups(mutable) {
        witnesses.insert(path.to_owned(), witness?);
    }
    index.validate_demands()?;
    write_witnesses(output, &witnesses, &frozen)
}

/// Write one bounded typed frame per selector. A frozen selector has the compiler's own generation as its authority.
/// Authenticated native archives retain the large records independently.
pub(crate) fn write_witnesses(
    output: &Path,
    witnesses: &BTreeMap<String, Arc<RustLookupWitness>>,
    frozen: &[&str],
) -> Result<(), Box<dyn std::error::Error>> {
    let mut file = io::BufWriter::new(std::fs::File::create(output)?);
    for (path, witness) in witnesses {
        let selected = internal_models::RustLookupWitness {
            path: path.clone(),
            frozen: false,
            item_digest: witness.item_digest.as_deref().map(hex::decode).transpose()?,
            kind: witness.kind.clone(),
            identity: witness.identity.clone(),
            alias: witness.alias.clone(),
            defining_library: witness.defining_library.clone(),
            definition_digest: witness.definition_digest.as_deref().map(hex::decode).transpose()?,
            alias_digest: witness.alias_digest.as_deref().map(hex::decode).transpose()?,
        };
        file.write_all(&internal_models::encode_rust_lookup_witness(&selected)?)?;
    }
    for path in frozen {
        file.write_all(&internal_models::encode_rust_lookup_witness(
            &internal_models::RustLookupWitness {
                path: (*path).to_owned(),
                frozen: true,
                item_digest: None,
                kind: None,
                identity: None,
                alias: None,
                defining_library: None,
                definition_digest: None,
                alias_digest: None,
            },
        )?)?;
    }
    file.flush()?;
    Ok(())
}

/// Bound the exact selector request before the shared Incan codec admits its current form.
fn read_lookup_demand(path: &Path) -> Result<BTreeSet<String>, Box<dyn std::error::Error>> {
    let file = std::fs::File::open(path)?;
    if file.metadata()?.len() > 16 * 1024 * 1024 {
        return Err("Rust lookup demand exceeds its bound".into());
    }
    let mut bytes = Vec::new();
    io::Read::read_to_end(&mut io::Read::take(file, 16 * 1024 * 1024 + 1), &mut bytes)?;
    if bytes.len() > 16 * 1024 * 1024 {
        return Err("Rust lookup demand exceeds its bound".into());
    }
    Ok(internal_models::decode_rust_lookup_demand(&bytes)?
        .paths
        .into_iter()
        .collect())
}
