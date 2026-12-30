//! Checked program assembly: runtime declarations, checked modules, entrypoints, dependency contexts and retained
//! native layouts.

use super::{
    BTreeMap, BTreeSet, BodyIrModule, CanonicalSymbolId, CheckFailure, CheckedProgram, CliDiagnosticFailure,
    CompilationAnalysis, CompilationSession, LibraryManifest, LoafCallable, LoafIndex, NominalDeclaration,
    ParsedModule, Path, PathBuf, PublicationFacts, RefusalReceipt, RootOrigin, RuntimeRequirement, RustFactsSetup,
    SemanticSourceTargetKind, SymbolOrigin, UnitDescription, UnitKind, callable_products,
    collect_modules_detailed_with_session, graph_body_output, load_loaf_modules, lower_authored_modules,
    required_loaf_identities, validate_module_declarations,
};
use incan_driver::diagnostics::{capture_warning_output, emit_warning_output};
use incan_frontend::library_manifest::package_internal::MissingProgramEntry;
use incan_lang::lang::magic_methods::{self, MagicMethodId};
use incan_lang::lang::stdlib::STDLIB_PRIMITIVES_LOAF;

mod attempt;
pub(super) mod executable_diagnostics;
mod inheritance;
mod library_sources;
mod resident_layouts;
mod source_metadata;
pub(super) use attempt::CheckedPlanning;
pub(super) use attempt::CollectedAttempt;
use attempt::{AttemptRequest, CheckedAttempt, checked_attempt};
use resident_layouts::{AuthoredRustLayouts, ReturnedRustLayouts, take_rust_layouts};
pub(super) use source_metadata::{CheckedSourceMetadata, checked_source_metadata};

/// The checking boundary distinguishes an executable program from a check's optional planning inputs.
pub(super) enum CheckedProduct {
    /// The build owns an executable program ready for native preparation.
    Program(CheckedProgram),
    /// A check owns optional companion inputs and never exposes a native executable program.
    Check(Option<CheckedPlanning>),
}

impl CheckedProduct {
    /// A native caller requires the executable alternative; checking inputs cannot be silently promoted to it.
    pub(super) fn into_program(self) -> Result<CheckedProgram, String> {
        match self {
            Self::Program(program) => Ok(program),
            Self::Check(_) => Err("a build stopped at checking without producing a program".into()),
        }
    }
}

/// Recover the declaration that supplies each generated member reachable from the program.
///
/// Checked bodies retain the checker's ownership facts. A whole admitted namespace retains its package roots and
/// Body IR but drops transient type information. Its authenticated package roots already supply the nominal
/// declarations for generated storage shapes and value-enum constructors.
fn retained_generated_member_owners<'a>(
    modules: &[ParsedModule],
    analysis: &'a CompilationAnalysis,
    linked: &'a [BodyIrModule],
) -> Result<BTreeMap<CanonicalSymbolId, &'a CanonicalSymbolId>, String> {
    let mut owners = BTreeMap::new();
    for module in modules {
        let info = analysis
            .type_info_for_path(&module.file_path)
            .ok_or("module analysis is missing")?;
        for (member, owner) in &info.calls.compiler_generated_member_identities {
            remember_generated_member_owner(&mut owners, member.clone(), owner)?;
        }
    }
    let shape = magic_methods::as_str(MagicMethodId::Shape);
    for module in linked {
        let stored_owners = module
            .nominal_declarations
            .iter()
            .map(|declaration| &declaration.canonical)
            .filter(|identity| {
                matches!(
                    identity.kind,
                    SemanticSourceTargetKind::Model | SemanticSourceTargetKind::Newtype
                )
            })
            .chain(
                module
                    .enum_declarations
                    .iter()
                    .map(|declaration| &declaration.canonical),
            );
        for owner in stored_owners {
            let member = owner.generated_member(shape, SemanticSourceTargetKind::Method);
            remember_generated_member_owner(&mut owners, member, owner)?;
        }
        for declaration in &module.value_enum_declarations {
            let owner = &declaration.canonical;
            let member = owner.generated_member("from_value", SemanticSourceTargetKind::Method);
            remember_generated_member_owner(&mut owners, member, owner)?;
        }
    }
    Ok(owners)
}

/// Record the owner of one exact generated member, refusing conflicting evidence for the same canonical identity.
fn remember_generated_member_owner<'a>(
    owners: &mut BTreeMap<CanonicalSymbolId, &'a CanonicalSymbolId>,
    member: CanonicalSymbolId,
    owner: &'a CanonicalSymbolId,
) -> Result<(), String> {
    use std::collections::btree_map::Entry;

    match owners.entry(member) {
        Entry::Vacant(entry) => {
            entry.insert(owner);
        }
        Entry::Occupied(entry) if *entry.get() != owner => {
            return Err(format!(
                "compiler-generated member `{}` has conflicting retained owners",
                entry.key().render_compact(),
            ));
        }
        Entry::Occupied(_) => {}
    }
    Ok(())
}

/// Recover nonlocal roots from selected call sites or freshly checked statements. A generated member is resolved
/// through its checked declaring owner before selecting the package root.
fn retained_body_call_requirements<'a>(
    modules: impl Iterator<Item = (&'a BodyIrModule, &'a String)>,
    package_identity: Option<&str>,
    generated_member_owners: &BTreeMap<CanonicalSymbolId, &CanonicalSymbolId>,
    selected: &super::namespace_preparation::SelectedNamespaces,
    rebound: &incan_driver::body_ir::NamespaceRebindings,
) -> Result<BTreeSet<CanonicalSymbolId>, String> {
    let mut requirements = BTreeSet::new();
    use incan_semantics_core::body_ir::{CallableTarget, Callee};

    let mut retain = |identity: &CanonicalSymbolId| {
        let requirement = generated_member_owners.get(identity).copied().unwrap_or(identity);
        if incan_driver::body_ir::requires_package_artifact(requirement, package_identity) {
            requirements.insert(requirement.clone());
        }
    };
    for (module, file) in modules {
        let path = std::path::Path::new(file);
        if let Some(record) = selected.get(path) {
            let current = rebound.get(path);
            for site in &record.read_preparation()?.calls {
                if site.named {
                    retain(
                        current
                            .and_then(|moved| moved.get(&site.target))
                            .unwrap_or(&site.target),
                    );
                }
            }
        } else {
            for body in &module.bodies {
                super::namespace_preparation::find_checked_call(&body.block.stmts, &mut |callee, _| {
                    match callee {
                        Callee::Function(CallableTarget::Named(target)) => {
                            if let Some(identity) = &target.canonical {
                                retain(identity);
                            }
                        }
                        Callee::ProviderOperation(plan) => retain(&plan.operation),
                        _ => {}
                    }
                    None::<()>
                });
            }
        }
    }
    Ok(requirements)
}

/// Carry checker-selected native nominal identities into governed source bodies before publication drops held layouts.
/// Consumers recover the layouts through the ordinary held-Rust-items boundary; publication retains only used
/// identities.
pub(super) fn retain_native_type_identities(modules: &mut [BodyIrModule], native: &[BodyIrModule]) {
    let identities = native
        .iter()
        .flat_map(|module| &module.nominal_declarations)
        .filter(|declaration| matches!(declaration.canonical.origin, SymbolOrigin::RustCrate(_)))
        .map(|declaration| (declaration.name.clone(), declaration.canonical.clone()))
        .collect::<BTreeMap<_, _>>();
    extend_shared_identities(
        modules
            .iter_mut()
            .flat_map(|module| module.bodies.iter_mut())
            .map(|body| &mut body.named_type_identities),
        identities,
    );
}

/// Extend each existing allocation once and share its incoming native bindings with every other checked scope.
fn extend_shared_identities<'a>(
    maps: impl Iterator<Item = &'a mut incan_semantics_core::body_ir::SharedIdentities>,
    identities: BTreeMap<String, CanonicalSymbolId>,
) {
    use incan_semantics_core::body_ir::IdentityScope;
    use std::collections::HashMap;
    use std::sync::Arc;

    if identities.is_empty() {
        return;
    }
    let incoming = Arc::new(identities);
    // Retaining the originals keeps their addresses valid while they are memo keys.
    let mut extended = HashMap::new();
    let mut native_tables = HashMap::new();
    for scope in maps {
        let (_, shared) = extended.entry(Arc::as_ptr(scope)).or_insert_with(|| {
            if incoming.keys().all(|name| scope.contains_key(name)) {
                return (Arc::clone(scope), Arc::clone(scope));
            }
            let native = match scope.native_bindings() {
                None => Arc::clone(&incoming),
                Some(previous) => {
                    let (_, combined) = native_tables.entry(Arc::as_ptr(previous).addr()).or_insert_with(|| {
                        let combined = combine_native_identities(previous, &incoming);
                        (Arc::clone(previous), combined)
                    });
                    Arc::clone(combined)
                }
            };
            (Arc::clone(scope), IdentityScope::with_native(scope, native))
        });
        scope.clone_from(shared);
    }
}

/// Keep earlier native choices when one runtime resolution brings additional names into the same unit.
fn combine_native_identities(
    previous: &std::sync::Arc<BTreeMap<String, CanonicalSymbolId>>,
    incoming: &BTreeMap<String, CanonicalSymbolId>,
) -> std::sync::Arc<BTreeMap<String, CanonicalSymbolId>> {
    if incoming.keys().all(|name| previous.contains_key(name)) {
        return std::sync::Arc::clone(previous);
    }
    let mut combined = previous.as_ref().clone();
    for (name, identity) in incoming {
        if !combined.contains_key(name) {
            combined.insert(name.clone(), identity.clone());
        }
    }
    std::sync::Arc::new(combined)
}

/// Retain canonical declarations for calls introduced by native lowering.
///
/// A bootstrap Rust runtime has no Loaf entry and contributes no governed bodies. A native runtime enters through
/// Oven's ordinary artifact index, which reads its runtime bindings record by name; their identities select the same
/// `.incnbody` records as source imports. A lowering-provider producer uses its own checked export map, so
/// specializing its source needs no external artifact.
pub(super) fn runtime_declarations(
    session: &CompilationSession,
    local: Option<&LibraryManifest>,
) -> Result<
    (
        Vec<incan_semantics_core::body_ir::RuntimeCallableBinding>,
        Vec<(String, Vec<String>)>,
    ),
    String,
> {
    let mut bindings = Vec::new();
    let mut scopes = Vec::new();
    for package in ["incan_native_runtime", STDLIB_PRIMITIVES_LOAF] {
        if let Some(local) = local.filter(|manifest| manifest.name == package) {
            bindings.extend(incan_frontend::library_manifest::executable_surface::runtime_bindings(
                local,
            ));
            continue;
        }
        if session.loaves().can_query_runtime_bindings(package) {
            scopes.push((package.to_owned(), Vec::new()));
            continue;
        }
        let published = session
            .loaves()
            .runtime_bindings(package)
            .map_err(|error| error.to_string())?;
        if let Some(published) = published {
            bindings.extend(published.iter().cloned());
        }
    }
    Ok((bindings, scopes))
}

/// Collect a test unit's modules again with each checked file read from `sources`: the test file with its conftests
/// and its generated case entries (`crate::test_cases`), and in a batch the other modules and hosting conftests. The
/// test module keeps the logical identity ordinary source collection gives it. Generated paths in a batch are
/// relative to the file, so they resolve in the same project-relative namespace as authored imports.
pub(crate) fn collect_test_entries(
    path: &Path,
    sources: &std::collections::HashMap<PathBuf, String>,
    session: &CompilationSession,
) -> Result<Vec<ParsedModule>, CliDiagnosticFailure> {
    let segments = incan_driver::modules::entry_module_segments(session, path);
    incan_driver::modules::collect_document_modules(path.to_path_buf(), session, segments, sources)
}

/// Merge lowering witnesses from independent accepted products while refusing disagreement for one compiler owner.
fn canonical_lowering_inputs(
    inputs: Vec<(incan_semantics_core::CompilerNodeId, String)>,
) -> Result<Vec<(incan_semantics_core::CompilerNodeId, String)>, String> {
    let mut canonical = BTreeMap::new();
    for (identity, witness) in inputs {
        match canonical.entry(identity) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(witness);
            }
            std::collections::btree_map::Entry::Occupied(entry) if entry.get() != &witness => {
                return Err(format!(
                    "conflicting lowering witnesses for Body IR owner {}",
                    entry.key().path()
                ));
            }
            std::collections::btree_map::Entry::Occupied(_) => {}
        }
    }
    Ok(canonical.into_iter().collect())
}

/// Bind newly admitted lowering inputs to their call contracts. Keep the same ordered digest across cold publication
/// and legacy namespace admission, then carry it as long as every contract matches the current program.
pub(super) fn settle_lowering_witnesses<'a>(
    inputs: &mut [(incan_semantics_core::CompilerNodeId, String)],
    reads: impl Iterator<Item = &'a incan_frontend::body_ir::SettledCallRead>,
) -> Result<usize, String> {
    if inputs.is_empty() {
        return Ok(0);
    }
    let mut by_reader: BTreeMap<&str, Vec<(&str, &str)>> = BTreeMap::new();
    {
        let wanted = inputs
            .iter()
            .map(|(id, _)| id.path())
            .collect::<std::collections::HashSet<_>>();
        for read in reads {
            if wanted.contains(read.reader.as_str()) {
                by_reader
                    .entry(&read.reader)
                    .or_default()
                    .push((&read.target, &read.digest));
            }
        }
    }
    let mut settled = 0;
    for (id, witness) in inputs {
        if let Some(reads) = by_reader.get(id.path()) {
            let digest = incan_semantics_core::semantic_digest::semantic_digest(reads).map_err(|e| e.to_string())?;
            let base = witness
                .split_once("|incan.settled-calls/1:")
                .map_or(witness.as_str(), |(base, _)| base);
            *witness = format!("{base}|incan.settled-calls/1:{digest}");
            settled += 1;
        }
    }
    Ok(settled)
}

/// Collect and analyze the described unit's source through its compilation session, retaining canonical checked facts.
///
/// Native-only declaration refusals follow analysis; desugaring and the Loaves the program imports from are owned by
/// the session. The declarations the program reaches in its Loaves (DD-0007) come from their `.incnbody` records, and
/// every module lowers against them. Private checked re-export calls and implicit newtype coercions add their exact
/// package targets to the request: their selected owners and hooks need not appear as written source references.
/// The unit's package is its registry package. Every source declaration, including an uncalled method, seeds
/// dependency discovery because all source bodies compile.
///
/// A library unit collects every authored module, checks each with its package identity and builds its manifest
/// from the same pass. Bodies with function or nominal-owner type parameters remain governed; other linked
/// callables name their compiled items.
///
/// A refusal by source diagnostics or by declaration validation is certified through `receipt`. With `inspection` the
/// manifest describes the source package for inspection (private registries, named by their source modules).
pub(super) fn checked_modules(
    unit: &UnitDescription,
    rust: &RustFactsSetup,
    resident: bool,
    receipt: &RefusalReceipt,
    graph_body_records: incan_frontend::checker_records::GraphBodyRecords,
    graph_body_output: Option<PathBuf>,
    collect_codegraph: bool,
    inspection: bool,
) -> Result<CheckedProgram, String> {
    check_collected_modules(
        unit,
        rust,
        resident,
        receipt,
        graph_body_records,
        graph_body_output,
        collect_codegraph,
        inspection,
        None,
        None,
        None,
    )
    .map_err(String::from)?
    .into_program()
}

/// Open the ordinary compilation's authored modules before Rust expansion. The resulting session keeps the
/// parsed modules, source captures, and admitted dependencies for the body checker, with the tokens of a check's
/// `document` module.
pub(super) fn collect_mixed_sources(
    unit: &UnitDescription,
    rust: &RustFactsSetup,
    resident: bool,
    receipt: &RefusalReceipt,
    graph_body_records: &incan_frontend::checker_records::GraphBodyRecords,
    test_layout: Option<&crate::test_unit::TestLayout>,
    document: Option<PathBuf>,
) -> Result<CollectedAttempt, CheckFailure> {
    attempt::collect_mixed_sources(
        &AttemptRequest {
            unit,
            rust,
            resident,
            receipt,
            graph_body_output: None,
            rust_lookup_capture: None,
            collect_codegraph: false,
            inspection: false,
            checked_metadata: false,
            test_layout,
            observation: None,
        },
        graph_body_records,
        document,
    )
}

/// Check retained source modules against the same dependency inputs as ordinary compilation. If checked records
/// reopen a module, the next attempt keeps the same resolved Rust header set. With a check observation, returns
/// the check alternative with its requested planning inputs; only a build, or a check that analyzes the unit's Rust
/// crate, receives an executable program.
pub(super) fn check_collected_modules(
    unit: &UnitDescription,
    rust: &RustFactsSetup,
    resident: bool,
    receipt: &RefusalReceipt,
    mut graph_body_records: incan_frontend::checker_records::GraphBodyRecords,
    graph_body_output: Option<PathBuf>,
    collect_codegraph: bool,
    inspection: bool,
    collected: Option<CollectedAttempt>,
    test_layout: Option<&crate::test_unit::TestLayout>,
    observation: Option<&std::cell::RefCell<crate::frontend::check_observation::CheckObservation>>,
) -> Result<CheckedProduct, CheckFailure> {
    // A library's owner census has no Rust lookup rows; a library compiled with records publishes them as a
    // program does.
    let records = unit.kind != UnitKind::Library || !graph_body_records.is_empty();
    let rust_lookup_capture = (graph_body_output.is_some() && records && unit.graph_rust_demand.is_some())
        .then(incan_frontend::loaf_index::RustLookupCapture::default);
    let request = AttemptRequest {
        unit,
        rust,
        resident,
        receipt,
        graph_body_output,
        rust_lookup_capture,
        collect_codegraph,
        inspection,
        checked_metadata: false,
        test_layout,
        observation,
    };
    let mut prior_body_evaluations = 0usize;
    // Modules sent back to be checked because their stored namespace refused lowering's restore. After that check their
    // namespace is fresh, so a second refusal for one of them is an internal error, never another round.
    let mut rechecked_for_refusal = BTreeSet::new();
    let mut collected = collected.map(|sources| sources.bind_local_headers(rust));
    loop {
        let (attempt, warnings) =
            capture_warning_output(|| checked_attempt(&request, &graph_body_records, collected.take()));
        if !matches!(
            &attempt,
            Ok(CheckedAttempt::Reopen(..) | CheckedAttempt::ReopenNamespaces(..) | CheckedAttempt::RestoreRefused(..))
        ) {
            for warning in warnings {
                emit_warning_output(warning);
            }
        }
        match attempt? {
            CheckedAttempt::Checked(planning) => return Ok(CheckedProduct::Check(planning)),
            CheckedAttempt::Complete(mut program) => {
                program.body_evaluations = program.body_evaluations.saturating_add(prior_body_evaluations);
                return Ok(CheckedProduct::Program(program));
            }
            CheckedAttempt::ReopenNamespaces(sources, body_evaluations) => {
                prior_body_evaluations = prior_body_evaluations.saturating_add(body_evaluations);
                graph_body_records
                    .reopen_namespace_headers(sources)
                    .map_err(String::from)?;
            }
            CheckedAttempt::RestoreRefused(refused, body_evaluations) => {
                if let Some((source, reason)) = refused
                    .iter()
                    .find(|(source, _)| rechecked_for_refusal.contains(*source))
                {
                    return Err(format!(
                        "internal error: the namespace of {source} refused its restore again after its module was checked: {reason}"
                    )
                    .into());
                }
                for (source, reason) in &refused {
                    tracing::debug!(target: "incan::invocation", module = %source, reason = %reason,
                        "incan_driver::restored_namespace_checked_again");
                }
                prior_body_evaluations = prior_body_evaluations.saturating_add(body_evaluations);
                let sources = refused.into_keys().collect::<BTreeSet<_>>();
                rechecked_for_refusal.extend(sources.iter().cloned());
                graph_body_records
                    .reopen_namespace_headers(sources)
                    .map_err(String::from)?;
            }
            CheckedAttempt::Reopen(changes, current, body_evaluations) => {
                prior_body_evaluations = prior_body_evaluations.saturating_add(body_evaluations);
                graph_body_records.reopen_callers(changes).map_err(String::from)?;
                graph_body_records.retain_current(current);
            }
        }
    }
}

/// Move the texts that the checker read from this capture after lowering has finished with source diagnostics.
pub(super) fn take_captured_texts(program: &mut CheckedProgram) -> BTreeMap<String, String> {
    let mut captured = std::mem::take(&mut program.captured_source_paths);
    let documentation = &program.native_documentation;
    if captured.is_empty() && documentation.is_empty() {
        return BTreeMap::new();
    }
    program
        .files
        .iter()
        .zip(&mut program.sources)
        .filter_map(|(file, text)| {
            (captured.remove(file) || documentation.contains_key(file)).then(|| (file.clone(), std::mem::take(text)))
        })
        .collect()
}

/// Resolve explicit program sources to checked main identities before joining module contexts. Ordinary imported
/// functions named main remain ordinary calls; only these selected identities acquire program entry semantics.
/// A program whose entry module its project library holds selects that module's `main` from the library, the identity
/// its root bound from the library's program entries; a library that lists no entry for that module refuses the
/// program with the list's own refusal, which `receipt` certifies.
pub(super) fn program_entrypoints(
    unit: &UnitDescription,
    loaves: &LoafIndex,
    bodies: &[BodyIrModule],
    files: &[String],
    receipt: &RefusalReceipt,
) -> Result<Vec<CanonicalSymbolId>, String> {
    if !unit.program_entries.is_empty() && unit.kind != UnitKind::Program {
        return Err("program entries require a program unit".into());
    }
    match library_program_entry(unit, loaves) {
        Ok(Some(entry)) => return Ok(vec![entry]),
        Ok(None) => {}
        Err(_) => return Err(receipt.missing_entrypoint(&unit.source).to_string()),
    }
    let mut entries = Vec::new();
    for source in &unit.program_entries {
        let selected = unit.project_root.join(source);
        let path = incan_loaf_names::physical(&selected)
            .map_err(|error| format!("cannot resolve program entry {}: {error}", selected.display()))?;
        let index = files
            .iter()
            .position(|file| crate::frontend::source_keys::same_place(Path::new(file), &path))
            .ok_or_else(|| format!("program entry {} is not a collected module", source.display()))?;
        let body = bodies[index]
            .bodies
            .iter()
            .find(|body| {
                body.name == "main"
                    && body
                        .canonical
                        .as_ref()
                        .is_some_and(|identity| identity.kind == SemanticSourceTargetKind::Function)
            })
            .ok_or_else(|| format!("program entry {} has no main", source.display()))?;
        let identity = body
            .canonical
            .clone()
            .ok_or("program entry has no canonical identity")?;
        if entries.contains(&identity) {
            return Err(format!("duplicate program entry {}", source.display()));
        }
        entries.push(identity);
    }
    Ok(entries)
}

/// The library identity of this program's entry `main` when its project library holds the entry module: the identity
/// the program's generated root bound, which the program links rather than compiles. `None` when no project library
/// holds the entry module or the library keeps no program-entry list. A list without the module's entry refuses the
/// program, through the list's own refusal.
pub(super) fn library_program_entry(
    unit: &UnitDescription,
    loaves: &LoafIndex,
) -> Result<Option<CanonicalSymbolId>, MissingProgramEntry> {
    let Some(module) = unit.library_entry_module(&unit.source) else {
        return Ok(None);
    };
    let Some(manifest) = unit
        .project_library
        .as_deref()
        .and_then(|library| loaves.manifest(library))
    else {
        return Ok(None);
    };
    let Some(entries) = manifest.package_internal.as_ref() else {
        return Ok(None);
    };
    Ok(entries.required_program_entry(&module)?.identity.hydrate())
}

/// Retain the producer's checked public identities for returning dependency edges. A foreign artifact gains no
/// permission to reach a private source declaration merely because this compilation happens to own it.
pub(super) fn checked_local_identities(manifest: Option<&LibraryManifest>) -> BTreeSet<CanonicalSymbolId> {
    manifest
        .into_iter()
        .flat_map(|manifest| {
            incan_frontend::library_manifest::public_identities::public_executable_identities(manifest)
                .into_iter()
                .filter(move |identity| matches!(&identity.origin, SymbolOrigin::Package { library, .. } if library == &manifest.name))
        })
        .collect()
}

/// A body borrowed for one native compilation, plus the exact source scopes it held on admission.
pub(super) struct RetainedNamespaceBody {
    source: String,
    offset: usize,
    scopes: Vec<incan_semantics_core::body_ir::SharedIdentities>,
    callables: std::ops::Range<usize>,
    entry_union_count: Option<usize>,
    rust_layouts: AuthoredRustLayouts,
}

impl RetainedNamespaceBody {
    /// Identify the authored module whose full decoded body returns to the resident checker.
    pub(super) fn authored_offset(&self) -> usize {
        self.offset
    }
}

/// A restored module can return its exact compiled Body IR once planning drops the invocation's native context.
/// Exclude modules with rewritten call locators or fields the context takes ownership of.
fn retained_namespace_bodies(
    modules: &[ParsedModule],
    authored: &[BodyIrModule],
    restored: &BTreeSet<String>,
    rebound: &incan_driver::body_ir::NamespaceRebindings,
    records: &incan_frontend::checker_records::GraphBodyRecords,
    project: &Path,
    entry: usize,
) -> Vec<RetainedNamespaceBody> {
    let mut callable_end = 0;
    modules
        .iter()
        .zip(authored)
        .enumerate()
        .filter_map(|(offset, (source, module))| {
            let start = callable_end;
            callable_end += module.loaf_callables.len();
            let callables = start..callable_end;
            let relative = crate::frontend::source_keys::source_key(project, &source.file_path)?;
            if !records.retains_namespace(&relative)
                || (restored.contains(&relative) && rebound.contains_key(&source.file_path))
            {
                return None;
            }
            // Namespace publication precedes entry preparation. Keep the authored union prefix and admit an entry
            // only when its other invocation-owned fields are empty.
            let entry_union_count = if offset == entry {
                if !module.program_entrypoints.is_empty()
                    || !module.runtime_callable_bindings.is_empty()
                    || !module.runtime_binding_scopes.is_empty()
                    || !matches!(
                        module.string_conversion_contract,
                        incan_semantics_core::body_ir::StringConversionContract::Unselected
                    )
                {
                    return None;
                }
                Some(module.native_union_declarations.len())
            } else {
                None
            };
            // Runtime preparation may extend a scope with target-specific names. Keep only the original shared handles.
            let scopes = module
                .bodies
                .iter()
                .map(|body| std::sync::Arc::clone(&body.named_type_identities))
                .collect();
            Some(RetainedNamespaceBody {
                source: relative.to_owned(),
                offset,
                scopes,
                callables,
                entry_union_count,
                rust_layouts: AuthoredRustLayouts::default(),
            })
        })
        .collect()
}

/// Move protected authored bodies back to their exact verified records. The native plan now owns its own products.
pub(super) fn return_retained_namespaces(
    program: &mut CheckedProgram,
    records: &incan_frontend::checker_records::GraphBodyRecords,
) {
    let Some(start) = program.authored_callable_start.take() else {
        return;
    };
    let Some(last) = program.retained_namespaces.last() else {
        return;
    };
    let Some(entry) = program.modules.get_mut(program.entry) else {
        return;
    };
    if start + last.callables.end > entry.loaf_callables.len() {
        return;
    }
    let mut callables = std::mem::take(&mut entry.loaf_callables).into_iter().skip(start);
    let callable_count = callables.len();
    let mut rust_layouts = ReturnedRustLayouts::take(&mut program.modules[..program.own], &program.retained_namespaces);
    for retained in program.retained_namespaces.drain(..) {
        let Some(module) = program.modules.get_mut(program.own + retained.offset) else {
            continue;
        };
        if module.bodies.len() != retained.scopes.len() {
            continue;
        }
        if let Some(original) = retained.entry_union_count {
            if module.native_union_declarations.len() < original {
                continue;
            }
            module.native_union_declarations.truncate(original);
            module.program_entrypoints.clear();
            module.runtime_callable_bindings.clear();
            module.runtime_binding_scopes.clear();
            module.string_conversion_contract = incan_semantics_core::body_ir::StringConversionContract::Unselected;
        }
        let native_layouts = retained.rust_layouts.len();
        if rust_layouts.restore(module, retained.rust_layouts).is_none() {
            tracing::trace!(target: "incan::invocation", source = retained.source, "prepared Rust layout could not return to the resident namespace");
            continue;
        }
        if native_layouts != 0 {
            tracing::trace!(target: "incan::invocation", source = retained.source, layouts = native_layouts, "returned native layouts to their authored namespace");
        }
        // Collecting an empty range can leave the preceding skip unevaluated. Count only elements actually moved.
        let cursor = callable_count - callables.len();
        module.loaf_callables = callables
            .by_ref()
            .skip(retained.callables.start - cursor)
            .take(retained.callables.len())
            .collect();
        if !module.loaf_callables.is_empty() {
            tracing::trace!(target: "incan::invocation", source = retained.source, callables = module.loaf_callables.len(),
                "retained namespace with declared callables");
        }
        for (body, scope) in module.bodies.iter_mut().zip(retained.scopes) {
            body.named_type_identities = scope;
        }
        records.retain_namespace(&retained.source, module);
    }
}

include!("checked_program/dependency_context.rs");

/// Replace standalone package bodies with linked contracts. Body IR keeps governed templates, including defaults
/// with an open Self receiver, available for checked adopter specialization. Move existing contracts into the
/// returned inventory so joining declaration modules cannot publish the same compiled callable twice.
/// Track the authored tables or the previous catalog at their exact placement in the new inventory.
pub(super) fn retain_linked_loaf_declarations(
    modules: &mut [BodyIrModule],
    linked: usize,
    track_module: usize,
) -> (Vec<LoafCallable>, usize) {
    let mut loaf_callables = Vec::new();
    let mut position = 0;
    for (index, module) in modules.iter_mut().enumerate() {
        if index == track_module {
            position = loaf_callables.len();
        }
        loaf_callables.extend(std::mem::take(&mut module.loaf_callables));
    }
    for module in modules.iter_mut().take(linked) {
        for declaration in &mut module.nominal_declarations {
            if let Some(item) = incan_frontend::body_ir::linked_model_item(declaration) {
                declaration.native_item = item;
            }
        }
        for declaration in &mut module.enum_declarations {
            if let Some(item) = incan_frontend::body_ir::linked_enum_item(declaration) {
                declaration.native_item = item;
            }
        }
        let governed = module
            .bodies
            .iter()
            .filter(|body| module.body_requires_instantiation(body))
            .filter_map(|body| body.canonical.clone())
            .collect::<std::collections::BTreeSet<_>>();
        loaf_callables.extend(
            module
                .bodies
                .extract_if(.., |body| {
                    LoafCallable::compiled_identity(body).is_some_and(|identity| !governed.contains(identity))
                })
                .filter_map(|body| LoafCallable::from_owned_frame(Box::new(body))),
        );
    }
    (loaf_callables, position)
}

/// Read each selected Loaf's published native union table, preserving its semantic carrier and physical variant
/// order. The index already selects exact artifacts; the adapter subsequently verifies each layout against metadata.
pub(super) fn native_union_layouts(
    loaves: &incan_frontend::loaf_index::LoafIndex,
) -> Vec<incan_semantics_core::body_ir::NativeUnionDeclaration> {
    use incan_frontend::library_manifest::resolved_type_from_manifest_type_ref;
    use incan_frontend::typechecker::semantic_type_from_resolved;
    loaves
        .native_union_entries()
        .flat_map(|entry| {
            entry
                .artifact
                .manifest
                .contract_metadata
                .native_unions
                .iter()
                .filter_map(|native| {
                    let mut callables = native.closure_members.iter();
                    let members = native
                        .members
                        .iter()
                        .map(|member| {
                            if matches!(member, incan_frontend::library_manifest::TypeRef::Function { .. }) {
                                callables.next().cloned()
                            } else {
                                Some(semantic_type_from_resolved(&resolved_type_from_manifest_type_ref(
                                    member,
                                )))
                            }
                        })
                        .collect::<Option<Vec<_>>>()?;
                    Some(incan_semantics_core::body_ir::NativeUnionDeclaration {
                        ty: native.semantic_type.clone()?,
                        rust_item: format!(
                            "{}::{}",
                            incan_semantics_core::body_ir::loaf_crate_name(&entry.artifact.manifest.name),
                            native.rust_name
                        ),
                        members,
                        closure_members: native.closure_members.clone(),
                        closure_items: native
                            .closure_items
                            .iter()
                            .map(|item| {
                                format!(
                                    "{}::{item}",
                                    incan_semantics_core::body_ir::loaf_crate_name(&entry.artifact.manifest.name),
                                )
                            })
                            .collect(),
                    })
                })
        })
        .collect()
}

/// Declare each Rust item the program holds in a declaration-only module under the item's native module: the
/// lowering lays a value of it out as the item itself.
pub(super) fn rust_value_modules(
    held: Vec<NominalDeclaration>,
    enums: Vec<incan_semantics_core::body_ir::EnumDeclaration>,
) -> Vec<BodyIrModule> {
    let mut owners = std::collections::BTreeMap::<String, BodyIrModule>::new();
    for declaration in held {
        let Some(owner) = incan_semantics_core::body_ir::native_nominal_module(&declaration.canonical) else {
            continue;
        };
        owners
            .entry(owner.clone())
            .or_insert_with(|| BodyIrModule::declarations_only(owner))
            .nominal_declarations
            .push(declaration);
    }
    for declaration in enums {
        let Some(owner) = incan_semantics_core::body_ir::native_nominal_module(&declaration.canonical) else {
            continue;
        };
        owners
            .entry(owner.clone())
            .or_insert_with(|| BodyIrModule::declarations_only(owner))
            .enum_declarations
            .push(declaration);
    }
    owners.into_values().collect()
}

#[cfg(test)]
mod shared_identity_tests {
    use super::{BTreeMap, CanonicalSymbolId, SemanticSourceTargetKind, extend_shared_identities};
    use incan_semantics_core::HirSourceSpan;
    use incan_semantics_core::body_ir::{IdentityScope, SharedIdentities};
    use std::sync::Arc;

    /// One canonical model identity for a fixture map entry.
    fn identity(name: &str) -> CanonicalSymbolId {
        CanonicalSymbolId::module_declaration(
            vec!["fixture".to_owned()],
            name,
            SemanticSourceTargetKind::Model,
            HirSourceSpan::new(0, 1),
        )
    }

    /// Bodies that share one identity map keep sharing one extended map, and a map that already names every identity
    /// is kept as it is, so a repeated runtime resolution adds no private copy per body.
    #[test]
    fn shared_identity_maps_stay_shared_when_extended() -> Result<(), Box<dyn std::error::Error>> {
        let module_wide: SharedIdentities =
            IdentityScope::share(BTreeMap::from([("Owned".to_owned(), identity("Owned"))]));
        let complete: SharedIdentities =
            IdentityScope::share(BTreeMap::from([("Native".to_owned(), identity("Native"))]));
        let mut maps = vec![
            Arc::clone(&module_wide),
            Arc::clone(&module_wide),
            Arc::clone(&complete),
            IdentityScope::share(BTreeMap::from([("Other".to_owned(), identity("Other"))])),
        ];
        let native = BTreeMap::from([("Native".to_owned(), identity("Native"))]);

        extend_shared_identities(maps.iter_mut(), native);

        let [first, second, kept, other] = &maps[..] else {
            return Err("the fixture holds four maps".into());
        };
        assert!(
            Arc::ptr_eq(first, second),
            "bodies that shared one map received private copies"
        );
        assert!(first.contains_key("Owned") && first.contains_key("Native"));
        let first_native = first.get("Native").ok_or("missing first native identity")?;
        let other_native = other.get("Native").ok_or("missing other native identity")?;
        assert!(std::ptr::eq(first_native, other_native));
        let original_native = first_native.clone();
        assert!(
            Arc::ptr_eq(kept, &complete),
            "a map that already named every identity was copied"
        );
        extend_shared_identities(
            maps.iter_mut(),
            BTreeMap::from([
                ("Native".to_owned(), identity("Rebound")),
                ("Next".to_owned(), identity("Next")),
            ]),
        );
        let [first, second, kept, other] = &maps[..] else {
            return Err("the fixture holds four maps".into());
        };
        assert!(Arc::ptr_eq(first, second));
        assert_eq!(first.get("Native"), Some(&original_native));
        assert_eq!(kept.get("Native"), complete.get("Native"));
        let first_next = first.get("Next").ok_or("missing first follow-up identity")?;
        let other_next = other.get("Next").ok_or("missing other follow-up identity")?;
        assert!(std::ptr::eq(first_next, other_next));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CheckedProgram, RetainedNamespaceBody, RuntimeDependencyContext, canonical_lowering_inputs,
        retain_linked_loaf_declarations, return_retained_namespaces,
    };
    use incan_frontend::checker_records::GraphBodyRecords;
    use incan_semantics_core::body_ir::{BodyIrModule, LoafCallable};
    use incan_semantics_core::{CanonicalSymbolId, CompilerNodeId, HirSourceSpan, IncanType, SemanticSourceTargetKind};

    /// Create distinct declaration markers to test callable order without needing executable bodies.
    fn catalog_fixture(module: &str, names: &[&str]) -> BodyIrModule {
        let mut body = BodyIrModule::declarations_only(module.into());
        body.loaf_callables = names
            .iter()
            .map(|name| LoafCallable {
                canonical: CanonicalSymbolId::module_declaration(
                    vec![module.into()],
                    *name,
                    SemanticSourceTargetKind::Function,
                    HirSourceSpan::new(0, 1),
                ),
                item: (*name).into(),
                parameters: Vec::new(),
                return_type: IncanType::Unknown,
                type_parameters: Vec::new(),
                native_type_arguments: Vec::new(),
                native_callable_parameters: Vec::new(),
                parameter_defaults: Vec::new(),
                declaration_frame: None,
            })
            .collect();
        body
    }

    /// A runtime retry may prepend new dependencies, but cannot change authored callable order or ownership.
    #[test]
    fn callable_catalog_tracks_original_authored_ranges_across_retries() {
        let mut modules = [
            catalog_fixture("loaded", &["dependency"]),
            catalog_fixture("helper", &["first", "second"]),
            catalog_fixture("main", &["entry"]),
        ];
        let (initial, first_offset) = retain_linked_loaf_declarations(&mut modules, 1, 1);
        assert_eq!(first_offset, 1);
        assert!(modules.iter().all(|module| module.loaf_callables.is_empty()));
        modules[2].loaf_callables = initial;
        modules[0] = catalog_fixture("loaded", &["runtime-one", "runtime-two"]);
        let (retried, previous_offset) = retain_linked_loaf_declarations(&mut modules, 1, 2);
        let start = first_offset + previous_offset;
        assert_eq!(start, 3);
        assert_eq!(
            retried[start..start + 3]
                .iter()
                .map(|value| value.item.as_str())
                .collect::<Vec<_>>(),
            ["first", "second", "entry"]
        );
    }

    /// An empty retained namespace cannot consume the skipped callables of an intervening namespace.
    #[test]
    fn empty_retained_namespace_does_not_shift_the_next_callable_range() {
        let mut modules = vec![
            catalog_fixture("dependency", &["linked"]),
            catalog_fixture("uncached", &["discarded"]),
            catalog_fixture("empty", &[]),
            catalog_fixture("cached", &["first", "second"]),
            catalog_fixture("main", &["entry"]),
        ];
        let (callables, start) = retain_linked_loaf_declarations(&mut modules, 1, 1);
        modules[4].loaf_callables = callables;
        let mut program = CheckedProgram {
            signature_documentation: None,
            native_documentation: Default::default(),
            body_evaluations: 0,
            rebound_calls: Default::default(),
            retained_namespaces: vec![
                RetainedNamespaceBody {
                    source: "src/empty.incn".into(),
                    offset: 1,
                    scopes: Vec::new(),
                    callables: 1..1,
                    entry_union_count: None,
                    rust_layouts: Default::default(),
                },
                RetainedNamespaceBody {
                    source: "src/cached.incn".into(),
                    offset: 2,
                    scopes: Vec::new(),
                    callables: 1..3,
                    entry_union_count: None,
                    rust_layouts: Default::default(),
                },
            ],
            namespace_planning: Default::default(),
            deferred_namespaces: Default::default(),
            authored_callable_start: Some(start),
            modules,
            entry: 4,
            own: 1,
            dependency_modules: 1,
            dependencies: RuntimeDependencyContext {
                loaves: Default::default(),
                requested: Default::default(),
                origins: Default::default(),
                checked_local: Default::default(),
                package_versions: Default::default(),
                diagnostics: Default::default(),
                layout_admissions: Default::default(),
                checked_callables: Default::default(),
                package: String::new(),
                owns_package: false,
                layout_modules: Vec::new(),
            },
            cacheable_bodies: Vec::new(),
            member_owners: Default::default(),
            sources: Vec::new(),
            files: Vec::new(),
            captured_source_paths: Default::default(),
            authored_declaration_sources: Default::default(),
            reached_loaves: Default::default(),
            manifest: None,
            graph: None,
            tests: Vec::new(),
            capabilities: Vec::new(),
        };
        return_retained_namespaces(&mut program, &GraphBodyRecords::default());
        assert!(program.modules[2].loaf_callables.is_empty());
        let kept: Vec<_> = program.modules[3]
            .loaf_callables
            .iter()
            .map(|value| value.item.as_str())
            .collect();
        assert_eq!(kept, ["first", "second"]);
    }

    /// Callable and namespace products may repeat one witness, but may not disagree about an owner.
    #[test]
    fn lowering_witnesses_are_unique_by_owner() -> Result<(), Box<dyn std::error::Error>> {
        let value = CompilerNodeId::declaration_span("main", 0, 12);
        let other = CompilerNodeId::declaration_span("main", 14, 30);
        let inputs = vec![
            (value.clone(), "body:a".to_owned()),
            (other.clone(), "body:b".to_owned()),
            (value.clone(), "body:a".to_owned()),
        ];
        assert_eq!(
            canonical_lowering_inputs(inputs)?,
            vec![(value.clone(), "body:a".to_owned()), (other, "body:b".to_owned())]
        );
        assert_eq!(
            canonical_lowering_inputs(vec![(value.clone(), "body:a".to_owned()), (value, "body:b".to_owned())]),
            Err("conflicting lowering witnesses for Body IR owner main#decl.0..12".to_owned())
        );
        Ok(())
    }
}
