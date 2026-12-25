//! Bootstrap publication of compiler-produced checker records for Oven's ranked graph.
//!
//! The Incan codec owns validation and bytes. This adapter only collects field primitives at their existing checked
//! boundary, binds them to the source projection owner, and atomically writes the invocation-requested sidecar.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use incan_frontend::checker_records::{
    ExecutableScopeWitness, GraphBodyRecords, GraphNamespaceHeader, GraphNamespaceInterface,
};
use incan_frontend::loaf_index::RustLookupWitness;
use incan_frontend::package_paths::{PackagePathBook, PackageRows, stored_identity};
use incan_frontend::parsed_module::ParsedModule;
use incan_frontend::typechecker::TypeChecker;
use incan_frontend::typechecker::executable_frames::{
    ExecutableOwnerInputs, ExecutableScopeRecords, PreparedExecutableOwner, encode_graph_executable_namespace,
    open_graph_executable_owner, open_graph_executable_scope, prepare_graph_executable_owner,
};
use incan_semantics_core::body_ir::{BodyIrModule, EncodedIdentityScope};
use incan_semantics_core::{CanonicalSymbolId, CompilerNodeId};
use internal_models::CheckedFamily;
use sha2::{Digest, Sha256};

mod attach;
mod generic_members;
mod publication;

const PROJECT_SOURCE_MODULES_MARKER: &str = ".project-source-modules-v1";
const PROJECT_SOURCE_MODULES_FILE: &str = "project-source-modules-v1.json";

/// Whether Oven requested exact project-module addresses in the compiler's output.
pub(super) fn requests_exact_project_modules(output: &Path) -> bool {
    output
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.contains(PROJECT_SOURCE_MODULES_MARKER))
}

/// The ranked executable sidecar keeps the typed name already used by the installed seed Oven.
pub(super) fn ranked_executable_suffix() -> String {
    format!(
        "{}.published{}",
        internal_models::executable_graph_output_marker(),
        internal_models::scope_output_suffix()
    )
}

/// The library owner census uses typed owner rows and retains its separate source inventory suffix.
fn library_executable_suffix() -> String {
    format!(
        "{}{}",
        internal_models::executable_graph_output_marker(),
        internal_models_native::LIBRARY_OWNER_OUTPUT_SUFFIX
    )
}

/// One output awaiting canonical ordering and Incan-owned encoding.
pub(super) struct PendingBodyValue {
    module: String,
    name: String,
    span: incan_frontend::ast::Span,
    identity: String,
    pub(super) declaration: Vec<u8>,
    pub(super) local: Vec<u8>,
    pub(super) final_value: Vec<u8>,
    body_ir: Vec<u8>,
    /// The body item the owner row names, written in its module's item pack.
    item: Option<Vec<u8>>,
    prepared_body_ir: Option<PreparedExecutableOwner>,
    dependency_reads: Vec<internal_models::CompiledBodyDependencyRead>,
    scope_names: Vec<String>,
    method_reads: Vec<Vec<String>>,
    /// Whether the checker restored this body from a selected record instead of checking its statements.
    restored: bool,
    restored_body_ir: bool,
    physical_inputs: Option<[u8; 32]>,
    coordinates: Vec<(u32, u32)>,
}

/// One complete namespace value awaiting its whole-module Body IR row.
struct PendingNamespaceValue {
    module: String,
    interface: Vec<u8>,
    semantic_interface: Vec<u8>,
    identity_proof: Vec<u8>,
    warnings: Arc<[incan_frontend::diagnostics::CompileError]>,
    stored_callable_evidence: Arc<incan_frontend::typechecker::StoredCallableEvidence>,
    package_roots: Vec<CanonicalSymbolId>,
    interface_owner: Option<Arc<dyn GraphNamespaceInterface>>,
    /// A library's checked declaration remains private until its native meanings complete.
    pending_interface: Option<Arc<incan_frontend::typechecker::CheckedNamespaceInterface>>,
    settled_inputs: Vec<(CompilerNodeId, String)>,
    member_owners: std::collections::BTreeMap<incan_semantics_core::CanonicalSymbolId, String>,
    member_witnesses: Vec<Vec<String>>,
    call_reads: Vec<internal_models::SettledCallRead>,
    call_contracts: Option<Vec<internal_models::SettledCallContract>>,
    body_ir: Vec<u8>,
    /// The namespace's executable items in its directory's order, written as one pack beside the rows.
    executable_items: Vec<Vec<u8>>,
    executable_scopes: Vec<ExecutableScopeWitness>,
    preparation: Option<internal_models_native::namespace_layout_records::NamespacePlanningProjection>,
    dependencies: Vec<String>,
    lowering_inputs: Vec<Vec<String>>,
    /// The namespace's package path table, filled by each page its record stores.
    rows: PackageRows,
}

/// Checked facts accompanying the immutable published row, without a second copy of the executable bytes.
struct PublishedNamespace {
    header: Arc<GraphNamespaceHeader>,
    scopes: Vec<ExecutableScopeWitness>,
    preparation: Option<internal_models_native::namespace_layout_records::NamespacePlanningProjection>,
}

impl PublishedNamespace {
    /// Keep a bounded mapped body from the same atomic output Oven will admit.
    fn retain(self, output: &Path, index: usize, selected: &GraphBodyRecords) -> Result<(), String> {
        let path = compiled_row_path(
            output,
            index,
            &internal_models::compiled_namespace_row_suffix(&self.header.source),
        );
        let view = internal_models_native::compiled_body_rows::published_namespace_view(&path)?;
        let digest = hex::encode(Sha256::digest(view.0.as_bytes()));
        let body = internal_models_native::checker_records::published_namespace_body(&view)
            .map_err(|error| format!("cannot open published namespace body {}: {error:?}", self.header.source))?;
        selected.publish_namespace(self.header, digest, body, self.scopes, self.preparation);
        Ok(())
    }
}

/// One checked owner excluded from record reuse while retaining the reason for the full-source path.
struct PendingBodyFallback {
    module: String,
    name: String,
    identity: Option<String>,
    reason: String,
    artifact_refusals: Vec<String>,
    /// The declarations the owner's body names, when they were resolved: its namespace record reads them.
    dependency_reads: Vec<internal_models::CompiledBodyDependencyRead>,
}

/// Why one compiler-produced owner could not be encoded, with the artifact fields whose rows the codec refused.
pub(super) struct BodyValueRefusal {
    pub(super) reason: String,
    artifact_refusals: Vec<String>,
}

/// Canonicalize the rendered owner inventory at the Rust-to-Incan framing boundary.
fn canonical_lowering_inputs(inputs: Vec<Vec<String>>) -> Result<Vec<Vec<String>>, String> {
    let mut canonical = std::collections::BTreeMap::new();
    for input in inputs {
        let [identity, witness]: [String; 2] = input
            .try_into()
            .map_err(|_| "compiled graph output contains a malformed lowering witness".to_owned())?;
        match canonical.entry(identity) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(witness);
            }
            std::collections::btree_map::Entry::Occupied(entry) if entry.get() != &witness => {
                return Err(format!(
                    "conflicting lowering witnesses for Body IR owner {}",
                    entry.key()
                ));
            }
            std::collections::btree_map::Entry::Occupied(_) => {}
        }
    }
    Ok(canonical
        .into_iter()
        .map(|(identity, witness)| vec![identity, witness])
        .collect())
}

/// Why a top-level partial is a fallback owner: its generated function has no checked record of its own.
const PARTIAL_FALLBACK: &str = "a partial's generated function has no checked owner record of its own";
/// Why a checked method is a fallback owner when its module's Body IR gives it no row.
const ROWLESS_METHOD_FALLBACK: &str =
    "the module has no Body IR row for this method: it is abstract or lowered per implementation";

/// Why overloads are one fallback owner when they share one stable identity.
const SHARED_IDENTITY_FALLBACK: &str = "overloads share one source signature, so no stable identity separates them";

/// Normalize an optional fallback owner before it crosses the Incan codec boundary.
fn fallback_identity(identity: Option<String>) -> Option<String> {
    identity.filter(|value| !value.is_empty())
}

/// Invocation-local collector for the optional graph-publication sidecar.
pub(super) struct GraphBodyOutput {
    path: Option<PathBuf>,
    library_owner_census: bool,
    defer_native_output: bool,
    import_closures: Option<BTreeMap<String, Vec<String>>>,
    project_source_modules: Option<BTreeMap<String, String>>,
    project_root: PathBuf,
    values: Vec<PendingBodyValue>,
    namespaces: Vec<PendingNamespaceValue>,
    scope_values: BTreeMap<String, Arc<EncodedIdentityScope>>,
    rust_witnesses: BTreeMap<String, Arc<RustLookupWitness>>,
    fallbacks: Vec<PendingBodyFallback>,
    /// The member rows of the package members this compilation's checkers named, for paths written after they are
    /// gone.
    book: Option<PackagePathBook>,
    error: Option<String>,
}

impl GraphBodyOutput {
    /// Whether this invocation requested graph rows for freshly checked modules.
    pub(super) fn enabled(&self) -> bool {
        self.path.is_some()
    }

    /// Keep a library's source owners and namespaces private until their native frame facts are complete.
    /// Executable namespace publication has earlier planning readers and cannot cross this boundary.
    pub(super) fn for_native_preparation(mut self) -> Result<Self, String> {
        for namespace in &self.namespaces {
            if namespace.pending_interface.is_none() {
                return Err("native owner publication cannot defer a non-library namespace".into());
            }
        }
        self.defer_native_output = true;
        Ok(self)
    }

    /// Whether Oven's output path asked for contract rows, so the checker keeps the settled input access for them.
    pub(super) fn requests_contracts(&self) -> bool {
        self.enabled() && !self.library_owner_census
    }

    /// Prepare an inert collector unless Oven explicitly requested one output path. `census` selects a library's
    /// owner census, which a library compiled without records writes; every other output is the full ranked one.
    pub(super) fn prepare(path: Option<PathBuf>, project_root: PathBuf, census: bool) -> Result<Self, String> {
        let library_owner_census = if let Some(output) = &path {
            let suffix = if census {
                library_executable_suffix()
            } else {
                ranked_executable_suffix()
            };
            if !output
                .file_name()
                .is_some_and(|name| name.as_encoded_bytes().ends_with(suffix.as_bytes()))
            {
                return Err(format!(
                    "graph body output {} requires the typed suffix {suffix}",
                    output.display()
                ));
            }
            census
        } else {
            false
        };
        let project_root = if path.is_some() {
            project_root.canonicalize().map_err(|error| {
                format!(
                    "cannot resolve graph body project root {}: {error}",
                    project_root.display()
                )
            })?
        } else {
            project_root
        };
        let import_closures = path.as_ref().map(|_| BTreeMap::new());
        let project_source_modules = path
            .as_deref()
            .filter(|output| requests_exact_project_modules(output))
            .map(|_| BTreeMap::new());
        Ok(Self {
            import_closures,
            project_source_modules,
            library_owner_census,
            defer_native_output: false,
            path,
            project_root,
            values: Vec::new(),
            namespaces: Vec::new(),
            scope_values: BTreeMap::new(),
            rust_witnesses: BTreeMap::new(),
            fallbacks: Vec::new(),
            book: None,
            error: None,
        })
    }

    /// Capture only values already emitted by all three producer boundaries for this checked module.
    pub(super) fn observe(
        &mut self,
        module: &ParsedModule,
        checker: &TypeChecker,
        provider: Option<&incan_frontend::typechecker::ModuleDependencyInterface>,
        dependencies: &[String],
        package_identity: &str,
    ) {
        if self.path.is_none() || self.error.is_some() {
            return;
        }
        let result = self.capture(module, checker, provider, dependencies, package_identity, None);
        if let Err(error) = result {
            self.error = Some(error);
        }
    }

    /// Capture the library contribution beside the checked declaration under one namespace identity.
    pub(super) fn observe_publication(
        &mut self,
        module: &ParsedModule,
        checker: &TypeChecker,
        provider: Option<&incan_frontend::typechecker::ModuleDependencyInterface>,
        dependencies: &[String],
        package_identity: &str,
        publication: Option<Arc<incan_frontend::library_publication::ModulePublication>>,
    ) {
        if self.path.is_none() || self.error.is_some() {
            return;
        }
        if let Err(error) = self.capture(module, checker, provider, dependencies, package_identity, publication) {
            self.error = Some(error);
        }
    }

    /// Complete checked modules' certificates with their suppliers, including suppliers restored from records.
    pub(super) fn include_restored_imports(
        &mut self,
        entry: &std::path::Path,
        indexes: &BTreeMap<PathBuf, usize>,
        dependencies: impl Fn(usize) -> Vec<String>,
    ) -> Result<(), String> {
        // A selected module with no current checker visit cannot attest its owner census.
        if self.library_owner_census {
            return Ok(());
        }
        let Some(closures) = &mut self.import_closures else {
            return Ok(());
        };
        // The native interface also consumes the entry namespace when its checker was restored. Anchor its rank in
        // today's collected imports before filling in the predecessor closures needed to certify that entry.
        if let Ok(relative) = entry.strip_prefix(&self.project_root) {
            let module = relative.to_string_lossy();
            if !closures.contains_key(module.as_ref()) {
                let index = indexes
                    .get(entry)
                    .ok_or_else(|| format!("missing collected entry {}", entry.display()))?;
                closures.insert(module.into_owned(), dependencies(*index));
            }
        }
        let missing = closures
            .values()
            .flatten()
            .filter(|path| !closures.contains_key(*path))
            .cloned()
            .collect::<std::collections::BTreeSet<_>>();
        for module in missing {
            let index = indexes
                .get(&self.project_root.join(&module))
                .ok_or_else(|| format!("ranked import {module} has no collected source"))?;
            closures.insert(module, dependencies(*index));
        }
        Ok(())
    }

    /// Capture one project-owned module while keeping dependency modules as inputs rather than publication owners.
    ///
    /// Analysis visits authored modules and dependency modules together. Only paths beneath `project_root` belong to
    /// this publication; a dependency's checked bodies remain authenticated dependency facts and must never make a
    /// successful project build fail.
    fn capture(
        &mut self,
        module: &ParsedModule,
        checker: &TypeChecker,
        provider: Option<&incan_frontend::typechecker::ModuleDependencyInterface>,
        dependencies: &[String],
        package_identity: &str,
        publication: Option<Arc<incan_frontend::library_publication::ModulePublication>>,
    ) -> Result<(), String> {
        let Ok(module_path) = module.file_path.strip_prefix(&self.project_root) else {
            return Ok(());
        };
        let module_path = module_path.to_string_lossy().into_owned();
        if let Some(closures) = &mut self.import_closures {
            let related = if self.library_owner_census {
                Vec::new()
            } else {
                dependencies.to_vec()
            };
            closures.insert(module_path.clone(), related);
        }
        if !self.library_owner_census
            && (provider.is_some() || publication.is_some())
            && let Some(mut interface) = match provider
                .and_then(|provider| provider.checked_rows())
                .filter(|rows| rows.module_path() == module.path_segments.as_slice())
            {
                // The seal already collected these rows and built the provider from them.
                Some(rows) => rows.as_ref().clone().with_publication(&module.ast, publication)?,
                None => incan_frontend::typechecker::CheckedNamespaceInterface::from_checked_with_publication(
                    &module.name,
                    &module.path_segments,
                    &module.ast,
                    checker,
                    publication,
                )?,
            }
        {
            if let Some(provider) = provider {
                interface.bind_provider_carriers(provider)?;
            }
            let member_owners = interface.lowering_member_owners();
            let (published_interface, semantic_interface, identity_proof, interface_owner, pending_interface) =
                if interface.publication().is_some() {
                    let interface = Arc::new(interface);
                    (
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                        Arc::clone(&interface) as Arc<dyn GraphNamespaceInterface>,
                        Some(interface),
                    )
                } else {
                    let (published, package_interfaces) = super::namespace_crumb::publish_stored(&interface, checker)?;
                    let (proof, owner) = super::namespace_crumb::remember_published(
                        &module_path,
                        &published.interface,
                        interface,
                        package_interfaces,
                        !self.library_owner_census,
                    )?;
                    (published.interface, published.semantic_interface, proof, owner, None)
                };
            let package_roots = incan_driver::body_ir::checked_package_roots(
                &[(module.path_segments.as_slice(), checker.type_info())],
                package_identity,
            )
            .into_iter()
            .collect();
            self.book
                .get_or_insert_with(|| PackagePathBook::new(Arc::clone(&checker.loaves)));
            self.namespaces.push(PendingNamespaceValue {
                package_roots,
                interface_owner: Some(interface_owner),
                pending_interface,
                settled_inputs: Vec::new(),
                module: module_path.clone(),
                identity_proof,
                warnings: checker.warnings().into(),
                stored_callable_evidence: Arc::new(checker.type_info().stored_callable_evidence().clone()),
                interface: published_interface,
                semantic_interface,
                member_owners,
                member_witnesses: Vec::new(),
                call_reads: Vec::new(),
                call_contracts: None,
                body_ir: Vec::new(),
                executable_items: Vec::new(),
                executable_scopes: Vec::new(),
                preparation: None,
                dependencies: dependencies.to_vec(),
                lowering_inputs: Vec::new(),
                rows: PackageRows::default(),
            });
        }
        self.capture_owner_outputs(module, checker, &module_path)?;
        // A top-level partial lowers to a generated function with no checked owner record of its own, so its module's
        // namespace record is its witness and it is checked again from source on each request.
        for declaration in &module.ast.declarations {
            if let incan_frontend::ast::Declaration::Partial(partial) = &declaration.node {
                self.fallbacks.push(PendingBodyFallback {
                    module: module_path.clone(),
                    name: partial.name.clone(),
                    identity: None,
                    reason: PARTIAL_FALLBACK.into(),
                    artifact_refusals: Vec::new(),
                    dependency_reads: Vec::new(),
                });
            }
        }
        Ok(())
    }

    /// Settle each callable's checked value or explicit refusal before publishing the module evidence.
    fn capture_owner_outputs(
        &mut self,
        module: &ParsedModule,
        checker: &TypeChecker,
        module_path: &str,
    ) -> Result<(), String> {
        let exact_project_modules = self.project_source_modules.is_some();
        let mut scopes = if self.library_owner_census {
            BTreeMap::new()
        } else {
            incan_frontend::checker_records::closed_scalar_scopes(&module.ast, checker)
        };
        let owner_outputs = if self.library_owner_census {
            incan_frontend::checker_records::checked_library_graph_record_outputs
        } else {
            incan_frontend::checker_records::checked_graph_record_outputs
        };
        for output in owner_outputs(&module.ast, checker, &module.path_segments)? {
            match output {
                incan_frontend::checker_records::CheckedOwnerRecordOutput::Value(mut fields) => {
                    let restored = checker.restored_body_record(fields.span);
                    let uses_methods = uses_method_dispatch(&fields);
                    let witnessed = !uses_methods
                        || !self.library_owner_census
                            && (restored || fields.method_lookups.as_ref().is_some_and(|rows| !rows.is_empty()));
                    let record = if witnessed {
                        encoded_body_value(module_path, &fields, exact_project_modules)
                    } else {
                        Err(BodyValueRefusal {
                            reason: "source method lookup has no complete candidate membership evidence".into(),
                            artifact_refusals: vec!["CallArtifacts.resolved_method_calls".into()],
                        })
                    };
                    match record {
                        Ok(mut value) => {
                            if uses_methods {
                                if restored {
                                    value.method_reads.push(vec![fields.identity.clone()]);
                                } else if let Some(rows) = method_lookup_rows(&fields, exact_project_modules) {
                                    value.method_reads = rows;
                                }
                            }
                            for (selector, witness) in std::mem::take(&mut fields.rust_witnesses) {
                                use std::collections::btree_map::Entry;
                                match self.rust_witnesses.entry(selector) {
                                    Entry::Occupied(prior) if prior.get() != &witness => {
                                        return Err(format!("conflicting Rust witnesses for {}", prior.key()));
                                    }
                                    Entry::Occupied(_) => {}
                                    Entry::Vacant(slot) => {
                                        slot.insert(witness);
                                    }
                                }
                            }
                            let retained = if !self.library_owner_census {
                                None
                            } else {
                                checker.completed_graph_body_digest(fields.span)
                            };
                            let inputs = retained.map(|digest| {
                                tracing::trace!(target: "incan::invocation", owner = fields.identity, "retained physical Body IR inputs");
                                (digest, Vec::new())
                            }).or_else(|| checker.graph_body_inputs(&module.ast, fields.span, !self.library_owner_census));
                            let (physical_inputs, coordinates) = match inputs {
                                Some((digest, coordinates)) => (Some(digest), coordinates),
                                None => (None, Vec::new()),
                            };
                            let scope_names = scopes
                                .remove(&fields.span)
                                .filter(|names| {
                                    !uses_methods
                                        && value
                                            .dependency_reads
                                            .iter()
                                            .all(|read| names.binary_search(&read.name).is_ok())
                                })
                                .unwrap_or_default();
                            self.values.push(PendingBodyValue {
                                scope_names,
                                physical_inputs,
                                coordinates,
                                restored,
                                restored_body_ir: checker.type_info().selected_callable_body(fields.span).is_some(),
                                ..value
                            });
                        }
                        Err(refusal) => self.fallbacks.push(PendingBodyFallback {
                            module: module_path.to_owned(),
                            name: fields.name,
                            identity: fallback_identity(Some(fields.identity)),
                            reason: refusal.reason,
                            artifact_refusals: refusal.artifact_refusals,
                            dependency_reads: compiled_dependency_reads(
                                &fields.dependency_reads,
                                exact_project_modules,
                            ),
                        }),
                    }
                }
                incan_frontend::checker_records::CheckedOwnerRecordOutput::Fallback(fallback) => {
                    self.fallbacks.push(PendingBodyFallback {
                        module: module_path.to_owned(),
                        name: fallback.name,
                        identity: fallback_identity(fallback.identity),
                        reason: fallback.reason,
                        artifact_refusals: fallback.artifact_refusals,
                        dependency_reads: compiled_dependency_reads(&fallback.dependency_reads, exact_project_modules),
                    });
                }
            }
        }
        Ok(())
    }

    /// Publish each checked method the module's Body IR gives no row of its own as a fallback owner with its reason.
    ///
    /// A trait's abstract method has no executable body, and a method lowered once per implementation has no row at
    /// its own declaration, so neither can carry a graph-eligible Body IR frame. Its module's namespace record stays
    /// its witness, and it is checked again from source on each request. Any other owner without a row is still a
    /// refusal of the whole output.
    fn retire_rowless_methods(&mut self) {
        let (rowless, values): (Vec<_>, Vec<_>) = std::mem::take(&mut self.values).into_iter().partition(|value| {
            value.body_ir.is_empty() && value.prepared_body_ir.is_none() && value.identity.starts_with("member/method:")
        });
        self.values = values;
        for value in rowless {
            self.fallbacks.push(PendingBodyFallback {
                module: value.module,
                name: value.name,
                identity: fallback_identity(Some(value.identity)),
                reason: ROWLESS_METHOD_FALLBACK.into(),
                artifact_refusals: Vec::new(),
                dependency_reads: value.dependency_reads,
            });
        }
    }

    /// Publish overloads that share one stable identity, as two whose source signatures differ only in their bounds,
    /// as one fallback owner of their spelling: no graph-body row can name either. The module's namespace record stays
    /// their witness, and they are checked again from source on each request.
    fn retire_shared_identities(&mut self) {
        let mut counts = std::collections::HashMap::<(String, String), usize>::new();
        for value in &self.values {
            *counts
                .entry((value.module.clone(), value.identity.clone()))
                .or_default() += 1;
        }
        let shared = |value: &PendingBodyValue| {
            counts
                .get(&(value.module.clone(), value.identity.clone()))
                .is_some_and(|count| *count > 1)
        };
        let (retired, values): (Vec<_>, Vec<_>) = std::mem::take(&mut self.values).into_iter().partition(shared);
        self.values = values;
        // One fallback reads what every overload of its spelling names.
        let mut published = std::collections::BTreeMap::<(String, String), PendingBodyFallback>::new();
        for value in retired {
            let key = (value.module.clone(), value.identity.clone());
            let fallback = published.entry(key).or_insert_with(|| PendingBodyFallback {
                module: value.module,
                name: value.name,
                identity: fallback_identity(Some(value.identity)),
                reason: SHARED_IDENTITY_FALLBACK.into(),
                artifact_refusals: Vec::new(),
                dependency_reads: Vec::new(),
            });
            fallback.dependency_reads.extend(value.dependency_reads);
        }
        for mut fallback in published.into_values() {
            canonical_dependency_reads(&mut fallback.dependency_reads);
            self.fallbacks.push(fallback);
        }
    }

    /// Keep newly evaluated owners inside this activation. The ordinary physical and settled-call guards are
    /// applied again. No provisional namespace, dependency receipt or partial output is published.
    pub(super) fn completed_owners(
        mut self,
        modules: &[ParsedModule],
        bodies: &mut [BodyIrModule],
        reads: &BTreeMap<String, Vec<incan_frontend::body_ir::SettledCallRead>>,
    ) -> Result<Vec<incan_frontend::checker_records::CompletedGraphBody>, String> {
        self.values
            .retain(|value| !value.restored && !value.restored_body_ir && value.physical_inputs.is_some());
        if self.values.is_empty() {
            return Ok(Vec::new());
        }
        self.namespaces.clear();
        self.attach_body_ir(modules, bodies, &[], reads, None, false)?;
        self.complete_owner_projections(None)?;
        let profile = incan_frontend::checker_records::GRAPH_BODY_RECORD_PROFILE.to_owned();
        self.values
            .into_iter()
            .map(|value| {
                let fields = |bytes: &[u8]| {
                    internal_models::decode_owned_record(bytes, &profile, &value.identity)
                        .and_then(|record| internal_models::checker_fields(&record))
                        .map_err(|error| format!("current checker output refused: {error:?}"))
                };
                let mut opened = open_graph_executable_owner(&value.body_ir)?.open(value.item.as_deref())?;
                if let Some(digest) = opened.scope_digest {
                    let scope = self
                        .scope_values
                        .get(&digest)
                        .ok_or("missing current executable scope")?;
                    opened.frame.body.named_type_identities =
                        open_graph_executable_scope(scope, &value.module, &digest)?;
                }

                Ok(incan_frontend::checker_records::CompletedGraphBody {
                    record: incan_frontend::checker_records::GraphBodyRecord {
                        local: fields(&value.local)?.into(),
                        final_value: fields(&value.final_value)?.into(),
                        identity: value.identity,
                        body_ir: Some(opened.frame),
                    },
                    method_reads: value.method_reads,
                })
            })
            .collect()
    }

    /// Encode counts, refusals and restored owners after the activation's checked and retained products settled.
    fn checker_report(&self) -> Result<Vec<u8>, String> {
        let reusable_declarations = self.values.len();
        let all_declarations = reusable_declarations + self.fallbacks.len();
        let mut artifact_refusals = BTreeMap::<String, usize>::new();
        for fallback in &self.fallbacks {
            for refusal in &fallback.artifact_refusals {
                *artifact_refusals.entry(refusal.clone()).or_default() += 1;
            }
        }
        let refusal_text = artifact_refusals
            .iter()
            .map(|(name, count)| format!("{name}={count}"))
            .collect::<Vec<_>>()
            .join(", ");
        let summary = if refusal_text.is_empty() {
            format!("{reusable_declarations}/{all_declarations} reusable declarations")
        } else {
            format!("{reusable_declarations}/{all_declarations} reusable declarations; refusals {refusal_text}")
        };
        let restored = self
            .values
            .iter()
            .filter(|value| value.restored)
            .map(|value| value.identity.clone())
            .collect::<Vec<_>>();
        internal_models::encode_checker_counts(&internal_models::CheckerRecordCounts {
            all_declarations: i64::try_from(all_declarations).map_err(|_| "checker declaration count exceeds i64")?,
            reusable_declarations: i64::try_from(reusable_declarations)
                .map_err(|_| "checker declaration count exceeds i64")?,
            summary,
            artifact_refusals: artifact_refusals
                .into_iter()
                .map(|(name, count)| i64::try_from(count).map(|count| (name, count)))
                .collect::<Result<_, _>>()
                .map_err(|_| "checker refusal count exceeds i64")?,
            restored,
            restored_body_ir: self
                .values
                .iter()
                .filter(|value| value.restored_body_ir)
                .map(|value| value.identity.clone())
                .collect(),
        })
    }

    /// Encode every eligible triple and explicit fallback through the shared schema, then atomically publish it.
    /// Incan-owned address suffixes let Oven keep selected evaluations without opening repeated payloads.
    pub(super) fn publish(
        mut self,
        selected: &incan_frontend::checker_records::GraphBodyRecords,
        signature_documentation: Option<&[u8]>,
        native: Option<&incan_lowering::RecordedLayouts>,
    ) -> Result<(), String> {
        let Some(path) = self.path.take() else {
            return Ok(());
        };
        let _invocation = tracing::trace_span!(
            target: "incan::invocation",
            "incan_rustc_driver::publish_graph_body_output"
        )
        .entered();
        if let Some(error) = self.error.take() {
            return Err(error);
        }

        self.complete_owner_projections(native)?;

        // ---- Canonical order and companion reports ----
        self.values
            .sort_by(|left, right| (&left.module, &left.identity).cmp(&(&right.module, &right.identity)));
        self.namespaces.sort_by(|left, right| left.module.cmp(&right.module));
        let methods = self.settle_method_reads(selected)?;
        let report = self.checker_report()?;
        canonical_fallback_rows(&mut self.fallbacks);
        let body_count = self.values.len();
        let body_ir_bytes: usize = self.values.iter().map(|value| value.body_ir.len()).sum();
        let import_order = self
            .import_closures
            .map(|closures| {
                let rows = closures
                    .into_iter()
                    .map(|(module, imports)| std::iter::once(module).chain(imports).collect())
                    .collect::<Vec<Vec<String>>>();
                internal_models::encode_import_closures(&rows)
            })
            .transpose()?;
        let mut retained = Vec::new();
        publish_rows(
            &path,
            import_order,
            methods,
            self.scope_values,
            self.project_source_modules,
            |directory| {
                super::signature_documentation::write(directory, signature_documentation)?;
                if !self.rust_witnesses.is_empty() {
                    crate::rust_record_export::write_witnesses(
                        &directory.join(crate::rust_record_export::RUST_READ_WITNESSES),
                        &self.rust_witnesses,
                        &[],
                    )
                    .map_err(|error| error.to_string())?;
                }
                let mut codec = internal_models_native::compiled_body_rows::CompiledBodyRowEncoder::default();
                let mut index = 0;
                let mut write = |row: Result<Vec<u8>, internal_models_native::CodecFault>, suffix: &str| {
                    let row = row.map_err(|error| {
                    format!(
                        "compiled graph output refused: {error:?} ({body_count} owner rows, {body_ir_bytes} raw Body IR bytes)"
                    )
                })?;
                    let position = index;
                    let page = compiled_row_path(directory, position, suffix);
                    std::fs::write(&page, row)
                        .map_err(|error| format!("cannot write compiled graph output {}: {error}", page.display()))?;
                    index += 1;
                    Ok::<_, String>(position)
                };
                for (module, items) in attach::item_packs(&mut self.namespaces, &mut self.values) {
                    attach::write_item_pack(directory, &module, items)?;
                }
                for namespace in self.namespaces {
                    let (namespace, resident) = namespace.encode(self.book.as_ref())?;
                    let suffix = internal_models::compiled_namespace_row_suffix(&namespace.module);
                    let position = write(codec.namespace(std::borrow::Cow::Owned(namespace)), &suffix)?;
                    if let Some(resident) = resident {
                        retained.push((position, resident));
                    }
                }
                for value in self.values {
                    let suffix = internal_models::compiled_owner_row_suffix(&value.module, &value.identity);
                    write(
                        codec.value(std::borrow::Cow::Owned(internal_models::CompiledBodyValue {
                            module: value.module,
                            name: value.name,
                            identity: value.identity,
                            declaration: value.declaration,
                            local: value.local,
                            r#final: value.final_value,
                            body_ir: value.body_ir,
                            dependency_reads: value.dependency_reads,
                            scope_names: value.scope_names,
                            admitted: None,
                        })),
                        &suffix,
                    )?;
                }
                for fallback in self.fallbacks {
                    write(
                        codec.fallback(&internal_models::CompiledBodyFallback {
                            module: fallback.module,
                            name: fallback.name,
                            identity: fallback.identity,
                            reason: fallback.reason,
                            dependency_reads: fallback.dependency_reads,
                        }),
                        ".crumb",
                    )?;
                }
                Ok(())
            },
        )?;
        for (index, namespace) in retained {
            namespace.retain(&path, index, selected)?;
        }
        publish(&checker_report_path(&path), vec![report])
    }

    /// Settle publication provenance for each owner. A retry can restore a local body that this activation checked
    /// itself. Report that owner as current work and publish its original lookup evidence alongside it.
    fn settle_method_reads(&mut self, selected: &GraphBodyRecords) -> Result<Option<Vec<u8>>, String> {
        let mut rows = Vec::new();
        for value in &mut self.values {
            if let Some(current) = selected.current_method_reads(&value.identity) {
                if value.restored && !value.method_reads.is_empty() {
                    rows.extend_from_slice(current);
                    value.method_reads.clear();
                }
                value.restored = false;
                value.restored_body_ir = false;
            }
            rows.append(&mut value.method_reads);
        }
        if self.library_owner_census {
            return Ok(None);
        }
        rows.sort_unstable();
        rows.dedup();
        internal_models::encode_method_lookups(&rows).map(Some)
    }
}

impl PendingNamespaceValue {
    /// The namespace's roots as its record stores them, with its package path table: inside the namespace's writing
    /// scope each root names its row, and every row is named by its path from `book`. A namespace without a proof, a
    /// compilation without a book, or a row without a path keeps `positioned`, the roots with their spans, and no
    /// table; a refused path is traced by its reason, and a move in its library has the module checked again.
    fn stored_roots(
        &mut self,
        book: Option<&PackagePathBook>,
        positioned: &[String],
    ) -> Result<(Vec<String>, Vec<Vec<u8>>), String> {
        let Some(book) = book.filter(|_| !self.identity_proof.is_empty() && !self.package_roots.is_empty()) else {
            return Ok((positioned.to_vec(), Vec::new()));
        };
        let roots = &self.package_roots;
        let mut stored = self
            .rows
            .write(|| {
                roots
                    .iter()
                    .map(|root| incan_semantics_core::encode_checked_declaration_identity(&stored_identity(root)))
                    .collect::<Vec<_>>()
            })
            .map_err(|error| error.to_string())?;
        match self.rows.paths(|identity| book.path(identity)) {
            Ok(paths) => {
                stored.sort_unstable();
                let paths = paths
                    .iter()
                    .map(incan_semantics_core::emitted_symbol::encode_package_path_bytes)
                    .collect();
                Ok((stored, paths))
            }
            Err(refusal) => {
                super::namespace_crumb::refused_package_path(&self.module, refusal.reason());
                Ok((positioned.to_vec(), Vec::new()))
            }
        }
    }

    /// Prepare the one durable namespace value and return the metadata that will bind to its published row.
    fn encode(
        mut self,
        book: Option<&PackagePathBook>,
    ) -> Result<(internal_models::CompiledNamespaceValue, Option<PublishedNamespace>), String> {
        let mut package_roots = self
            .package_roots
            .iter()
            .map(incan_semantics_core::encode_checked_declaration_identity)
            .collect::<Vec<_>>();
        package_roots.sort_unstable();
        let mut published_record = Vec::new();
        let mut retained = None;
        if self.call_contracts.is_some() {
            let stored_callable_evidence = if self.stored_callable_evidence.is_empty() || self.identity_proof.is_empty()
            {
                Vec::new()
            } else {
                serde_json::to_vec(self.stored_callable_evidence.as_ref()).map_err(|error| error.to_string())?
            };
            let (stored_roots, package_paths) = self.stored_roots(book, &package_roots)?;
            let value = internal_models::GraphNamespaceValue {
                module: self.module.clone(),
                interface: std::mem::take(&mut self.interface),
                identity_proof: std::mem::take(&mut self.identity_proof),
                body_ir: std::mem::take(&mut self.body_ir),
                lowering_inputs: std::mem::take(&mut self.lowering_inputs),
                package_roots: stored_roots,
                call_reads: self.call_reads.clone(),
                call_reads_known: true,
                stored_callable_evidence,
                package_paths,
            };
            let warnings = if value.identity_proof.is_empty() {
                Vec::new()
            } else {
                serde_json::to_vec(self.warnings.as_ref()).map_err(|error| error.to_string())?
            };
            package_roots.clear();
            published_record =
                internal_models_native::checker_records::encode_graph_namespace_with_warnings(&value, &warnings)
                    .map_err(|error| format!("compiled namespace output refused: {error:?}"))?;
            let call_reads = self
                .call_reads
                .iter()
                .map(|read| incan_frontend::body_ir::SettledCallRead {
                    reader: read.reader.clone(),
                    target: read.target.clone(),
                    digest: read.digest.clone(),
                })
                .collect();
            let header = Arc::new(GraphNamespaceHeader {
                source: self.module.clone(),
                interface: self
                    .interface_owner
                    .ok_or("checked namespace has no declaration owner")?,
                package_roots: self.package_roots.into(),
                package_paths: Arc::default(),
                resolved_rows: Default::default(),
                call_reads,
                warnings: self.warnings,
                stored_callable_evidence: self.stored_callable_evidence,
                lowering_inputs: self.settled_inputs.into(),
                planning: None,
            });
            let owners = &header.lowering_inputs;
            if !owners.windows(2).any(|pair| pair[0].0.path() == pair[1].0.path()) {
                retained = Some(PublishedNamespace {
                    header,
                    scopes: self.executable_scopes,
                    preparation: self.preparation,
                });
            }
        }
        Ok((
            internal_models::CompiledNamespaceValue {
                module: self.module,
                interface: self.interface,
                identity_proof: self.identity_proof,
                semantic_interface: self.semantic_interface,
                member_witnesses: self.member_witnesses,
                call_contracts: self.call_contracts,
                call_reads: self.call_reads,
                package_roots,
                body_ir: self.body_ir,
                dependencies: self.dependencies,
                lowering_inputs: self.lowering_inputs,
                published_record,
            },
            retained,
        ))
    }
}

/// Does either checker product require evidence of its receiver's method membership?
pub(super) fn uses_method_dispatch(fields: &incan_frontend::checker_records::CheckedOwnerRecordFields) -> bool {
    fields.final_value.rows.iter().chain(&fields.local.rows).any(|row| {
        row.first().is_some_and(|value| value == "artifact-call")
            && row.get(2).is_some_and(|value| value == "resolved_method_calls")
    })
}

/// Project the resolver's exact candidate membership using the full checker's publication row format.
pub(super) fn method_lookup_rows(
    fields: &incan_frontend::checker_records::CheckedOwnerRecordFields,
    exact_project_modules: bool,
) -> Option<Vec<Vec<String>>> {
    Some(
        fields
            .method_lookups
            .as_ref()?
            .iter()
            .map(|lookup| {
                let mut cells = vec![
                    fields.identity.clone(),
                    dependency_module(&lookup.module, exact_project_modules),
                    lookup.receiver.clone(),
                    lookup.method.clone(),
                ];
                cells.extend(lookup.candidates.iter().cloned());
                cells
            })
            .collect(),
    )
}

/// Convert one compiler-produced owner independently so a codec limitation cannot refuse its successful build.
pub(super) fn encoded_body_value(
    module: &str,
    fields: &incan_frontend::checker_records::CheckedOwnerRecordFields,
    exact_project_modules: bool,
) -> Result<PendingBodyValue, BodyValueRefusal> {
    let declaration = internal_models::from_checker_fields(&fields.declaration, CheckedFamily::Declaration)
        .and_then(|record| internal_models::encode_record(&record))
        .map_err(|error| record_refusal("declaration", &fields.declaration.rows, error))?;
    let local = internal_models::from_checker_fields(&fields.local, CheckedFamily::Local)
        .and_then(|record| internal_models::encode_record(&record))
        .map_err(|error| record_refusal("local", &fields.local.rows, error))?;
    let final_value = internal_models::from_checker_fields(&fields.final_value, CheckedFamily::Final)
        .and_then(|record| internal_models::encode_record(&record))
        .map_err(|error| record_refusal("final", &fields.final_value.rows, error))?;
    let dependency_reads = compiled_dependency_reads(&fields.dependency_reads, exact_project_modules);
    Ok(PendingBodyValue {
        module: module.to_owned(),
        name: fields.name.clone(),
        span: fields.span,
        identity: fields.identity.clone(),
        declaration,
        local,
        final_value,
        body_ir: Vec::new(),
        item: None,
        prepared_body_ir: None,
        dependency_reads,
        scope_names: Vec::new(),
        method_reads: Vec::new(),
        restored: false,
        restored_body_ir: false,
        physical_inputs: None,
        coordinates: Vec::new(),
    })
}

/// The checked dependency reads of one owner in the compiled-output spelling, in canonical order.
fn compiled_dependency_reads(
    reads: &[incan_frontend::checker_records::CheckedOwnerDependencyRead],
    exact_project_modules: bool,
) -> Vec<internal_models::CompiledBodyDependencyRead> {
    let mut dependency_reads = reads
        .iter()
        .map(|read| internal_models::CompiledBodyDependencyRead {
            package: read.package.clone(),
            module: dependency_module(&read.module_path, exact_project_modules && read.package.is_none()),
            name: read.declaration_name.clone(),
            identity: read.declaration_identity.clone(),
            reference_subject: read.reference_subject.clone(),
        })
        .collect::<Vec<_>>();
    canonical_dependency_reads(&mut dependency_reads);
    dependency_reads
}

/// Sort compiled dependency reads and drop repeats, the order their row codec admits.
fn canonical_dependency_reads(dependency_reads: &mut Vec<internal_models::CompiledBodyDependencyRead>) {
    dependency_reads.sort_by(|left, right| {
        (
            &left.package,
            &left.module,
            &left.name,
            &left.identity,
            &left.reference_subject,
        )
            .cmp(&(
                &right.package,
                &right.module,
                &right.name,
                &right.identity,
                &right.reference_subject,
            ))
    });
    dependency_reads.dedup_by(|left, right| {
        left.package == right.package
            && left.module == right.module
            && left.name == right.name
            && left.identity == right.identity
            && left.reference_subject == right.reference_subject
    });
}

/// Publish one fallback row per wire key. When overloads have no stable identity, their shared row must retain
/// every declaration read. The separate checker report still counts each declaration and its own refusal.
fn canonical_fallback_rows(fallbacks: &mut Vec<PendingBodyFallback>) {
    fallbacks.sort_by(|left, right| {
        (&left.module, &left.name, &left.identity).cmp(&(&right.module, &right.name, &right.identity))
    });
    fallbacks.dedup_by(|duplicate, retained| {
        if (&duplicate.module, &duplicate.name, &duplicate.identity)
            != (&retained.module, &retained.name, &retained.identity)
        {
            return false;
        }
        retained.dependency_reads.append(&mut duplicate.dependency_reads);
        canonical_dependency_reads(&mut retained.dependency_reads);
        if retained.reason != duplicate.reason {
            retained.reason.push('\n');
            retained.reason.push_str(&duplicate.reason);
        }
        true
    });
}

/// Explain one record codec refusal. An unsupported row names its artifact field, so the checker reuse report groups
/// a field the record schema refuses beside the fields the frontend refuses.
fn record_refusal(stage: &str, rows: &[Vec<String>], error: internal_models::CodecFault) -> BodyValueRefusal {
    let mut artifact_refusals = Vec::new();
    if let internal_models::CodecFault::Unsupported(name) = &error {
        artifact_refusals = rows
            .iter()
            .filter(|row| row.first() == Some(name) || row.get(2) == Some(name))
            .filter_map(|row| incan_frontend::checker_records::record_row_artifact_field(row))
            .collect();
        artifact_refusals.sort();
        artifact_refusals.dedup();
    }
    let mut reason = format!("{stage} record output refused: {error:?}");
    if matches!(error, internal_models::CodecFault::Malformed) {
        // A bad field or an ordering violation invalidates every longer prefix. Ask the same schema to locate
        // the first bad row, so the refusal identifies its structural key without publishing its payload.
        let mut valid_end = 0;
        let mut end = rows.len() + 1;
        while end - valid_end > 1 {
            let middle = valid_end + (end - valid_end) / 2;
            let prefix = rows[..middle].to_vec();
            let valid = match stage {
                "declaration" => internal_models::from_native_fields(&prefix).is_ok(),
                "local" => internal_models::from_native_local_fields(&prefix).is_ok(),
                "final" => internal_models::from_native_final_fields(&prefix).is_ok(),
                _ => false,
            };
            if valid {
                valid_end = middle;
            } else {
                end = middle;
            }
        }
        if let Some(row) = rows.get(valid_end) {
            let key = row
                .iter()
                .take(3)
                .map(|part| part.chars().take(64).collect::<String>())
                .collect::<Vec<_>>()
                .join(" ");
            reason.push_str(&format!(" at row {valid_end} [{key}]"));
        }
    }
    BodyValueRefusal {
        reason,
        artifact_refusals,
    }
}

/// Render a checked module address. Package reads and older outputs use the historical library-root spelling.
fn dependency_module(module_path: &[String], exact_project_modules: bool) -> String {
    match module_path {
        [] if exact_project_modules => ".".to_owned(),
        [] => "lib".to_owned(),
        _ => module_path.join("/"),
    }
}

/// Name the structured checker-admission report beside the graph body rows that produced it.
fn checker_report_path(path: &Path) -> PathBuf {
    let mut report = OsString::from(path.as_os_str());
    report.push(internal_models::checker_report_suffix());
    PathBuf::from(report)
}

/// Replace one compiler sidecar atomically so a failed invocation cannot leave a partially encoded output.
fn publish(path: &Path, frames: Vec<Vec<u8>>) -> Result<(), String> {
    let parent = path.parent().ok_or("compiled graph output has no parent directory")?;
    std::fs::create_dir_all(parent)
        .map_err(|error| format!("cannot create compiled graph output {}: {error}", parent.display()))?;
    let temporary = path.with_extension(format!("pending-{}", std::process::id()));
    let mut output = std::fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&temporary)
        .map_err(|error| format!("cannot open compiled graph output {}: {error}", temporary.display()))?;
    for frame in frames {
        output
            .write_all(&frame)
            .map_err(|error| format!("cannot write compiled graph output {}: {error}", temporary.display()))?;
    }
    output
        .flush()
        .map_err(|error| format!("cannot flush compiled graph output {}: {error}", temporary.display()))?;
    drop(output);
    std::fs::rename(&temporary, path)
        .map_err(|error| format!("cannot publish compiled graph output {}: {error}", path.display()))
}

/// Write an independently bounded row per file and expose the directory only after every row succeeds.
fn publish_rows(
    path: &Path,
    import_order: Option<Vec<u8>>,
    methods: Option<Vec<u8>>,
    scopes: BTreeMap<String, Arc<EncodedIdentityScope>>,
    project_source_modules: Option<BTreeMap<String, String>>,
    write_rows: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<(), String> {
    let parent = path.parent().ok_or("compiled graph output has no parent directory")?;
    std::fs::create_dir_all(parent)
        .map_err(|error| format!("cannot create compiled graph output {}: {error}", parent.display()))?;
    let staging = tempfile::Builder::new()
        .prefix("compiled-output-")
        .tempdir_in(parent)
        .map_err(|error| format!("cannot create compiled graph output {}: {error}", path.display()))?;
    let temporary = staging.path();
    if let Some(modules) = project_source_modules {
        let page = temporary.join(PROJECT_SOURCE_MODULES_FILE);
        let encoded = serde_json::to_vec(&modules).map_err(|error| error.to_string())?;
        std::fs::write(&page, encoded).map_err(|error| format!("cannot write {}: {error}", page.display()))?;
    }
    if let Some(bytes) = import_order {
        let page = temporary.join("import-closures.crumb");
        std::fs::write(&page, bytes)
            .map_err(|error| format!("cannot write compiler import closure {}: {error}", page.display()))?;
    }
    if let Some(bytes) = methods {
        let page = temporary.join("method-lookups.crumb");
        std::fs::write(&page, bytes).map_err(|error| format!("cannot write {}: {error}", page.display()))?;
    }
    if !scopes.is_empty() {
        let directory = temporary.join("executable-scopes");
        std::fs::create_dir(&directory).map_err(|error| format!("cannot create {}: {error}", directory.display()))?;
        for (digest, value) in scopes {
            let page = directory.join(format!("{digest}.crumb"));
            std::fs::write(&page, value.as_slice())
                .map_err(|error| format!("cannot write {}: {error}", page.display()))?;
        }
    }
    write_rows(temporary)?;
    std::fs::rename(temporary, path)
        .map_err(|error| format!("cannot publish compiled graph output {}: {error}", path.display()))
}

/// Digits of the ordinal that leads every compiled row name and keeps the canonical publication order.
const ROW_ORDINAL_DIGITS: usize = 8;

/// Address one independently written compiler output in canonical publication order.
fn compiled_row_path(output: &Path, index: usize, suffix: &str) -> PathBuf {
    output.join(format!("{index:0width$}{suffix}", width = ROW_ORDINAL_DIGITS))
}

/// Whether `name` names a compiled row: its ordinal, then its `.crumb` suffix with any row address before it.
#[cfg(test)]
pub(super) fn is_compiled_row_name(name: &[u8]) -> bool {
    name.len() > ROW_ORDINAL_DIGITS
        && name[..ROW_ORDINAL_DIGITS].iter().all(u8::is_ascii_digit)
        && name[ROW_ORDINAL_DIGITS] == b'.'
        && name.ends_with(b".crumb")
}

#[cfg(test)]
#[path = "graph_body_output_tests.rs"]
pub(super) mod tests;
