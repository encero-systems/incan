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
use incan_frontend::parsed_module::ParsedModule;
use incan_frontend::typechecker::TypeChecker;
use incan_frontend::typechecker::executable_frames::{
    ExecutableOwnerInputs, ExecutableScopeRecords, encode_graph_executable_namespace, encode_graph_executable_owner,
    open_graph_executable_owner, open_graph_executable_scope,
};
use incan_semantics_core::body_ir::BodyIrModule;
use incan_semantics_core::{CanonicalSymbolId, CompilerNodeId};
use sha2::{Digest, Sha256};

mod generic_members;

/// Recognize the same published executable format the request's input marker must select.
pub(super) fn typed_executable_output(path: &Path) -> bool {
    let marker = format!(
        "{}.published{}",
        internal_models::executable_graph_output_marker(),
        internal_models::scope_output_suffix()
    );
    path.file_name()
        .is_some_and(|name| name.as_encoded_bytes().ends_with(marker.as_bytes()))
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
    dependency_reads: Vec<internal_models::CompiledBodyDependencyRead>,
    scope_names: Vec<String>,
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
    package_roots: Vec<CanonicalSymbolId>,
    interface_owner: Arc<dyn GraphNamespaceInterface>,
    settled_inputs: Vec<(CompilerNodeId, String)>,
    member_owners: std::collections::BTreeMap<incan_semantics_core::CanonicalSymbolId, String>,
    member_witnesses: Vec<Vec<String>>,
    call_reads: Vec<internal_models::SettledCallRead>,
    call_contracts: Option<Vec<internal_models::SettledCallContract>>,
    body_ir: Vec<u8>,
    executable_scopes: Vec<ExecutableScopeWitness>,
    dependencies: Vec<String>,
    lowering_inputs: Vec<Vec<String>>,
}

/// One checked owner excluded from record reuse while retaining the reason for the full-source path.
struct PendingBodyFallback {
    module: String,
    name: String,
    identity: Option<String>,
    reason: String,
    artifact_refusals: Vec<String>,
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
    method_reads: Option<Vec<Vec<String>>>,
    namespace_proofs: bool,
    published_namespaces: bool,
    owner_coordinates: bool,
    typed_executable: bool,
    report_contracts: bool,
    report_scopes: bool,
    library_owner_census: bool,
    import_closures: Option<BTreeMap<String, Vec<String>>>,
    project_root: PathBuf,
    values: Vec<PendingBodyValue>,
    namespaces: Vec<PendingNamespaceValue>,
    scope_values: BTreeMap<String, Vec<u8>>,
    fallbacks: Vec<PendingBodyFallback>,
    error: Option<String>,
}

impl GraphBodyOutput {
    /// Whether this invocation requested graph rows for freshly checked modules.
    pub(super) fn enabled(&self) -> bool {
        self.path.is_some()
    }

    /// Whether Oven's output path asked for contract rows, so the checker keeps the settled input access for them.
    pub(super) fn requests_contracts(&self) -> bool {
        self.report_contracts
    }

    /// Prepare an inert collector unless Oven explicitly requested one output path.
    pub(super) fn prepare(path: Option<PathBuf>, project_root: PathBuf, library: bool) -> Result<Self, String> {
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
        // The requesting Oven chooses its output profile. A predecessor still receives the rows it can decode.
        let namespace_proofs = path.as_ref().and_then(|path| path.file_name()).is_some_and(|name| {
            name.as_encoded_bytes()
                .ends_with(internal_models::namespace_proof_output_suffix().as_bytes())
        });
        // Keep the existing trailing capabilities readable to older compilers.
        let publication_marker = format!(".published{}", internal_models::scope_output_suffix());
        let published_namespaces = path
            .as_ref()
            .and_then(|path| path.file_name())
            .is_some_and(|name| name.as_encoded_bytes().ends_with(publication_marker.as_bytes()));
        let typed_executable = path.as_deref().is_some_and(typed_executable_output);
        let library_owner_census = library
            && path.as_ref().and_then(|path| path.file_name()).is_some_and(|name| {
                name.as_encoded_bytes()
                    .ends_with(internal_models_native::LIBRARY_OWNER_OUTPUT_SUFFIX.as_bytes())
            });
        let import_closures = path
            .as_ref()
            .and_then(|path| path.file_name())
            .filter(|name| {
                library_owner_census
                    || name
                        .as_encoded_bytes()
                        .ends_with(internal_models::ranked_output_suffix().as_bytes())
            })
            .map(|_| BTreeMap::new());
        let method_reads = path
            .as_ref()
            .and_then(|path| path.file_name())
            .filter(|name| {
                name.as_encoded_bytes()
                    .ends_with(internal_models::method_lookup_suffix().as_bytes())
            })
            .map(|_| Vec::new());
        let owner_coordinates = path.as_ref().and_then(|path| path.file_name()).is_some_and(|name| {
            name.as_encoded_bytes()
                .ends_with(internal_models::coordinate_output_suffix().as_bytes())
        });
        Ok(Self {
            import_closures,
            method_reads,
            namespace_proofs,
            published_namespaces,
            owner_coordinates,
            typed_executable,
            library_owner_census,
            report_scopes: path.as_ref().and_then(|p| p.file_name()).is_some_and(|name| {
                name.as_encoded_bytes()
                    .ends_with(internal_models::scope_output_suffix().as_bytes())
            }),
            report_contracts: path.as_ref().and_then(|p| p.file_name()).is_some_and(|name| {
                name.as_encoded_bytes()
                    .ends_with(internal_models::contract_output_suffix().as_bytes())
            }),
            path,
            project_root,
            values: Vec::new(),
            namespaces: Vec::new(),
            scope_values: BTreeMap::new(),
            fallbacks: Vec::new(),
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
        let result = self.capture(module, checker, provider, dependencies, package_identity);
        if let Err(error) = result {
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
        if let Some(provider) = provider
            && let Some(mut interface) = incan_frontend::typechecker::CheckedNamespaceInterface::from_checked(
                &module.name,
                &module.path_segments,
                &module.ast,
                checker,
            )?
        {
            interface.bind_provider_carriers(provider)?;
            let published = super::namespace_crumb::publish(&interface)?;
            let member_owners = interface.lowering_member_owners();
            let (identity_proof, interface_owner) = super::namespace_crumb::remember_published(
                &module_path,
                &published.interface,
                interface,
                self.namespace_proofs,
            )?;
            let package_roots = incan_driver::body_ir::checked_package_roots(
                &[(module.path_segments.as_slice(), checker.type_info())],
                package_identity,
            )
            .into_iter()
            .collect();
            self.namespaces.push(PendingNamespaceValue {
                package_roots,
                interface_owner,
                settled_inputs: Vec::new(),
                module: module_path.clone(),
                identity_proof,
                interface: published.interface,
                semantic_interface: published.semantic_interface,
                member_owners,
                member_witnesses: Vec::new(),
                call_reads: Vec::new(),
                call_contracts: None,
                body_ir: Vec::new(),
                executable_scopes: Vec::new(),
                dependencies: dependencies.to_vec(),
                lowering_inputs: Vec::new(),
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
        let mut scopes = if self.report_scopes {
            incan_frontend::checker_records::closed_scalar_scopes(&module.ast, checker)
        } else {
            BTreeMap::new()
        };
        let owner_outputs = if self.library_owner_census {
            incan_frontend::checker_records::checked_library_graph_record_outputs
        } else {
            incan_frontend::checker_records::checked_graph_record_outputs
        };
        for output in owner_outputs(&module.ast, checker, &module.path_segments)? {
            match output {
                incan_frontend::checker_records::CheckedOwnerRecordOutput::Value(fields) => {
                    let restored = checker.restored_body_record(fields.span);
                    let uses_methods = uses_method_dispatch(&fields);
                    let witnessed = !uses_methods
                        || self.method_reads.is_some()
                            && (restored || fields.method_lookups.as_ref().is_some_and(|rows| !rows.is_empty()));
                    let record = if witnessed {
                        encoded_body_value(module_path, &fields)
                    } else {
                        Err(BodyValueRefusal {
                            reason: "source method lookup has no complete candidate membership evidence".into(),
                            artifact_refusals: vec!["CallArtifacts.resolved_method_calls".into()],
                        })
                    };
                    if uses_methods
                        && record.is_ok()
                        && let Some(reads) = &mut self.method_reads
                    {
                        if restored {
                            reads.push(vec![fields.identity.clone()]);
                        } else if let Some(lookups) = &fields.method_lookups {
                            for lookup in lookups {
                                let mut cells = vec![
                                    fields.identity.clone(),
                                    dependency_module(&lookup.module),
                                    lookup.receiver.clone(),
                                    lookup.method.clone(),
                                ];
                                cells.extend(lookup.candidates.iter().cloned());
                                reads.push(cells);
                            }
                        }
                    }
                    match record {
                        Ok(value) => {
                            let retained = if self.owner_coordinates {
                                None
                            } else {
                                checker.completed_graph_body_digest(fields.span)
                            };
                            let inputs = retained.map(|digest| {
                                tracing::trace!(target: "incan::invocation", owner = fields.identity, "retained physical Body IR inputs");
                                (digest, Vec::new())
                            }).or_else(|| checker.graph_body_inputs(&module.ast, fields.span, self.owner_coordinates));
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
                    });
                }
            }
        }
        Ok(())
    }

    /// Attach the ordinary completed Body IR result to every eligible checker owner without projecting another
    /// semantic schema. The kernel codec retains the native `Body` contract and its module/source provenance.
    pub(super) fn attach_body_ir(
        &mut self,
        modules: &[ParsedModule],
        body_ir: &mut [BodyIrModule],
        lowering_inputs: &[(incan_semantics_core::CompilerNodeId, String)],
        call_reads: &std::collections::BTreeMap<String, Vec<incan_frontend::body_ir::SettledCallRead>>,
        access: Option<&incan_frontend::body_ir::SettledCallInputs>,
    ) -> Result<(), String> {
        if self.path.is_none() {
            return Ok(());
        }
        if modules.len() != body_ir.len() {
            return Err("graph Body IR output is not aligned with authored modules".into());
        }
        let lowering: std::collections::HashMap<_, _> = lowering_inputs
            .iter()
            .map(|(owner, witness)| (owner, witness))
            .collect();
        let mut namespaces = std::collections::HashMap::with_capacity(self.namespaces.len());
        for namespace in &mut self.namespaces {
            if namespaces.insert(namespace.module.clone(), namespace).is_some() {
                return Err("multiple checked namespaces for one module".into());
            }
        }
        // Preserve capture order when generated owners share a source span.
        let mut owners = BTreeMap::<String, BTreeMap<_, Vec<usize>>>::new();
        for (index, value) in self.values.iter().enumerate() {
            owners
                .entry(value.module.clone())
                .or_default()
                .entry(value.span)
                .or_default()
                .push(index);
        }
        for (module, lowered) in modules.iter().zip(body_ir) {
            let Ok(module_path) = module.file_path.strip_prefix(&self.project_root) else {
                continue;
            };
            let module_path = module_path.to_string_lossy().into_owned();
            let scopes = (self.typed_executable
                && (namespaces.contains_key(&module_path) || owners.contains_key(&module_path)))
            .then(|| {
                ExecutableScopeRecords::pack(&module_path, lowered)
                    .map_err(|error| format!("checked executable scopes for {module_path}: {error}"))
            })
            .transpose()?;
            let mut referenced_scopes = std::collections::BTreeSet::new();
            let mut namespace = namespaces.remove(&module_path);
            if let Some(namespace) = namespace.as_deref_mut() {
                namespace.call_reads = call_reads
                    .get(&module_path)
                    .into_iter()
                    .flatten()
                    .cloned()
                    .map(|read| internal_models::SettledCallRead {
                        reader: read.reader,
                        target: read.target,
                        digest: read.digest,
                    })
                    .collect();
                namespace.body_ir = match &scopes {
                    Some(scopes) => {
                        encode_graph_executable_namespace(&module_path, lowered, &scopes.digests, &scopes.slots)
                            .map_err(|error| format!("checked executable namespace {module_path}: {error}"))?
                    }
                    None => incan_semantics_core::executable_representation::encode_namespace_module(lowered)
                        .map_err(|error| format!("Body IR namespace row output refused: {error}"))?,
                };
                let mut inputs = Vec::new();
                let retain = self.published_namespaces && access.is_some();
                for body in &lowered.bodies {
                    let Some(&witness) = lowering.get(&body.direct_call_id) else {
                        continue;
                    };
                    if retain {
                        namespace
                            .settled_inputs
                            .push((body.direct_call_id.clone(), witness.clone()));
                    }
                    inputs.push(vec![body.direct_call_id.path().to_owned(), witness.clone()]);
                    if let Some(canonical) = &body.canonical
                        && let Some(stable) = namespace.member_owners.get(canonical)
                    {
                        namespace.member_witnesses.push(vec![
                            incan_semantics_core::encode_incan_symbol_identity(canonical),
                            stable.clone(),
                            witness.clone(),
                        ]);
                    }
                }
                if let Some(access) = access {
                    let mut contracts = BTreeMap::new();
                    for body in &lowered.bodies {
                        let Some((target, digest)) = body.canonical.as_ref().and_then(|id| access.supplied_by(id))
                        else {
                            continue;
                        };
                        let owner = owners
                            .get(&module_path)
                            .and_then(|by_span| by_span.get(&body.span))
                            .and_then(|candidates| {
                                candidates
                                    .iter()
                                    .map(|&i| &self.values[i])
                                    .find(|v| v.name == body.name)
                            })
                            .map(|pending| pending.identity.clone())
                            .unwrap_or_default();
                        contracts.insert(
                            target.to_owned(),
                            internal_models::SettledCallContract {
                                target: target.to_owned(),
                                digest: digest.to_owned(),
                                reader: body.direct_call_id.path().to_owned(),
                                owner,
                            },
                        );
                    }
                    // A restored provider may have no namespace row in this transaction. Use the supplier's
                    // current settled parameters to authenticate the consumer's read across that boundary.
                    for read in &namespace.call_reads {
                        let digest = access.contract(&read.target).ok_or("missing settled call supplier")?;
                        if digest != read.digest {
                            return Err("executable call witness differs from its settled supplier".into());
                        }
                        contracts
                            .entry(read.target.clone())
                            .or_insert_with(|| internal_models::SettledCallContract {
                                target: read.target.clone(),
                                digest: digest.to_owned(),
                                reader: String::new(),
                                owner: String::new(),
                            });
                    }
                    namespace.call_contracts = Some(contracts.into_values().collect());
                }
                namespace.member_witnesses.sort();
                namespace
                    .settled_inputs
                    .sort_unstable_by(|a, b| a.0.path().cmp(b.0.path()));
                namespace.lowering_inputs = canonical_lowering_inputs(inputs)?;
            }
            let mut by_reader = BTreeMap::<&str, Vec<internal_models::SettledCallRead>>::new();
            if let Some(reads) = call_reads.get(&module_path) {
                for read in reads {
                    by_reader
                        .entry(&read.reader)
                        .or_default()
                        .push(internal_models::SettledCallRead {
                            reader: read.reader.clone(),
                            target: read.target.clone(),
                            digest: read.digest.clone(),
                        });
                }
            }
            let no_reads = Vec::new();
            let owners_in_module = owners.get(&module_path);
            for (body_index, body) in lowered.bodies.iter_mut().enumerate() {
                let Some(index) = owners_in_module
                    .and_then(|owners| owners.get(&body.span))
                    .and_then(|candidates| {
                        candidates
                            .iter()
                            .copied()
                            .find(|&index| self.values[index].name == body.name)
                    })
                else {
                    continue;
                };
                let pending = &mut self.values[index];
                let witness =
                    if call_reads.contains_key(&module_path) && incan_frontend::body_ir::needs_call_witness(body) {
                        let reader = body.direct_call_id.path();
                        let reads = by_reader.get(reader).unwrap_or(&no_reads);
                        Some(internal_models::encode_owner_call_reads(
                            &pending.identity,
                            reader,
                            &module_path,
                            reads,
                        )?)
                    } else {
                        None
                    };
                if let Some(scopes) = &scopes {
                    let scope_digest = scopes.digests[scopes.slots[body_index]].as_deref();
                    if namespace.is_none() {
                        referenced_scopes.extend(scope_digest.map(str::to_owned));
                    }
                    let physical_inputs = pending.physical_inputs.filter(|_| {
                        body.nominal_instantiation.is_empty()
                            && body.trait_default_instantiation.is_none()
                            && body.native_attributes.is_empty()
                    });
                    let coordinates = if physical_inputs.is_some()
                        && TypeChecker::graph_body_has_scalar_placement(body)
                        && pending.coordinates.len()
                            <= incan_semantics_core::executable_representation::MAX_OWNER_COORDINATES
                    {
                        pending.coordinates.as_slice()
                    } else {
                        &[]
                    };
                    pending.body_ir = encode_graph_executable_owner(
                        ExecutableOwnerInputs {
                            module: &lowered.module_id,
                            source: &module_path,
                            identity: &pending.identity,
                            physical_inputs,
                            coordinates,
                            call_witness: witness.as_deref(),
                            scope_digest,
                        },
                        body,
                    )
                    .map_err(|error| {
                        format!(
                            "checked executable owner {} in {module_path}: {error}",
                            pending.identity
                        )
                    })?;
                } else {
                    pending.body_ir = incan_semantics_core::executable_representation::encode_graph_owner(
                        &lowered.module_id,
                        &module_path,
                        &pending.identity,
                        body,
                        pending.physical_inputs,
                    )
                    .map_err(|error| format!("Body IR owner row output refused: {error}"))?;
                    if pending.physical_inputs.is_some() && TypeChecker::graph_body_has_scalar_placement(body) {
                        incan_semantics_core::executable_representation::append_owner_coordinates(
                            &mut pending.body_ir,
                            &pending.coordinates,
                        );
                    }
                    if let Some(witness) = witness {
                        pending.body_ir.extend_from_slice(&witness);
                    }
                }
            }
            if let Some(mut scopes) = scopes {
                if let Some(namespace) = namespace {
                    // The complete namespace references every packed scope. Move their exact witnesses into it.
                    namespace.executable_scopes = scopes
                        .digests
                        .into_iter()
                        .zip(scopes.bindings)
                        .filter_map(|(digest, bindings)| {
                            digest.map(|digest| ExecutableScopeWitness {
                                digest,
                                revision: None,
                                bindings,
                            })
                        })
                        .collect();
                } else {
                    scopes.values.retain(|digest, _| referenced_scopes.contains(digest));
                    if scopes.values.len() != referenced_scopes.len() {
                        return Err("missing compiler-produced executable scope".into());
                    }
                }
                for (digest, value) in scopes.values {
                    match self.scope_values.entry(digest) {
                        std::collections::btree_map::Entry::Vacant(entry) => {
                            entry.insert(value);
                        }
                        std::collections::btree_map::Entry::Occupied(entry) if entry.get() != &value => {
                            return Err("different compiler-produced scopes share one digest".into());
                        }
                        std::collections::btree_map::Entry::Occupied(_) => {}
                    }
                }
            }
        }
        self.retire_rowless_methods();
        self.retire_shared_identities();
        if let Some(value) = self.values.iter().find(|value| value.body_ir.is_empty()) {
            return Err(format!(
                "compiled graph output has no Body IR row for {} in {}",
                value.identity, value.module
            ));
        }
        if let Some(value) = self.namespaces.iter().find(|value| value.body_ir.is_empty()) {
            return Err(format!(
                "compiled graph output has no Body IR namespace row for {}",
                value.module
            ));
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
        let (rowless, values): (Vec<_>, Vec<_>) = std::mem::take(&mut self.values)
            .into_iter()
            .partition(|value| value.body_ir.is_empty() && value.identity.starts_with("member/method:"));
        self.values = values;
        for value in rowless {
            self.fallbacks.push(PendingBodyFallback {
                module: value.module,
                name: value.name,
                identity: fallback_identity(Some(value.identity)),
                reason: ROWLESS_METHOD_FALLBACK.into(),
                artifact_refusals: Vec::new(),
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
        let mut published = std::collections::BTreeSet::new();
        for value in retired {
            if published.insert((value.module.clone(), value.identity.clone())) {
                self.fallbacks.push(PendingBodyFallback {
                    module: value.module,
                    name: value.name,
                    identity: fallback_identity(Some(value.identity)),
                    reason: SHARED_IDENTITY_FALLBACK.into(),
                    artifact_refusals: Vec::new(),
                });
            }
        }
    }

    /// Keep newly evaluated owners inside this activation. The ordinary physical and settled-call guards are
    /// applied again. No provisional namespace, dependency receipt or partial output is published.
    pub(super) fn completed_owners(
        mut self,
        modules: &[ParsedModule],
        bodies: &mut [BodyIrModule],
        reads: &BTreeMap<String, Vec<incan_frontend::body_ir::SettledCallRead>>,
    ) -> Result<Vec<incan_frontend::checker_records::GraphBodyRecord>, String> {
        self.values
            .retain(|value| !value.restored && !value.restored_body_ir && value.physical_inputs.is_some());
        if self.values.is_empty() {
            return Ok(Vec::new());
        }
        self.namespaces.clear();
        self.attach_body_ir(modules, bodies, &[], reads, None)?;
        let profile = incan_frontend::checker_records::GRAPH_BODY_RECORD_PROFILE.to_owned();
        self.values
            .into_iter()
            .map(|value| {
                let fields = |bytes: &Vec<u8>| {
                    internal_models::decode_owned_record(bytes, &profile, &value.identity)
                        .and_then(|record| internal_models::native_fields(&record))
                        .map_err(|error| format!("current checker output refused: {error:?}"))
                };
                let frame = if self.typed_executable {
                    let mut opened = open_graph_executable_owner(&value.body_ir)?;
                    if let Some(digest) = opened.scope_digest {
                        let scope = self
                            .scope_values
                            .get(&digest)
                            .ok_or("missing current executable scope")?;
                        opened.frame.body.named_type_identities =
                            open_graph_executable_scope(scope, &value.module, &digest)?;
                    }
                    opened.frame
                } else {
                    incan_semantics_core::executable_representation::decode_owner(&value.body_ir)
                        .map_err(|error| format!("current executable owner refused: {error}"))?
                };
                Ok(incan_frontend::checker_records::GraphBodyRecord {
                    local: fields(&value.local)?.into(),
                    final_value: fields(&value.final_value)?.into(),
                    identity: value.identity,
                    body_ir: Some(frame),
                })
            })
            .collect()
    }

    /// Encode every eligible triple and explicit fallback through the shared schema, then atomically publish it.
    pub(super) fn publish(
        mut self,
        selected: &incan_frontend::checker_records::GraphBodyRecords,
    ) -> Result<(), String> {
        let Some(path) = self.path else {
            return Ok(());
        };
        let _invocation = tracing::trace_span!(
            target: "incan::invocation",
            "incan_rustc_driver::publish_graph_body_output"
        )
        .entered();
        if let Some(error) = self.error {
            return Err(error);
        }
        self.values
            .sort_by(|left, right| (&left.module, &left.identity).cmp(&(&right.module, &right.identity)));
        self.fallbacks.sort_by(|left, right| {
            (&left.module, &left.name, &left.identity).cmp(&(&right.module, &right.name, &right.identity))
        });
        self.namespaces.sort_by(|left, right| left.module.cmp(&right.module));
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
        // A selected record the checker refused is not restored: that body was checked afresh, and Oven counts it so.
        for value in &mut self.values {
            if selected.checked_here(&value.identity) {
                value.restored = false;
                value.restored_body_ir = false;
            }
        }
        let restored = self
            .values
            .iter()
            .filter(|value| value.restored)
            .map(|value| value.identity.clone())
            .collect::<Vec<_>>();
        let report = internal_models::encode_checker_counts(&internal_models::CheckerRecordCounts {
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
        })?;
        let body_ir_bytes: usize = self.values.iter().map(|value| value.body_ir.len()).sum();
        let values: Vec<internal_models::CompiledBodyValue> = self
            .values
            .into_iter()
            .map(|value| internal_models::CompiledBodyValue {
                module: value.module,
                name: value.name,
                identity: value.identity,
                declaration: value.declaration,
                local: value.local,
                r#final: value.final_value,
                body_ir: value.body_ir,
                dependency_reads: value.dependency_reads,
                scope_names: value.scope_names,
            })
            .collect();
        let fallbacks: Vec<internal_models::CompiledBodyFallback> = self
            .fallbacks
            .into_iter()
            .map(|fallback| internal_models::CompiledBodyFallback {
                module: fallback.module,
                name: fallback.name,
                identity: fallback.identity,
                reason: fallback.reason,
            })
            .collect();
        let framed = self.published_namespaces;
        let namespaces = self
            .namespaces
            .into_iter()
            .map(|value| value.encode(framed, selected))
            .collect::<Result<Vec<_>, _>>()?;
        let body_count = values.len();
        let outputs = internal_models::CompiledBodyOutputs {
            namespaces,
            values,
            fallbacks,
        };
        let rows = internal_models::encode_compiled_body_rows(&outputs).map_err(|error| {
            format!(
                "compiled graph output refused: {error:?} ({body_count} owner rows, {body_ir_bytes} raw Body IR bytes)"
            )
        })?;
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
        let methods = self
            .method_reads
            .map(|mut rows| {
                rows.sort_unstable();
                rows.dedup();
                internal_models::encode_method_lookups(&rows)
            })
            .transpose()?;
        publish_rows(&path, rows, import_order, methods, self.scope_values)?;
        publish(&checker_report_path(&path), vec![report])
    }
}

impl PendingNamespaceValue {
    /// Prepare the one durable namespace value and register its exact decoded counterpart before Oven commits it.
    /// Earlier clients receive the same unframed transport fields that they already know how to publish.
    fn encode(
        mut self,
        framed: bool,
        selected: &GraphBodyRecords,
    ) -> Result<internal_models::CompiledNamespaceValue, String> {
        let mut package_roots = self
            .package_roots
            .iter()
            .map(incan_semantics_core::encode_incan_symbol_identity)
            .collect::<Vec<_>>();
        package_roots.sort_unstable();
        let mut published_record = Vec::new();
        if framed && self.call_contracts.is_some() {
            let value = internal_models::GraphNamespaceValue {
                module: self.module.clone(),
                interface: std::mem::take(&mut self.interface),
                identity_proof: std::mem::take(&mut self.identity_proof),
                body_ir: std::mem::take(&mut self.body_ir),
                lowering_inputs: std::mem::take(&mut self.lowering_inputs),
                package_roots: std::mem::take(&mut package_roots),
                call_reads: self.call_reads.clone(),
                call_reads_known: true,
            };
            published_record = internal_models::encode_graph_namespace_value(&value)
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
                interface: self.interface_owner,
                package_roots: self.package_roots.into(),
                call_reads,
                lowering_inputs: self.settled_inputs.into(),
            });
            let owners = &header.lowering_inputs;
            if !owners.windows(2).any(|pair| pair[0].0.path() == pair[1].0.path()) {
                let value_digest = hex::encode(Sha256::digest(&published_record));
                selected.publish_namespace(header, value_digest, value.body_ir, self.executable_scopes);
            }
        }
        Ok(internal_models::CompiledNamespaceValue {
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
        })
    }
}

/// Does either checker product require evidence of its receiver's method membership?
pub(super) fn uses_method_dispatch(fields: &incan_frontend::checker_records::CheckedOwnerRecordFields) -> bool {
    fields.final_value.iter().chain(&fields.local).any(|row| {
        row.first().is_some_and(|value| value == "artifact-call")
            && row.get(2).is_some_and(|value| value == "resolved_method_calls")
    })
}

/// Convert one compiler-produced owner independently so a codec limitation cannot refuse its successful build.
pub(super) fn encoded_body_value(
    module: &str,
    fields: &incan_frontend::checker_records::CheckedOwnerRecordFields,
) -> Result<PendingBodyValue, BodyValueRefusal> {
    let declaration = internal_models::from_native_fields(&fields.declaration)
        .and_then(|record| internal_models::encode_record(&record))
        .map_err(|error| record_refusal("declaration", &fields.declaration, error))?;
    let local = internal_models::from_native_local_fields(&fields.local)
        .and_then(|record| internal_models::encode_record(&record))
        .map_err(|error| record_refusal("local", &fields.local, error))?;
    let final_value = internal_models::from_native_final_fields(&fields.final_value)
        .and_then(|record| internal_models::encode_record(&record))
        .map_err(|error| record_refusal("final", &fields.final_value, error))?;
    let mut dependency_reads = fields
        .dependency_reads
        .iter()
        .map(|read| internal_models::CompiledBodyDependencyRead {
            package: read.package.clone(),
            module: dependency_module(&read.module_path),
            name: read.declaration_name.clone(),
            identity: read.declaration_identity.clone(),
            reference_subject: read.reference_subject.clone(),
        })
        .collect::<Vec<_>>();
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
    Ok(PendingBodyValue {
        module: module.to_owned(),
        name: fields.name.clone(),
        span: fields.span,
        identity: fields.identity.clone(),
        declaration,
        local,
        final_value,
        body_ir: Vec::new(),
        dependency_reads,
        scope_names: Vec::new(),
        restored: false,
        restored_body_ir: false,
        physical_inputs: None,
        coordinates: Vec::new(),
    })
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

/// Render the compiler's canonical package module path in the logical source-key spelling shared with Oven.
fn dependency_module(module_path: &[String]) -> String {
    match module_path {
        [] => "lib".to_owned(),
        [root] if root == "main" => "lib".to_owned(),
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

/// Replace one compiler sidecar with a directory holding one independently bounded Crumb row per file.
fn publish_rows(
    path: &Path,
    rows: Vec<Vec<u8>>,
    import_order: Option<Vec<u8>>,
    methods: Option<Vec<u8>>,
    scopes: BTreeMap<String, Vec<u8>>,
) -> Result<(), String> {
    let parent = path.parent().ok_or("compiled graph output has no parent directory")?;
    std::fs::create_dir_all(parent)
        .map_err(|error| format!("cannot create compiled graph output {}: {error}", parent.display()))?;
    let temporary = path.with_extension(format!("pending-{}", std::process::id()));
    std::fs::create_dir(&temporary)
        .map_err(|error| format!("cannot create compiled graph output {}: {error}", temporary.display()))?;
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
            std::fs::write(&page, value).map_err(|error| format!("cannot write {}: {error}", page.display()))?;
        }
    }
    for (index, row) in rows.into_iter().enumerate() {
        let page = temporary.join(format!("{index:08}.crumb"));
        std::fs::write(&page, row)
            .map_err(|error| format!("cannot write compiled graph output {}: {error}", page.display()))?;
    }
    std::fs::rename(&temporary, path)
        .map_err(|error| format!("cannot publish compiled graph output {}: {error}", path.display()))
}

#[cfg(all(test, unix))]
#[path = "graph_body_output_tests.rs"]
mod tests;
