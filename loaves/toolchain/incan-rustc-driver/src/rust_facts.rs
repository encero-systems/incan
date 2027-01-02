//! Rust facts from rustc's own crate metadata (H9): the checker's view of the Rust items a unit names.
//!
//! One rustc session over a stub crate that links the unit's externs resolves each requested path through public
//! module children, as [`crate::callees`] resolves a callee, and describes the item in the checker's metadata shape: a
//! type with its generics, public inherent methods, fields and variants; a function's signature; a constant's type; a
//! trait's functions; a module's children. The nominal types a described signature names are described too, to
//! `depth` steps, so the checker can call on a call's result.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use incan_frontend::loaf_index::LoafIndex;
use incan_frontend::rust_abi_cache::{
    NativeFacts, RustCrateIdentity, RustPublicRoot, RustTypeIdentity, select_rust_type,
};
use incan_lang::interop::{
    RustAssociatedTypeBinding, RustFieldInfo, RustFunctionSig, RustImplementedTrait, RustItemKind, RustItemMetadata,
    RustMacroForm, RustMacroInfo, RustMethodSig, RustModuleChild, RustModuleChildKind, RustModuleInfo, RustParam,
    RustPayloadCarrier, RustTraitAssoc, RustTraitBound, RustTraitInfo, RustTypeInfo, RustTypeMetadataCompleteness,
    RustTypeShape, RustVariantInfo, RustVisibility,
};
pub(crate) use public_paths::ObservationPaths;
use rustc_hir::def::{DefKind, MacroKinds};
use rustc_hir::def_id::DefId;
use rustc_interface::interface;

use rustc_middle::ty::{self, Ty, TyCtxt, TypeFoldable, TypeFolder};
use rustc_session::config::Input;
use rustc_span::{FileName, sym};

mod crate_discovery;
#[cfg(test)]
mod declaration_tests;
mod declarations;
mod definition_paths;
#[cfg(test)]
mod extension_trait_tests;
mod headers;
#[cfg(test)]
mod implementation_tests;
mod item_descriptions;
mod public_paths;
#[cfg(test)]
mod reexport_tests;
mod thread_safety;

use crate_discovery::{
    describe_crate_items, describe_crates, describe_paths, display, macro_forms, printed, public_items, visible_path,
};
pub(crate) use crate_discovery::{module_children, native_item_kind, primitive_owner, primitive_types, resolve};
pub(crate) use headers::{
    hir_crate_items, local_headers, require_post_header_query, resolve_mixed_header, typeck_root,
};
use item_descriptions::{describe, inherent_methods, note_named, trait_impls};

/// Extract the crate being built through the same declaration producer as an installed crate.
/// Local source-only declarations get unspellable bindings so they cannot grant Incan import access.
pub(crate) fn checked_local_crate(tcx: TyCtxt<'_>) -> (NativeFacts, HashMap<DefId, String>) {
    rustc_middle::ty::print::with_resolve_crate_name!(describe_local_crate(tcx))
}

/// Keep the producer crate prefix on local types and paths so a dependent observes their external spellings.
fn describe_local_crate(tcx: TyCtxt<'_>) -> (NativeFacts, HashMap<DefId, String>) {
    let local = rustc_hir::def_id::LOCAL_CRATE;
    let _source_crate = crate_discovery::SourceCrate::enter(local.as_def_id());
    let name = tcx.crate_name(local).to_string();
    let mut entries = public_items(tcx, local.as_def_id(), &name);
    entries.retain(|entry| {
        !entry
            .definition
            .as_local()
            .is_some_and(|id| crate::adapter::mixed_incan_definition(tcx, id))
    });
    let paths = public_paths::LocalExportPaths::enter_public(tcx, &entries);
    let _templates = item_descriptions::ImplTemplateScope::enter();
    let mut definitions = BTreeMap::new();
    let mut layouts = HashMap::new();
    // A public item another crate defines is that crate's fact set's to describe; this set forwards its path there.
    let mut forwards = BTreeMap::new();
    let items = describe_crate_items(tcx, entries, false, Some(&mut forwards), &mut definitions, &mut layouts);
    // A member of a re-exported type is read through the type's own set; one pointer, for the type, is enough.
    let owners = forwards.keys().cloned().collect::<BTreeSet<_>>();
    forwards.retain(|path, _| path.rsplit_once("::").is_none_or(|(owner, _)| !owners.contains(owner)));
    let mut facts = NativeFacts {
        items,
        forwards,
        producer: Some(RustCrateIdentity {
            library: name.clone(),
            crate_id: format!("{:016x}", tcx.stable_crate_id(local).as_u64()),
        }),
        ..NativeFacts::new()
    };
    let mut graph_bindings = HashMap::new();
    for (path, &def) in &definitions {
        if incan_lang::interop::metadata::rust_thread_safety_owner(path).is_none()
            && def.is_local()
            && !def
                .as_local()
                .is_some_and(|id| crate::adapter::mixed_incan_definition(tcx, id))
            && crate::rust_graph_records::represented_declaration(tcx.def_kind(def))
            && declarations::definition_kind(tcx, def).is_some()
        {
            // Reuse complete API descriptions for the graph, including compiler-only bindings. Prefer a public route
            // when one exists; the graph never grants source access through an unspellable selector.
            graph_bindings
                .entry(def)
                .and_modify(|binding: &mut String| {
                    if binding.starts_with('\0') && !path.starts_with('\0') {
                        binding.clone_from(path);
                    }
                })
                .or_insert_with(|| path.clone());
        }
    }

    // ---- Source declarations absent from the source-visible lookup table ----
    for local in tcx.iter_local_def_id() {
        if crate::adapter::mixed_incan_definition(tcx, local) {
            continue;
        }
        let def = local.to_def_id();
        if !crate::rust_graph_records::represented_declaration(tcx.def_kind(def)) || graph_bindings.contains_key(&def) {
            continue;
        }
        if declarations::definition_kind(tcx, def).is_none() {
            continue;
        }
        let path = definition_paths::private_binding(tcx, def);
        let mut item = describe(tcx, def, &path, &mut HashSet::new());
        item.visibility = RustVisibility::Restricted;
        facts.items.insert(path.clone(), item);
        definitions.insert(path.clone(), def);
        graph_bindings.insert(def, path);
    }
    declarations::project(tcx, &mut facts, definitions, layouts, false);
    facts.type_names = paths.type_names(BTreeMap::from([(name, public_paths::crate_public_root(tcx, local))]));
    (facts, graph_bindings)
}

/// What one extraction reads: what to describe, and the crates and directories that resolve it.
pub struct RustFactsRequest<'a> {
    /// The pinned toolchain's sysroot, which supplies `std`, `core` and `alloc`.
    pub sysroot: &'a Path,
    /// The target whose standard library and crates are read; `None` reads the compiler's host.
    pub target: Option<&'a str>,
    /// The crates the extraction may name, as `--extern CRATE=RLIB` pairs.
    pub externs: &'a [(String, PathBuf)],
    /// The directories that resolve those crates' own dependencies.
    pub search: &'a [PathBuf],
    /// What to describe.
    pub scope: RustFactsScope<'a>,
}

/// What one extraction describes.
pub enum RustFactsScope<'a> {
    /// The named paths, and the nominal types their signatures name `depth` steps out: the paths a unit imports that
    /// no ABI cache covers.
    Paths {
        paths: BTreeSet<String>,
        naming_roots: BTreeSet<String>,
        depth: usize,
        routes: TypeRouteDemand<'a>,
    },
    /// Every public item of the named crates: their ABI cache.
    Crates(BTreeSet<String>),
}

impl RustFactsScope<'_> {
    /// The crates the extraction reads, which the stub names (`std`, `core` and `alloc` are always loaded).
    fn roots(&self) -> BTreeSet<String> {
        let names: Box<dyn Iterator<Item = &str>> = match self {
            Self::Paths {
                naming_roots, routes, ..
            } => Box::new(naming_roots.iter().chain(&routes.missing).map(String::as_str)),
            Self::Crates(crates) => Box::new(crates.iter().map(String::as_str)),
        };
        names
            .filter(|root| !matches!(*root, "std" | "core" | "alloc"))
            .map(str::to_owned)
            .collect()
    }
}

/// Names needed by linked signatures and the bound crates that have no published name index.
pub struct TypeRouteDemand<'a> {
    pub(crate) index: &'a LoafIndex,
    pub(crate) types: BTreeSet<(String, RustTypeIdentity)>,
    pub(crate) missing: BTreeSet<String>,
}

impl TypeRouteDemand<'_> {
    /// Publish public routes from exact loaded bindings. These records travel with the bounded extraction.
    fn acquire(&self, tcx: TyCtxt<'_>) -> BTreeMap<String, RustPublicRoot> {
        self.missing
            .iter()
            .filter_map(|name| {
                let root = crate_discovery::fact_crate_root(tcx, name)?;
                Some((name.clone(), public_paths::crate_public_root(tcx, root.krate)))
            })
            .collect()
    }

    /// Name a type reached by this extraction through the unit's known and newly read public routes.
    fn select<'a>(
        &'a self,
        path: &'a str,
        identity: RustTypeIdentity,
        acquired: &'a BTreeMap<String, RustPublicRoot>,
    ) -> Option<std::borrow::Cow<'a, str>> {
        let roots = self
            .index
            .rust_public_roots()
            .chain(acquired.iter().map(|(root, names)| (root.as_str(), names)));
        select_rust_type(path, identity, roots)
    }

    /// Include method and storage metadata for projected types that no existing cache supplies.
    fn extend_paths(&self, paths: &mut BTreeSet<String>, acquired: &BTreeMap<String, RustPublicRoot>) {
        for (path, id) in &self.types {
            if let Some(selected) = self.select(path, *id, acquired)
                && self.index.rust_abi_item(&selected).is_none()
            {
                paths.insert(selected.into_owned());
            }
        }
    }
}

/// The pinned rustc inputs for producing a bounded Rust declaration set.
#[derive(Debug)]
pub struct RustcFacts {
    /// The pinned toolchain's sysroot, which supplies `std`, `core` and `alloc`.
    pub sysroot: PathBuf,
    /// The target the unit compiles for, when Oven selects one other than the compiler's host.
    pub target: Option<String>,
    /// The unit's own crates, as `--extern CRATE=RLIB` pairs.
    pub externs: Vec<(String, PathBuf)>,
    /// The directories that resolve those crates' own dependencies.
    pub search: Vec<PathBuf>,
}

impl RustcFacts {
    /// Read uncovered paths from exactly the unit's declared native artifacts, retaining the existing depth bound
    /// and missing-artifact refusals. Persistent storage must never broaden this extraction's scope.
    pub(crate) fn extract_paths(
        &self,
        paths: &BTreeSet<String>,
        authored: &BTreeSet<String>,
        routes: TypeRouteDemand<'_>,
    ) -> Result<NativeFacts, String> {
        let started = std::time::Instant::now();

        // ---- Linked native paths ----
        let (linked, unavailable): (BTreeSet<_>, BTreeSet<_>) = paths.iter().cloned().partition(|path| {
            let root = path.split("::").next().unwrap_or(path);
            matches!(root, "std" | "core" | "alloc") || self.externs.iter().any(|(name, _)| name == root)
        });
        // The complete import scope fixes public path spelling even when some imported items are already shipped.
        let naming_roots = authored
            .iter()
            .chain(&linked)
            .filter_map(|path| crate::native_crates::callee_root(path))
            .filter(|root| self.externs.iter().any(|(name, _)| name == root))
            .map(str::to_owned)
            .collect();
        let mut facts = extract(RustFactsRequest {
            sysroot: &self.sysroot,
            target: self.target.as_deref(),
            externs: &self.externs,
            search: &self.search,
            scope: RustFactsScope::Paths {
                paths: linked,
                naming_roots,
                // A chained native call can return an iterator carrier through its first result. Two bounded
                // signature steps retain that carrier without widening extraction to the dependency crate.
                depth: 2,
                routes,
            },
        })?;
        // ---- Missing artifact diagnostics ----
        // Keep missing-artifact refusals at the imported item, so they do not mask independent source diagnostics.
        for path in unavailable {
            // A storage read can be reached through an admitted type even when its private crate has no source
            // binding in this request. The synthetic key cannot be named by an import and grants no such binding.
            if facts
                .items
                .get(&path)
                .is_some_and(|item| matches!(item.kind, RustItemKind::ThreadSafety(_)))
            {
                continue;
            }
            facts.declarations.remove(&path);
            let root = path.split("::").next().unwrap_or(&path);
            let description = format!("Rust facts require an exact `{root}` artifact in the unit's native closure");
            facts.items.insert(
                path.clone(),
                RustItemMetadata {
                    canonical_path: path,
                    definition_path: None,
                    visibility: RustVisibility::Public,
                    kind: RustItemKind::Unsupported { description },
                },
            );
        }
        // ---- Optional extraction trace ----
        if incan_frontend::trace_flags::trace_rust_facts() {
            incan_frontend::trace_line!(
                incan_frontend::trace_flags::Category::RustFacts,
                "rust facts: {} uncovered paths, {} items in {:?}",
                paths.len(),
                facts.items.len(),
                started.elapsed()
            );
        }
        Ok(facts)
    }
}

/// Describe what `request.scope` names, keyed by path.
pub fn extract(request: RustFactsRequest<'_>) -> Result<NativeFacts, String> {
    extract_profiled(request, false).map(|(facts, _)| facts)
}

/// Time the native acquisition phases of a standalone ABI extraction.
pub(crate) struct RustFactsTimings {
    started: Instant,
    pub(crate) rustc_load: Duration,
    pub(crate) lookup: Duration,
    pub(crate) declarations: Duration,
}

/// Extract through the normal native session, optionally timing its three acquisition boundaries.
pub(crate) fn extract_profiled(
    request: RustFactsRequest<'_>,
    timed: bool,
) -> Result<(NativeFacts, Option<RustFactsTimings>), String> {
    extract_in_session(request, timed, None)
}

/// Read a caller signature and the archive paths resolved by that same rustc metadata session.
pub(crate) fn extract_caller_facts(
    request: RustFactsRequest<'_>,
    loaded: &mut BTreeMap<String, BTreeSet<PathBuf>>,
) -> Result<NativeFacts, String> {
    extract_in_session(request, false, Some(loaded)).map(|(facts, _)| facts)
}

/// Run one metadata session, recording only the optional outputs requested by its consumer.
fn extract_in_session(
    request: RustFactsRequest<'_>,
    timed: bool,
    loaded: Option<&mut BTreeMap<String, BTreeSet<PathBuf>>>,
) -> Result<(NativeFacts, Option<RustFactsTimings>), String> {
    let roots = request.scope.roots();
    // A cross extraction names a procedural macro by its host and its target build; any other root has one artifact.
    let cross = request
        .target
        .is_some_and(|target| target != rustc_session::config::host_tuple());
    let allowed = if cross { 2 } else { 1 };
    for root in &roots {
        let mut artifacts = request
            .externs
            .iter()
            .filter(|(name, _)| name == root)
            .map(|(_, artifact)| artifact)
            .collect::<Vec<_>>();
        if artifacts.is_empty() {
            return Err(format!(
                "Rust facts require an exact `{root}` artifact in the unit's native closure"
            ));
        }
        artifacts.sort();
        artifacts.dedup();
        if artifacts.len() > allowed {
            return Err(format!("Rust facts received conflicting --extern artifacts for {root}"));
        }
    }
    let stub = roots
        .iter()
        .map(|root| format!("extern crate {root};\n"))
        .collect::<String>();
    let mut args = vec![
        "incan-rustc-driver".to_owned(),
        "--sysroot".to_owned(),
        request.sysroot.to_string_lossy().into_owned(),
        "--crate-name".to_owned(),
        "incan_rust_facts".to_owned(),
        "--crate-type".to_owned(),
        "lib".to_owned(),
        "--edition".to_owned(),
        "2024".to_owned(),
        "--cap-lints".to_owned(),
        "allow".to_owned(),
        "incan_rust_facts.rs".to_owned(),
    ];
    if let Some(target) = request.target {
        args.push(format!("--target={target}"));
    }
    for (name, path) in request.externs {
        args.push("--extern".to_owned());
        args.push(format!("{name}={}", path.display()));
    }
    // Direct roots come only from --extern; directories locate their hash-qualified transitive dependencies.
    for directory in request.search {
        args.push("-L".to_owned());
        args.push(format!("dependency={}", directory.display()));
    }
    let mut callbacks = FactsCallbacks {
        stub,
        scope: request.scope,
        facts: NativeFacts::new(),
        loaded,
        timings: timed.then(|| RustFactsTimings {
            started: Instant::now(),
            rustc_load: Duration::ZERO,
            lookup: Duration::ZERO,
            declarations: Duration::ZERO,
        }),
    };
    rustc_driver::catch_fatal_errors(|| rustc_driver::run_compiler(&args, &mut callbacks))
        .map_err(|_| "rustc could not load the crates the Rust facts name".to_owned())?;
    Ok((callbacks.facts, callbacks.timings))
}

/// The stub crate session: install the stub source, describe the scope once the crates are loaded, then stop.
struct FactsCallbacks<'a> {
    stub: String,
    scope: RustFactsScope<'a>,
    facts: NativeFacts,
    loaded: Option<&'a mut BTreeMap<String, BTreeSet<PathBuf>>>,
    timings: Option<RustFactsTimings>,
}

impl rustc_driver::Callbacks for FactsCallbacks<'_> {
    fn config(&mut self, config: &mut interface::Config) {
        config.input = Input::Str {
            name: FileName::Custom("incan_rust_facts".into()),
            input: self.stub.clone(),
        };
        crate::cross_target::configure(config);
    }

    fn after_expansion(&mut self, _compiler: &interface::Compiler, tcx: TyCtxt<'_>) -> rustc_driver::Compilation {
        let started = self.timings.as_mut().map(|timings| {
            let now = Instant::now();
            timings.rustc_load = now - timings.started;
            now
        });
        let mut definitions = BTreeMap::new();
        let mut layouts = HashMap::new();
        let consumer = matches!(self.scope, RustFactsScope::Paths { .. }).then_some(tcx);
        let scope = public_paths::LocalExportPaths::bounded(consumer);
        let _templates = item_descriptions::ImplTemplateScope::enter();
        let public_roots;
        self.facts.items = match &self.scope {
            RustFactsScope::Paths {
                paths, depth, routes, ..
            } => {
                let roots = routes.acquire(tcx);
                scope.distinguish_crate_versions(
                    routes
                        .index
                        .rust_public_roots()
                        .chain(roots.iter().map(|(root, names)| (root.as_str(), names))),
                );
                let mut paths = paths.clone();
                routes.extend_paths(&mut paths, &roots);
                let name_type = |def| {
                    let path = visible_path(tcx, def);
                    match routes.select(&path, public_paths::type_identity(tcx, def), &roots) {
                        Some(std::borrow::Cow::Owned(selected)) => selected,
                        _ => path,
                    }
                };
                let items = describe_paths(tcx, &paths, *depth, &mut definitions, &mut layouts, name_type);
                public_roots = roots;
                items
            }
            RustFactsScope::Crates(crates) => {
                public_roots = crates
                    .iter()
                    .filter(|root| !matches!(root.as_str(), "std" | "core" | "alloc"))
                    .filter_map(|root| {
                        let definition = crate_discovery::fact_crate_root(tcx, root)?;
                        Some((root.clone(), public_paths::crate_public_root(tcx, definition.krate)))
                    })
                    .collect();
                describe_crates(tcx, crates, &mut definitions, &mut layouts)
            }
        };
        let projected = started.map(|start| {
            let now = Instant::now();
            if let Some(timings) = &mut self.timings {
                timings.lookup = now - start;
            }
            now
        });
        declarations::project(tcx, &mut self.facts, definitions, layouts, true);
        self.facts.type_names = scope.type_names(public_roots);
        if let Some(loaded) = &mut self.loaded {
            for &krate in tcx.crates(()) {
                if let Some(archive) = tcx.used_crate_source(krate).rlib.as_deref() {
                    loaded
                        .entry(tcx.crate_name(krate).to_string())
                        .or_default()
                        .insert(archive.to_owned());
                }
            }
        }
        if let (Some(timings), Some(projected)) = (&mut self.timings, projected) {
            timings.declarations = projected.elapsed();
        }
        rustc_driver::Compilation::Stop
    }
}
