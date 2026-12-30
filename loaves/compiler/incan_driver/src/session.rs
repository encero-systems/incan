//! The compilation session: one per unit, owning the unit's description, the compiled Loaves it imports from, and
//! the analysis every stage after parsing consumes (DD-0007).
//!
//! A session is opened once from the unit description Oven supplies (DD-0008) and reused by every stage, so the
//! Loaves, the vocabulary they bring and the active features are decided once per unit.

use incan_loaf_names::artifact_stem;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use incan_lang::lang::standard_packages::{StandardPackageNamespacePolicy, standard_package_namespace_policy};
use incan_lang::lang::stdlib;

use crate::diagnostics::{CliDiagnostic, CliDiagnosticFailure};
use crate::error::{CliError, CliResult};
use crate::modules::SourceModuleImports;
pub use crate::typecheck::receiver_inheritance::ReceiverSelection;
use crate::typecheck::receiver_inheritance::{ReceiverDeclaration, SourceReceivers, has_extension};
use crate::typecheck::{TypecheckedModules, typecheck_modules};
use crate::unit::{ProgramEntryCheck, UnitDescription};
use incan_frontend::ast::{Program, Span};
use incan_frontend::checker_records::{GraphBodyRecords, GraphNamespaceRecord, NamespaceReceiverDemand};
use incan_frontend::contract_metadata::{
    CanonicalModelBundle, materialize_contract_models, read_project_model_bundles,
};
use incan_frontend::hir::build_semantic_module_snapshot_v0;
use incan_frontend::loaf_index::{LIBRARY_MANIFEST_EXTENSION, LoafIndex};
use incan_frontend::parsed_module::ParsedModule;
use incan_frontend::testing_markers::{TestingMarkerSemantics, testing_marker_semantics_from_manifest};
use incan_frontend::typechecker::{TypeCheckInfo, TypeChecker};
use incan_frontend::{diagnostics, lexer, parser, vocab_desugar_pass};

#[cfg(test)]
mod program_entry_tests;
#[cfg(test)]
mod static_storage_tests;

mod namespace_bodies;
pub use namespace_bodies::DeferredNamespace;
pub(crate) use namespace_bodies::RetainedNamespace;
use namespace_bodies::{NamespaceBodies, NamespaceBody};

/// Checked products produced by one [`CompilationSession`] analysis pass: each module's checked facts, which Body IR
/// lowers from, and its portable semantic snapshot, which tooling reads.
#[derive(Debug, Clone)]
pub struct CompilationAnalysis {
    pub(crate) imports: Arc<SourceModuleImports>,
    source_receivers: Vec<Option<Arc<SourceReceivers>>>,
    pub(crate) callable_inputs: crate::body_ir::CallableInputChecks,
    pub(crate) stored_callable_contracts: incan_frontend::typechecker::StoredCallableContracts,
    type_infos: Vec<Arc<TypeCheckInfo>>,
    type_info_by_path: BTreeMap<PathBuf, usize>,
    type_info_by_module_path: BTreeMap<Vec<String>, usize>,
    semantic_snapshots_by_path: BTreeMap<PathBuf, incan_semantics_core::SemanticModuleSnapshot>,
    namespace_bodies: NamespaceBodies,
    pub(crate) namespace_package_roots: BTreeSet<incan_semantics_core::CanonicalSymbolId>,
    lowering_namespaces: Vec<Arc<incan_frontend::checker_records::GraphNamespaceHeader>>,
    /// A bounded index into the owned header list; source keys copy once and retire with this analysis. A source has
    /// at most one header: collection keeps one module per physical file, a module is admitted by a record or by a
    /// header but never both, and admission refuses a header whose source is not the module's.
    lowering_namespace_positions: BTreeMap<String, usize>,
    /// The pass's non-fatal parser and typechecker diagnostics, already shown as they were produced; a report that
    /// exposes them takes them.
    warnings: Vec<CliDiagnostic>,
}

impl CompilationAnalysis {
    /// Take the pass's warnings for a machine-readable report, leaving none behind.
    pub fn take_warnings(&mut self) -> Vec<CliDiagnostic> {
        std::mem::take(&mut self.warnings)
    }

    /// The complete declaring compilation's settled callable storage guarantees.
    pub fn stored_callable_contracts(&self) -> &incan_frontend::typechecker::StoredCallableContracts {
        &self.stored_callable_contracts
    }

    /// Return the checked facts of one collected source file. Native compilation keeps only its outstanding
    /// source-diagnostic and call-settlement facts after it builds the module's Body IR.
    pub fn type_info_for_path(&self, path: &Path) -> Option<&TypeCheckInfo> {
        self.type_info_by_path
            .get(path)
            .map(|&index| self.type_infos[index].as_ref())
    }

    /// Return the checked facts of one compiler module identity.
    ///
    /// Identity is distinct from a source file path because the test runner may create multiple compiler modules rooted
    /// at the same file.
    pub fn type_info_for_module_path(&self, path: &[String]) -> Option<&TypeCheckInfo> {
        self.type_info_by_module_path
            .get(path)
            .map(|&index| self.type_infos[index].as_ref())
    }

    /// Return portable HIR and semantic fact snapshots keyed by source path.
    pub fn semantic_snapshots(&self) -> &BTreeMap<PathBuf, incan_semantics_core::SemanticModuleSnapshot> {
        &self.semantic_snapshots_by_path
    }

    /// Release the facts a source module's final Body IR reader consumed. The editor keeps its own analysis
    /// and never enters this boundary. Several synthetic modules sharing a path retire that path together.
    pub(crate) fn release_module_body_facts(&mut self, path: &Path) {
        if let Some(&index) = self.type_info_by_path.get(path)
            && let Some(facts) = Arc::get_mut(&mut self.type_infos[index])
        {
            facts.release_body_ir_facts();
        }
    }

    /// Release source facts after Body IR construction and checked call settlement.
    /// Namespace admission and lowering witnesses remain available to graph publication.
    pub fn release_source_check_facts(&mut self) {
        self.source_receivers = Vec::new();
        self.callable_inputs = Default::default();
        self.type_infos.clear();
        self.type_info_by_path.clear();
        self.type_info_by_module_path.clear();
    }

    /// Identify an authenticated source namespace without reading its executable frame.
    pub fn namespace_admitted(&self, path: &Path) -> bool {
        self.namespace_bodies.contains(path)
    }

    /// Identify only retained namespaces that contributed an exact external requirement to this check.
    pub fn namespaces_requiring(
        &self,
        identity: &incan_semantics_core::CanonicalSymbolId,
    ) -> impl Iterator<Item = &str> {
        self.lowering_namespaces
            .iter()
            .filter(move |header| header.current_package_roots().contains(identity))
            .map(|header| header.source.as_str())
    }

    /// Borrow the exact executable frame for a selected source when a consumer needs its body.
    pub fn namespace_body_for_path(
        &self,
        path: &Path,
    ) -> Result<Option<&incan_semantics_core::body_ir::BodyIrModule>, CliDiagnosticFailure> {
        self.namespace_bodies.open(path)
    }

    /// Return the independently authenticated preparation reader of an admitted source namespace.
    pub fn namespace_planning(
        &self,
        path: &Path,
    ) -> Option<&Arc<dyn incan_frontend::checker_records::NamespacePlanningSource>> {
        self.namespace_bodies.planning(path)
    }

    /// Supply the selected payloads to the Body IR consumers and transfer the request's owners if requested.
    pub(crate) fn read_admitted_namespace_bodies(
        &self,
        modules: &[ParsedModule],
    ) -> Result<Vec<Option<RetainedNamespace>>, CliDiagnosticFailure> {
        self.namespace_bodies.read_admitted_namespace_bodies(modules)
    }

    /// Release the selected body handles after transferring the executable payloads to native preparation.
    pub(crate) fn release_namespace_bodies(&mut self) {
        self.namespace_bodies.entries.clear();
    }

    /// Transfer the source declarations to native preparation without opening their selected executables.
    pub(crate) fn take_namespace_planning_modules(
        &mut self,
        modules: &[ParsedModule],
    ) -> Result<Vec<Option<RetainedNamespace>>, CliDiagnosticFailure> {
        // Cold compilation already owns its checked modules. Only a selected companion can need these bindings.
        if !self.namespace_bodies.has_planning() {
            return self.namespace_bodies.take_planning_modules(modules, &HashSet::new());
        }
        let selected = modules
            .iter()
            .filter(|module| !self.namespace_bodies.contains(&module.file_path))
            .filter_map(|module| self.type_info_by_path.get(&module.file_path))
            .flat_map(|&index| self.type_infos[index].native_declaration_selections())
            .chain(self.callable_inputs.targets())
            .filter(|identity| {
                use incan_semantics_core::{SemanticSourceTargetKind as Kind, SymbolOrigin};
                matches!(identity.origin, SymbolOrigin::Module(_) | SymbolOrigin::Package { .. })
                    && !matches!(
                        identity.kind,
                        Kind::Local | Kind::Parameter | Kind::Receiver | Kind::GenericBinder
                    )
            })
            .collect();
        self.namespace_bodies.take_planning_modules(modules, &selected)
    }

    /// Project the inheritance demands the native request adds to its ordinary Loaf declaration roots.
    pub fn receiver_selection(
        &self,
        modules: &[ParsedModule],
        package: Option<&str>,
    ) -> Result<ReceiverSelection, CliDiagnosticFailure> {
        ReceiverSelection::collect(
            modules,
            &self.source_receivers,
            |index, demand| self.namespace_bodies.declarations(&modules[index].file_path, demand),
            package,
        )
    }

    /// Validate inherited receiver arguments in the same authenticated selection the request passes to lowering.
    /// Validation is the last reader of the source receiver facts, so it takes their ownership from the analysis.
    pub fn validate_receiver_inheritance(
        &mut self,
        selection: &ReceiverSelection,
        modules: &[ParsedModule],
        published: &[incan_semantics_core::body_ir::BodyIrModule],
        package: Option<&str>,
    ) -> Result<(), CliDiagnosticFailure> {
        let source_receivers = std::mem::take(&mut self.source_receivers);
        selection.validate(
            modules,
            &source_receivers,
            |index, demand| self.namespace_bodies.declarations(&modules[index].file_path, demand),
            |index| {
                let source = &modules[index].file_path;
                let Some(planning) = self.namespace_planning(source) else {
                    return Ok(None);
                };
                planning
                    .read_preparation()
                    .map(|facts| Some(facts.receiver_calls.as_slice()))
                    .map_err(|why| namespace_body_refusal(format!("graph namespace {}: {why}", source.display())))
            },
            published,
            package,
        )
    }

    /// Return lowering witnesses from the selected namespace headers.
    pub fn namespace_lowering_inputs(&self) -> impl Iterator<Item = &(incan_semantics_core::CompilerNodeId, String)> {
        self.lowering_namespaces
            .iter()
            .flat_map(|header| header.lowering_inputs.iter())
    }

    /// Lend the already admitted namespace header so a demanded projection retains its source facts and receipts.
    pub fn lowering_namespace_header(
        &self,
        source: &str,
    ) -> Option<&Arc<incan_frontend::checker_records::GraphNamespaceHeader>> {
        self.lowering_namespace_positions
            .get(source)
            .and_then(|index| self.lowering_namespaces.get(*index))
    }

    /// Return the already admitted checked declaration interface for one restored source.
    pub fn lowering_namespace_interface(
        &self,
        source: &str,
    ) -> Option<&dyn incan_frontend::checker_records::GraphNamespaceInterface> {
        self.lowering_namespace_positions
            .get(source)
            .and_then(|index| self.lowering_namespaces.get(*index))
            .map(|header| header.interface.as_ref())
    }
}

/// The frozen Rust record sets supplied by the selected toolchain.
#[derive(Debug, Clone, Default)]
pub struct RustFactsSetup {
    /// The installed record sets, in lookup order.
    pub caches: Vec<PathBuf>,
    /// The local Rust declarations resolved in the same rustc session as the Incan compilation.
    pub local_headers: Option<Arc<incan_frontend::rust_abi_cache::RustAbiCache>>,
}

/// Fallback scalar products for a module that enters ordinary checking after namespace selection.
pub trait CallableBodySource: std::fmt::Debug + Send + Sync {
    /// Select products against this module's current source and declaration identities.
    fn select(&self, module: &ParsedModule) -> Option<incan_frontend::declaration_interface::ValidatedCallableBodies>;
}

impl CallableBodySource for BTreeMap<PathBuf, incan_frontend::declaration_interface::ValidatedCallableBodies> {
    fn select(&self, module: &ParsedModule) -> Option<incan_frontend::declaration_interface::ValidatedCallableBodies> {
        self.get(&module.file_path).cloned()
    }
}

/// Shared source-analysis context for the pinned driver, the compiler's commands and the language server.
///
/// The session owns the unit-level inputs that affect parsing and checking, so no stage re-derives the Loaves,
/// vocabulary or checked contract metadata.
#[derive(Debug, Clone)]
pub struct CompilationSession {
    /// Where Rust facts no ABI cache holds come from, when the compiler can read them.
    /// Whether this session checks source metadata without native verification or worker expansion.
    checked_metadata: bool,
    /// Whether this check requested its entry module's authored token stream.
    retain_document_tokens: bool,
    /// The module whose authored token stream is retained instead of the entry module's, as an editor opened it.
    document_module: Option<PathBuf>,
    /// Native vocabulary workers and pure responses shared across cloned sessions.
    pub(crate) vocab_runtime: Arc<Mutex<vocab_desugar_pass::NativeDesugarerRuntime>>,
    /// Node-local expansion failures retained while the rest of each module undergoes ordinary checking.
    desugar_diagnostics: Arc<Mutex<BTreeMap<PathBuf, Vec<diagnostics::CompileError>>>>,
    /// The unit as Oven describes it.
    unit: UnitDescription,
    /// Logical paths whose current module texts came from this session's private capture.
    captured_source_paths: Arc<Mutex<BTreeSet<String>>>,
    /// Native-only accepted scalar body products; checking and graph sessions leave this inventory empty.
    callable_body_reuse: Arc<dyn CallableBodySource>,
    /// Graph-selected checker values remain a separate identity-keyed transport and never enter scalar callable-body
    /// products or the compilation-unit description.
    graph_body_records: Arc<GraphBodyRecords>,
    /// The unit's source root, copied from its description.
    pub source_root: PathBuf,
    /// The compiled Loaves the program imports from: its dependencies and the standard packages.
    loaves: Arc<LoafIndex>,
    /// The standard package the program is, when it is one; its `std.*` roots are its own modules.
    own_standard_package: Option<&'static StandardPackageNamespacePolicy>,
    /// Active root-package features used to project compilation-unit `when feature(...)` declarations.
    pub active_features: BTreeSet<String>,
    /// Declared root-package features used for source diagnostics before projection.
    pub declared_features: BTreeSet<String>,
    /// Vocabulary keywords the imported Loaves register, which the parser activates.
    pub library_imported_vocab: parser::ImportedLibraryVocab,
    /// DSL surfaces the imported Loaves register, which the parser activates.
    pub library_imported_dsl_surfaces: parser::ImportedLibraryDslSurfaces,
    /// The project's contract model bundles, read when the session opens.
    pub contract_model_bundles: Vec<CanonicalModelBundle>,
}

impl CompilationSession {
    /// Open the session for one described unit, reading every Loaf it reaches from its artifact directory.
    ///
    /// Every Loaf is compiled before its consumer is checked (DD-0005), so a Loaf without an artifact refuses here.
    pub fn new(unit: &UnitDescription) -> CliResult<Self> {
        Self::open(unit, false)
    }

    /// Open a native program session with admitted inventories and first-use manifest demand. No previous source
    /// footprint supplies negative lookup facts. A native producer may separately install explicit scalar-body
    /// products after parsing and vocabulary expansion have established their current source provenance.
    pub fn for_native_program(unit: &UnitDescription) -> CliResult<Self> {
        Self::open(unit, false)
    }

    /// Open a parsing-only session for formatting without preparing native dependencies or checked model bundles.
    ///
    /// Available Loaf manifests use the ordinary admitted inventories and canonical demands, including every global
    /// vocabulary contributor. Missing manifests supply no vocabulary; syntax that needs them must refuse at parsing
    /// rather than inventing a source-based replacement.
    /// Checking and compilation must use [`Self::new`], which requires every reached artifact.
    pub fn for_formatting(unit: &UnitDescription) -> CliResult<Self> {
        Self::open(unit, true)
    }

    /// Initialize the shared parser context from available Loaf manifests.
    ///
    /// Formatting may omit absent manifests, and unattended preparation may retain an untrusted Loaf description
    /// without its compiled artifacts. A retained checked manifest may still describe inert vocabulary syntax; worker
    /// admission and semantic imports remain separately gated.
    fn open(unit: &UnitDescription, formatting: bool) -> CliResult<Self> {
        let _invocation = tracing::trace_span!(target: "incan::invocation", "incan_driver::open_session", input = %unit.source.display()).entered();
        let mut deferred = Vec::new();
        for loaf in &unit.loaves {
            let key = if loaf.standard { &loaf.name } else { &loaf.key };
            let manifest = loaf
                .dir
                .join(format!("{}.{LIBRARY_MANIFEST_EXTENSION}", artifact_stem(&loaf.name)));
            if (formatting || unit.not_prepared_loaves.contains(&loaf.name))
                && !manifest
                    .try_exists()
                    .map_err(|error| CliError::failure(format!("{}: {error}", manifest.display())))?
            {
                continue;
            }
            deferred.push((key.clone(), loaf.name.clone(), loaf.dir.clone(), loaf.standard));
        }
        let mut loaves = LoafIndex::deferred(deferred).map_err(|error| CliError::failure(error.to_string()))?;
        loaves.bind_native_loaves(
            unit.externs
                .iter()
                .map(|binding| (binding.name.as_str(), binding.path.as_path())),
        );
        loaves.bind_admitted_copies(
            unit.loaves
                .iter()
                .filter(|loaf| loaf.admitted_copy && !loaf.standard)
                .map(|loaf| loaf.key.as_str()),
        );
        // A linkage key selects the artifact. Only the requesting package can supply its private entry.
        loaves.bind_program_entry_library(unit.library_entry_module(&unit.source).map(|_| unit.package.as_str()));
        let loaves = Arc::new(loaves);
        // Prelude names are resolved through the declared owner's named namespace and declaration records.
        // Source-selected conversion and entry contracts perform their own authenticated demands.
        let library_imported_vocab = loaves.imported_vocab();
        let library_imported_dsl_surfaces = loaves.imported_dsl_surfaces();
        loaves
            .validate_demands()
            .map_err(|error| CliError::failure(error.to_string()))?;
        let contract_model_bundles = if formatting {
            Vec::new()
        } else {
            read_project_model_bundles(&unit.project_root, &unit.contract_models)
                .map_err(|error| CliError::failure(error.to_string()))?
        };
        Ok(Self {
            checked_metadata: false,
            retain_document_tokens: false,
            document_module: None,
            vocab_runtime: Arc::default(),
            desugar_diagnostics: Arc::default(),
            source_root: unit.source_root.clone(),
            library_imported_vocab,
            library_imported_dsl_surfaces,
            loaves,
            own_standard_package: standard_package_namespace_policy(&unit.package),
            active_features: unit.active_features.clone(),
            declared_features: unit.declared_features.clone(),
            contract_model_bundles,
            unit: unit.clone(),
            captured_source_paths: Arc::default(),
            callable_body_reuse: Arc::new(BTreeMap::new()),
            graph_body_records: Arc::default(),
        })
    }

    /// Open the shared source checker with admitted Rust ABI caches and opaque worker-owned syntax.
    ///
    /// Source metadata keeps checked C declarations without probing their native headers and layouts. Local Rust crates
    /// Oven found no admitted facts for are marked, so the checker refuses their imported items.
    pub fn for_checked_metadata(unit: &UnitDescription, rust: &RustFactsSetup) -> CliResult<Self> {
        let mut session = Self::new(unit)?.with_rust_facts(rust)?;
        session.checked_metadata = true;
        let loaves = Arc::make_mut(&mut session.loaves);
        for unadmitted in &unit.unadmitted_rust {
            loaves.mark_unadmitted_rust(unadmitted.clone());
        }
        Ok(session)
    }

    /// The unit as Oven describes it.
    pub fn unit(&self) -> &UnitDescription {
        &self.unit
    }

    /// Record which reader supplied the current module text. A later generated-source overlay supersedes a
    /// captured reading of the same path.
    pub(crate) fn record_source_origin(&self, path: &str, captured: bool) -> CliResult<()> {
        let mut paths = self
            .captured_source_paths
            .lock()
            .map_err(|_| CliError::failure("captured source paths are poisoned"))?;
        if captured {
            paths.insert(path.to_owned());
        } else {
            paths.remove(path);
        }
        Ok(())
    }

    /// Publish the vocabulary reply references of a completed collection of this unit's own entry, whose selected
    /// module set is `modules`. This is the project's publication boundary for vocabulary replies: the unit's
    /// references are replaced, the evidence projection is written once, and replies no published reference names any
    /// more are retired. A collection of another entry, or a session that runs no desugarer, publishes nothing. Reply
    /// persistence never changes compilation: a publication whose index cannot be written keeps the previous
    /// references, and every failure is traced.
    pub(crate) fn publish_vocabulary_replies(&self, entry: &Path, modules: &[ParsedModule]) {
        // A native attempt collects from the canonical spelling of the unit's source.
        let source = &self.unit.source;
        let own_entry =
            entry == source.as_path() || incan_loaf_names::physical(source).is_ok_and(|source| source == entry);
        if self.checked_metadata || !own_entry {
            return;
        }
        let Ok(mut runtime) = self.vocab_runtime.lock() else {
            return;
        };
        let modules = modules.iter().map(|module| module.file_path.as_path());
        if let Err(error) = runtime.publish(self.unit.kind.as_str(), &self.unit.source, modules) {
            incan_frontend::trace_flags::emit(
                incan_frontend::trace_flags::Category::VocabRuntime,
                &format!(
                    "oven: cannot publish the vocabulary replies of {} unit {}: {error}",
                    self.unit.kind.as_str(),
                    self.unit.source.display()
                ),
            );
        }
    }

    /// Move the capture provenance to the checked program so native compilation can select those exact texts.
    pub fn take_captured_source_paths(&self) -> CliResult<BTreeSet<String>> {
        let mut paths = self
            .captured_source_paths
            .lock()
            .map_err(|_| CliError::failure("captured source paths are poisoned"))?;
        Ok(std::mem::take(&mut *paths))
    }

    /// Install products selected against this session's exact parsed inputs. General analysis and inspection do not
    /// call this method; the frontend validates each selection again before skipping accepted scalar bodies.
    pub fn set_callable_body_reuse(
        &mut self,
        products: BTreeMap<PathBuf, incan_frontend::declaration_interface::ValidatedCallableBodies>,
    ) {
        self.set_callable_body_source(Arc::new(products));
    }

    /// Select private scalar products on demand for modules whose complete graph namespaces were unavailable.
    pub fn set_callable_body_source(&mut self, source: Arc<dyn CallableBodySource>) {
        self.callable_body_reuse = source;
    }

    /// Install graph-admitted checker values for the record-scoped body boundary of this session's module checks.
    pub fn set_graph_body_records(&mut self, records: GraphBodyRecords) {
        self.graph_body_records = Arc::new(records);
    }

    /// Give the checking attempt access to this invocation's native lookup evidence, including work saved on retry.
    pub fn capture_rust_lookup_witnesses(&mut self, capture: &incan_frontend::loaf_index::RustLookupCapture) {
        Arc::make_mut(&mut self.loaves).capture_rust_lookup_witnesses(capture);
    }

    /// The compiled Loaves the program imports from.
    pub fn loaves(&self) -> &Arc<LoafIndex> {
        &self.loaves
    }

    /// Admit the selected toolchain's frozen record sets into the same index used for request-selected Rust facts.
    pub fn with_rust_facts(mut self, setup: &RustFactsSetup) -> CliResult<Self> {
        if let Some(headers) = &setup.local_headers {
            self.admit_local_rust_headers(Arc::clone(headers));
        }
        for cache in &setup.caches {
            Arc::make_mut(&mut self.loaves)
                .admit_rust_abi_cache(cache)
                .map_err(|error| CliError::failure(error.to_string()))?;
        }
        let loaves = Arc::make_mut(&mut self.loaves);
        loaves.declare_rust_crates(self.unit.rust_crates.iter().cloned());
        loaves.bind_rust_crates(
            self.unit
                .externs
                .iter()
                .map(|native| (native.name.as_str(), native.path.as_path())),
        );
        Ok(self)
    }

    /// Admit the local Rust projection to an already collected mixed unit before its body check.
    pub fn admit_local_rust_headers(&mut self, headers: Arc<incan_frontend::rust_abi_cache::RustAbiCache>) {
        Arc::make_mut(&mut self.loaves).add_rust_abi_cache(headers);
    }

    /// Bind the record set selected for checking the Rust paths imported by these modules.
    pub fn resolve_rust_facts(&mut self, modules: &[ParsedModule]) -> CliResult<()> {
        self.resolve_rust_facts_for(&imported_rust_paths(modules))
    }

    /// Bind the graph's bounded record set after the frozen sets and Loaf facts. Metadata without an admitted set
    /// diagnoses unavailable imports at their source sites. Read failures in a selected set refuse the request.
    pub(crate) fn resolve_rust_facts_for(&mut self, paths: &BTreeSet<String>) -> CliResult<()> {
        let _invocation = tracing::trace_span!(
            target: "incan::invocation",
            "incan_driver::resolve_rust_facts"
        )
        .entered();
        if let Some(selected) = &self.unit.graph_rust_demand {
            let uncovered = self.uncovered_rust_paths(paths)?;
            let decoded =
                LoafIndex::read_rust_abi_cache(selected).map_err(|error| CliError::failure(error.to_string()))?;
            Arc::make_mut(&mut self.loaves).add_rust_fact_cache(&uncovered, decoded);
            return Ok(());
        }
        if self.checked_metadata {
            let uncovered = self.uncovered_rust_paths(paths)?;
            let loaves = Arc::make_mut(&mut self.loaves);
            for crate_name in uncovered.iter().filter_map(|path| path.split("::").next()) {
                if loaves.unadmitted_rust(crate_name).is_none() {
                    loaves.mark_unadmitted_rust(incan_frontend::unadmitted_rust::UnadmittedRustCrate::missing(
                        crate_name,
                    ));
                }
            }
        }
        Ok(())
    }

    /// The paths of `paths`, and of stale shipped caches, that no Loaf or ABI cache holds, once every cache read held.
    pub fn uncovered_rust_paths(&self, paths: &BTreeSet<String>) -> CliResult<BTreeSet<String>> {
        let uncovered = paths
            .iter()
            .cloned()
            .chain(self.loaves.stale_shipped_rust_paths())
            .filter(|path| self.loaves.rust_abi_item(path).is_none())
            .collect::<BTreeSet<_>>();
        self.loaves
            .validate_demands()
            .map_err(|error| CliError::failure(error.to_string()))?;
        Ok(uncovered)
    }

    /// The standard package the program is, when it is one.
    pub fn own_standard_package(&self) -> Option<&'static StandardPackageNamespacePolicy> {
        self.own_standard_package
    }

    /// Analyze one collected module graph exactly once: no command re-runs checking to derive its own facts.
    pub fn analyze_modules(&self, modules: &[ParsedModule]) -> Result<CompilationAnalysis, CliDiagnosticFailure> {
        self.analyze_unit(modules, None, &mut |_, _| {})
    }

    /// Analyze one unit's module graph exactly once. A library unit passes its `package`, the package identity of every
    /// declaration it checks, and `visit` sees each module's checker so its publication reads the same pass.
    pub fn analyze_unit(
        &self,
        modules: &[ParsedModule],
        package: Option<&str>,
        visit: &mut dyn FnMut(&ParsedModule, &TypeChecker),
    ) -> Result<CompilationAnalysis, CliDiagnosticFailure> {
        let imports = Arc::new(SourceModuleImports::new(modules, self.own_standard_package()));
        self.analyze_unit_with_imports(modules, package, imports, true, &mut |module, checker, _| {
            visit(module, checker)
        })
    }

    /// Analyze the same collected modules and source import graph used by record publication and Body IR.
    /// Only codegraph consumers require a projection of the checked facts into semantic snapshots.
    pub fn analyze_unit_with_imports(
        &self,
        modules: &[ParsedModule],
        package: Option<&str>,
        imports: Arc<SourceModuleImports>,
        collect_semantic_snapshots: bool,
        visit: &mut dyn FnMut(
            &ParsedModule,
            &TypeChecker,
            Option<&incan_frontend::typechecker::ModuleDependencyInterface>,
        ),
    ) -> Result<CompilationAnalysis, CliDiagnosticFailure> {
        self.analyze_unit_keeping_checks(modules, package, imports, collect_semantic_snapshots, visit)
            .map_err(|failed| failed.failure)
    }

    /// Analyze as [`Self::analyze_unit_with_imports`] does. A pass that ends with diagnostics also returns the
    /// products of every module it checked, so a caller can keep those that neither failed nor read a failed module.
    pub fn analyze_unit_keeping_checks(
        &self,
        modules: &[ParsedModule],
        package: Option<&str>,
        imports: Arc<SourceModuleImports>,
        collect_semantic_snapshots: bool,
        visit: &mut dyn FnMut(
            &ParsedModule,
            &TypeChecker,
            Option<&incan_frontend::typechecker::ModuleDependencyInterface>,
        ),
    ) -> Result<CompilationAnalysis, crate::typecheck::TypecheckFailure> {
        self.analyze_unit_keeping_checks_with_entry_contract(
            modules,
            package,
            imports,
            collect_semantic_snapshots,
            ProgramEntryCheck::Selected,
            visit,
        )
    }

    /// Analyze with a request-local process-entry contract, retaining partial products on failure as
    /// [`Self::analyze_unit_keeping_checks`] does. Only source-module checks omit process ABI validation; the policy
    /// is an argument rather than session state, so a later build still validates every selected entry. A requested
    /// program source selects its ABI even when the unit groups its declarations in a library.
    pub fn analyze_unit_keeping_checks_with_entry_contract(
        &self,
        modules: &[ParsedModule],
        package: Option<&str>,
        imports: Arc<SourceModuleImports>,
        collect_semantic_snapshots: bool,
        entry_check: ProgramEntryCheck,
        visit: &mut dyn FnMut(
            &ParsedModule,
            &TypeChecker,
            Option<&incan_frontend::typechecker::ModuleDependencyInterface>,
        ),
    ) -> Result<CompilationAnalysis, crate::typecheck::TypecheckFailure> {
        let output = if self.checked_metadata {
            crate::typecheck::TypecheckOutput::SourceMetadata
        } else {
            // A session that retains its document module's tokens checks that module with its own checker.
            let observed = self
                .retain_document_tokens
                .then(|| {
                    modules
                        .iter()
                        .position(|module| module.file_path == self.documented_module())
                })
                .flatten();
            crate::typecheck::TypecheckOutput::Full { observed }
        };
        let checked = self.typecheck_unit_keeping_checks(modules, package, &imports, visit, output, entry_check)?;
        Ok(self.analysis_from_checked(modules, imports, collect_semantic_snapshots, checked))
    }

    /// Assemble the products of the shared checker for consumers of settled source frames: of a whole pass, or of
    /// the modules a failed pass kept, with their own import graph.
    pub fn analysis_from_checked(
        &self,
        modules: &[ParsedModule],
        imports: Arc<SourceModuleImports>,
        collect_semantic_snapshots: bool,
        checked: TypecheckedModules,
    ) -> CompilationAnalysis {
        let mut lowering_namespaces = checked.lowering_namespaces;
        let mut lowering_namespace_positions = lowering_namespaces
            .iter()
            .enumerate()
            .map(|(index, header)| (header.source.clone(), index))
            .collect::<BTreeMap<_, _>>();
        let mut namespace_package_roots = checked.namespace_package_roots;
        let mut type_info_by_path = BTreeMap::new();
        let mut type_info_by_module_path = BTreeMap::new();
        let mut semantic_snapshots_by_path = BTreeMap::new();
        let mut namespace_bodies = BTreeMap::new();
        let selected = checked.namespace_bodies.into_iter().zip(checked.header_admitted);
        for (index, ((module, type_info), (namespace_body, header))) in
            modules.iter().zip(&checked.type_infos).zip(selected).enumerate()
        {
            if collect_semantic_snapshots {
                let snapshot = build_semantic_module_snapshot_v0(&module.ast, &module.path_segments, type_info);
                semantic_snapshots_by_path.insert(module.file_path.clone(), snapshot);
            }
            type_info_by_path.insert(module.file_path.clone(), index);
            type_info_by_module_path.insert(module.path_segments.clone(), index);
            if let Some(header) = header {
                namespace_bodies.insert(
                    module.file_path.clone(),
                    NamespaceBody::selected(header.source.clone(), header.planning.clone()),
                );
                namespace_package_roots.extend(header.current_package_roots().iter().cloned());
                lowering_namespace_positions.insert(header.source.clone(), lowering_namespaces.len());
                lowering_namespaces.push(header);
            } else if let Some(body) = namespace_body {
                namespace_bodies.insert(module.file_path.clone(), NamespaceBody::Ready(Arc::new(body)));
            }
        }
        CompilationAnalysis {
            imports,
            source_receivers: checked.source_receivers,
            callable_inputs: checked.callable_inputs,
            type_infos: checked.type_infos,
            stored_callable_contracts: checked.stored_callable_contracts,
            type_info_by_path,
            type_info_by_module_path,
            semantic_snapshots_by_path,
            namespace_bodies: NamespaceBodies {
                entries: namespace_bodies,
                records: Arc::clone(&self.graph_body_records),
            },
            lowering_namespaces,
            lowering_namespace_positions,
            namespace_package_roots,
            warnings: checked.warnings,
        }
    }

    /// Validate the same receiver selection as a native request, without demanding the ordinary callable roots of
    /// a check-only request. Replayed source namespaces are opened only when they own a selected fact.
    pub(crate) fn check_receiver_inheritance(
        &self,
        modules: &[ParsedModule],
        checked: &TypecheckedModules,
    ) -> Result<(), CliDiagnosticFailure> {
        if !modules.iter().any(has_extension) {
            return Ok(());
        }
        let retained = (0..modules.len())
            .map(|_| std::cell::OnceCell::new())
            .collect::<Vec<_>>();
        let namespace = |index: usize, demand: NamespaceReceiverDemand<'_>| {
            if let Some(header) = &checked.header_admitted[index] {
                if let Some(planning) = &header.planning {
                    return planning
                        .read_receiver_declaration(demand)
                        .map(|row| row.map(ReceiverDeclaration::Restored))
                        .map_err(|why| namespace_body_refusal(format!("graph namespace {}: {why}", header.source)));
                }
                retained[index]
                    .get_or_init(|| {
                        admitted_namespace_body(&self.graph_body_records, &header.source).map(|record| record.body_ir)
                    })
                    .as_ref()
                    .map(|module| Some(ReceiverDeclaration::Resident(module)))
                    .map_err(Clone::clone)
            } else {
                Ok(checked.namespace_bodies[index]
                    .as_ref()
                    .map(ReceiverDeclaration::Resident))
            }
        };
        let selection = ReceiverSelection::collect(modules, &checked.source_receivers, namespace, None)?;
        let admitted = incan_frontend::executable_resolution::resolve_loaf_declarations_for_inheritance(
            self.loaves(),
            &BTreeSet::new(),
            selection.parents(),
            &BTreeSet::new(),
            &Default::default(),
        )
        .map_err(|error| selection.unavailable(modules, error.to_string()))?;
        let receiver_calls = |index: usize| {
            let Some(header) = &checked.header_admitted[index] else {
                return Ok(None);
            };
            let Some(planning) = &header.planning else {
                return Ok(None);
            };
            planning
                .read_preparation()
                .map(|facts| Some(facts.receiver_calls.as_slice()))
                .map_err(|why| namespace_body_refusal(format!("graph namespace {}: {why}", header.source)))
        };
        selection.validate(
            modules,
            &checked.source_receivers,
            namespace,
            receiver_calls,
            &admitted.modules,
            None,
        )
    }

    /// Validate source-only checks after analysis. Only callable-input diagnostics may construct temporary Body IR;
    /// no executable output is prepared or published at this boundary.
    pub fn check_analysis_inputs(
        &self,
        modules: &[ParsedModule],
        analysis: &mut CompilationAnalysis,
    ) -> Result<(), CliDiagnosticFailure> {
        let selection = analysis.receiver_selection(modules, self.unit.source_package())?;
        let admitted = incan_frontend::executable_resolution::resolve_loaf_declarations_for_inheritance(
            self.loaves(),
            &BTreeSet::new(),
            selection.parents(),
            &BTreeSet::new(),
            &Default::default(),
        )
        .map_err(|error| selection.unavailable(modules, error.to_string()))?;
        analysis.validate_receiver_inheritance(&selection, modules, &admitted.modules, self.unit.source_package())?;
        if !analysis.callable_inputs.is_empty() {
            crate::body_ir::check_callable_inputs(modules, analysis, self)?;
        }
        Ok(())
    }

    /// Check the unit once and combine retained expansion errors with ordinary diagnostics and warnings.
    /// Both check reports and native compilation use this boundary, so delaying a node-local expansion failure never
    /// makes it disappear from one command or prevents independent statements from being checked.
    pub(crate) fn typecheck_unit(
        &self,
        modules: &[ParsedModule],
        package: Option<&str>,
        imports: &SourceModuleImports,
        visit: &mut dyn FnMut(
            &ParsedModule,
            &TypeChecker,
            Option<&incan_frontend::typechecker::ModuleDependencyInterface>,
        ),
        output: crate::typecheck::TypecheckOutput,
    ) -> Result<TypecheckedModules, CliDiagnosticFailure> {
        self.typecheck_unit_keeping_checks(modules, package, imports, visit, output, ProgramEntryCheck::Selected)
            .map_err(|failed| failed.failure)
    }

    /// Check the unit as [`Self::typecheck_unit`] does, returning the pass's products beside its diagnostics.
    fn typecheck_unit_keeping_checks(
        &self,
        modules: &[ParsedModule],
        package: Option<&str>,
        imports: &SourceModuleImports,
        visit: &mut dyn FnMut(
            &ParsedModule,
            &TypeChecker,
            Option<&incan_frontend::typechecker::ModuleDependencyInterface>,
        ),
        output: crate::typecheck::TypecheckOutput,
        entry_check: ProgramEntryCheck,
    ) -> Result<TypecheckedModules, crate::typecheck::TypecheckFailure> {
        let checked = typecheck_modules(
            modules,
            imports,
            &self.unit,
            entry_check,
            &self.loaves,
            self.own_standard_package,
            package,
            None,
            visit,
            self.callable_body_reuse.as_ref(),
            &self.graph_body_records,
            output,
        );
        let mut expansion_errors = self.expansion_failures(modules);
        match checked {
            Ok(checked) if expansion_errors.diagnostics.is_empty() => Ok(checked),
            Ok(mut checked) => {
                expansion_errors.warnings = std::mem::take(&mut checked.warnings);
                Err(crate::typecheck::TypecheckFailure {
                    failure: expansion_errors,
                    partial: Some(Box::new(checked)),
                })
            }
            Err(mut failed) => {
                failed.failure.diagnostics.append(&mut expansion_errors.diagnostics);
                Err(failed)
            }
        }
    }

    /// Project retained expansion failures with each module's original source after typechecking has continued.
    fn expansion_failures(&self, modules: &[ParsedModule]) -> CliDiagnosticFailure {
        let mut failure = CliDiagnosticFailure {
            diagnostics: Vec::new(),
            related_sources: Default::default(),
            warnings: Vec::new(),
        };
        let retained = match self.desugar_diagnostics.lock() {
            Ok(retained) => retained,
            Err(_) => {
                return CliDiagnosticFailure::single(
                    self.unit.source.to_string_lossy(),
                    "",
                    diagnostics::CompileError::new("vocabulary diagnostic owner is poisoned".into(), Span::default()),
                    diagnostics::DiagnosticPhase::Parse,
                );
            }
        };
        for module in modules {
            if let Some(errors) = retained.get(&module.file_path) {
                let mut projected =
                    CliDiagnosticFailure::in_module(module, errors.clone(), diagnostics::DiagnosticPhase::Parse);
                failure.diagnostics.append(&mut projected.diagnostics);
            }
        }
        failure
    }

    /// The test runner's marker contract, read from the standard package owning `std.testing`; `None` when no such
    /// package is indexed.
    pub fn testing_marker_semantics(&self) -> CliResult<Option<TestingMarkerSemantics>> {
        let module = [stdlib::STDLIB_ROOT.to_string(), "testing".to_string()];
        let Some(entry) = self.loaves.owner_of(&module) else {
            return Ok(None);
        };
        testing_marker_semantics_from_manifest(&entry.artifact.manifest)
            .map_err(|error| CliError::failure(error.to_string()))
    }

    /// Require `std.testing` marker semantics.
    pub fn require_testing_marker_semantics(&self) -> CliResult<TestingMarkerSemantics> {
        self.testing_marker_semantics()?.ok_or_else(|| {
            CliError::failure("std.testing marker syntax requires the compiled standard package owning std.testing")
        })
    }

    /// Retain the current parse's tokens for the document projected from the checked entry module.
    pub fn retain_document_tokens(&mut self, requested: bool) {
        self.retain_document_tokens = requested;
    }

    /// Retain the tokens of `module` for its document instead of the entry module's: an editor opened that module of a
    /// unit checked whole.
    pub fn retain_document_tokens_of(&mut self, module: PathBuf) {
        self.retain_document_tokens = true;
        self.document_module = Some(module);
    }

    /// The module whose document is projected: the named document module, else the entry module.
    fn documented_module(&self) -> &Path {
        self.document_module.as_deref().unwrap_or(&self.unit.source)
    }

    /// The one module whose lexer allocation the document projection will borrow.
    pub(crate) fn document_tokens_requested(&self, file: &Path) -> bool {
        self.retain_document_tokens && file == self.documented_module()
    }

    /// Lex and parse one source file using the project-aware vocabulary surfaces, without running desugarers or
    /// compile-time materialization passes.
    ///
    /// Always parses with the original `source` text available (RFC 081, `#1023`), so a descriptor-gated embedded
    /// fragment can claim eligible positions. The strict lexer runs first; only for source with bytes that are not
    /// ordinary token starts does this retry with the tolerant lexer and hand its lex errors to the parser, which keeps
    /// those inside a claimed fragment and reports the rest.
    pub fn parse_source_for_collection(
        &self,
        file_path: &Path,
        source: &str,
    ) -> Result<Program, Vec<diagnostics::CompileError>> {
        let file_path_display = file_path.to_string_lossy();
        self.parse_source_in_context(Some(file_path_display.as_ref()), source)
            .map(|(program, _)| program)
    }

    /// Parse syntax for formatting with the unit's vocabulary, without enforcing source-file placement rules.
    ///
    /// Formatting a standalone module must preserve public reexports even before that module is placed under `src/`.
    /// Compilation and collection retain their actual module path and its context-sensitive diagnostics.
    pub fn parse_source_for_formatting(&self, source: &str) -> Result<Program, Vec<diagnostics::CompileError>> {
        self.parse_source_in_context(None, source).map(|(program, _)| program)
    }

    /// Parse in the active vocabulary context, returning the original lexer allocation for callers that retain it.
    fn parse_source_in_context(
        &self,
        module_path: Option<&str>,
        source: &str,
    ) -> Result<(Program, Vec<lexer::Token>), Vec<diagnostics::CompileError>> {
        match lexer::lex(source) {
            Ok(tokens) => parser::parse_with_source(
                &tokens,
                module_path,
                Some(&self.library_imported_vocab),
                Some(&self.library_imported_dsl_surfaces),
                source,
            )
            .map(|program| (program, tokens)),
            Err(_) => {
                let (tokens, lex_errors) = lexer::lex_tolerant(source);
                parser::parse_with_source_and_lex_errors(
                    &tokens,
                    module_path,
                    Some(&self.library_imported_vocab),
                    Some(&self.library_imported_dsl_surfaces),
                    source,
                    lex_errors,
                )
                .map(|program| (program, tokens))
            }
        }
    }

    /// Lex, parse, vocab-desugar, and optionally materialize checked contract models for one source file.
    pub fn parse_source(
        &self,
        file_path: &Path,
        source: &str,
        materialize_models: bool,
    ) -> Result<Program, Vec<diagnostics::CompileError>> {
        let parsed = self.parse_source_unprojected(file_path, source, materialize_models)?;
        self.project_parsed_program(parsed)
    }

    /// Parse and desugar one source file while retaining inactive compile-time feature declarations for tooling.
    pub fn parse_source_unprojected(
        &self,
        file_path: &Path,
        source: &str,
        materialize_models: bool,
    ) -> Result<Program, Vec<diagnostics::CompileError>> {
        self.parse_source_with_trivia(file_path, source, materialize_models, None, None)
    }

    /// Parse and desugar authored source, retaining only the lexer products requested by native or editor projection.
    pub(crate) fn parse_source_with_trivia(
        &self,
        file_path: &Path,
        source: &str,
        materialize_models: bool,
        trivia: Option<&mut Vec<Span>>,
        document_tokens: Option<&mut Vec<lexer::Token>>,
    ) -> Result<Program, Vec<diagnostics::CompileError>> {
        let _trace = tracing::trace_span!(target: "incan::invocation", "incan_driver::parse_desugar_source", input = %file_path.display()).entered();
        let (mut ast, tokens) = if let Some(trivia) = trivia {
            let (tokens, lex_errors) = lexer::lex_with_trivia(source, trivia);
            let ast = parser::parse_with_source_and_trivia(
                &tokens,
                Some(file_path.to_string_lossy().as_ref()),
                Some(&self.library_imported_vocab),
                Some(&self.library_imported_dsl_surfaces),
                source,
                lex_errors,
                trivia,
            )?;
            (ast, tokens)
        } else {
            self.parse_source_in_context(Some(file_path.to_string_lossy().as_ref()), source)?
        };
        if let Some(document_tokens) = document_tokens {
            *document_tokens = tokens;
        }
        if self.unit.vocabulary {
            crate::vocabulary::validate_source(&ast, &self.unit, file_path)?;
        }
        {
            let mut runtime = if self.checked_metadata {
                None
            } else {
                Some(self.vocab_runtime.lock().map_err(|_| {
                    vec![diagnostics::CompileError::new(
                        "vocabulary runtime owner is poisoned".to_string(),
                        Span::default(),
                    )]
                })?)
            };
            let expansion = if let Some(runtime) = runtime.as_deref_mut() {
                runtime.configure(
                    self.unit.vocab_admissions.clone(),
                    self.unit.project_root.clone(),
                    self.unit.vocab_policy.clone(),
                    self.unit.covered_by.clone(),
                );
                vocab_desugar_pass::desugar_program_vocab_blocks_with_runtime(
                    &mut ast,
                    Some(file_path.to_string_lossy().as_ref()),
                    &self.loaves,
                    runtime,
                )
            } else {
                vocab_desugar_pass::retain_unexpanded_vocab_blocks(&mut ast, &self.loaves)
            };
            let mut retained = self.desugar_diagnostics.lock().map_err(|_| {
                vec![diagnostics::CompileError::new(
                    "vocabulary diagnostic owner is poisoned".into(),
                    Span::default(),
                )]
            })?;
            retained.insert(file_path.to_path_buf(), expansion.err().unwrap_or_default());
        }
        if materialize_models && let Err(error) = materialize_contract_models(&mut ast, &self.contract_model_bundles) {
            return Err(vec![diagnostics::CompileError::new(
                format!("Invalid checked contract metadata: {error}"),
                Span::default(),
            )]);
        }
        Ok(ast)
    }

    /// Validate and project one already-parsed source program through this session's active package features.
    pub fn project_parsed_program(&self, parsed: Program) -> Result<Program, Vec<diagnostics::CompileError>> {
        self.validate_parsed_program_features(&parsed)?;
        Ok(parsed.projected_for_features(&self.active_features))
    }

    /// Validate compile-time feature names while retaining the complete unprojected source program.
    pub fn validate_parsed_program_features(&self, parsed: &Program) -> Result<(), Vec<diagnostics::CompileError>> {
        let mut feature_errors = Vec::new();
        for declaration in &parsed.declarations {
            self.validate_declaration_feature_requirements(declaration, &mut feature_errors);
        }
        if !feature_errors.is_empty() {
            return Err(feature_errors);
        }
        Ok(())
    }

    /// Validate one declaration and any inline-test declarations nested inside it against the package feature graph.
    fn validate_declaration_feature_requirements(
        &self,
        declaration: &incan_frontend::ast::Spanned<incan_frontend::ast::Declaration>,
        errors: &mut Vec<diagnostics::CompileError>,
    ) {
        for feature in &declaration.required_features {
            if !self.declared_features.contains(feature) {
                errors.push(diagnostics::CompileError::new(
                    format!("Unknown package feature `{feature}` in compile-time condition"),
                    declaration.span,
                ));
            }
        }
        if let incan_frontend::ast::Declaration::TestModule(module) = &declaration.node {
            for nested in &module.body {
                self.validate_declaration_feature_requirements(nested, errors);
            }
        }
    }
}

/// Open exactly the graph frame authorized by an already admitted namespace header.
fn admitted_namespace_body(
    records: &GraphBodyRecords,
    source: &str,
) -> Result<GraphNamespaceRecord, CliDiagnosticFailure> {
    records
        .namespace(source)
        .map_err(|error| namespace_body_refusal(format!("graph namespace `{source}` refused: {error:?}")))?
        .ok_or_else(|| {
            namespace_body_refusal(format!(
                "graph namespace `{source}` was admitted by its header but has no frame"
            ))
        })
}

/// Render a failed namespace read as a tooling error rather than a source refusal.
fn namespace_body_refusal(message: String) -> CliDiagnosticFailure {
    CliDiagnosticFailure::single(
        "",
        "",
        diagnostics::CompileError::new(message, Span::default()),
        diagnostics::DiagnosticPhase::Tooling,
    )
}

/// The Rust paths a unit imports directly or names through `@rust.derive`.
pub fn imported_rust_paths(modules: &[ParsedModule]) -> BTreeSet<String> {
    use incan_frontend::ast::{Declaration, DecoratorArg, Expr, ImportKind, Literal};
    let mut paths = BTreeSet::new();
    for module in modules {
        for declaration in &module.ast.declarations {
            let decorators = match &declaration.node {
                Declaration::Model(value) => value.decorators.as_slice(),
                Declaration::Class(value) => value.decorators.as_slice(),
                Declaration::Newtype(value) => value.decorators.as_slice(),
                Declaration::Enum(value) => value.decorators.as_slice(),
                Declaration::Trait(value) => value.decorators.as_slice(),
                _ => &[],
            };
            for decorator in decorators {
                if decorator.node.path.segments != ["rust", "derive"] {
                    continue;
                }
                for argument in &decorator.node.args {
                    if let DecoratorArg::Positional(expression) = argument
                        && let Expr::Literal(Literal::String(path)) = &expression.node
                        && path.contains("::")
                    {
                        paths.insert(path.clone());
                    }
                }
            }
            let Declaration::Import(import) = &declaration.node else {
                continue;
            };
            match &import.kind {
                ImportKind::RustCrate { crate_name, path, .. } => {
                    let segments = std::iter::once(crate_name.clone()).chain(path.iter().cloned());
                    paths.insert(segments.collect::<Vec<_>>().join("::"));
                }
                ImportKind::RustFrom {
                    crate_name,
                    path,
                    items,
                    ..
                } => {
                    for item in items {
                        let segments = std::iter::once(crate_name.clone())
                            .chain(path.iter().cloned())
                            .chain(std::iter::once(item.name.clone()));
                        paths.insert(segments.collect::<Vec<_>>().join("::"));
                    }
                }
                _ => {}
            }
        }
    }
    paths
}
