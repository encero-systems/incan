//! One checking attempt: collect the selected program, analyze it, reach its Loaf declarations, settle its recorded
//! call reads and assemble its Body IR, or name the modules a changed read reopens.

use internal_models_native::library_fact_archive::SignatureDocumentation;

use super::{
    BTreeMap, BTreeSet, BodyIrModule, CanonicalSymbolId, CheckFailure, CheckedProgram, CheckedSourceMetadata,
    CompilationAnalysis, CompilationSession, LibraryManifest, PathBuf, PublicationFacts, RefusalReceipt,
    RetainedNamespaceBody, RootOrigin, RuntimeDependencyContext, RustFactsSetup, UnitDescription, UnitKind,
    callable_products, canonical_lowering_inputs, checked_local_identities, collect_test_entries,
    complete_dependency_context, graph_body_output, library_program_entry, load_loaf_modules, lower_authored_modules,
    program_entrypoints, required_loaf_identities, retained_body_call_requirements, retained_generated_member_owners,
    retained_namespace_bodies, runtime_declarations, settle_lowering_witnesses, validate_module_declarations,
};

#[path = "executable_catalog.rs"]
mod executable_catalog;
#[path = "lowering_inputs.rs"]
mod input_witnesses;
use executable_catalog::executable_capabilities;
use input_witnesses::lowering_inputs;
#[path = "kept_modules.rs"]
mod kept_modules;

pub(super) enum CheckedAttempt {
    Complete(CheckedProgram),
    /// Analysis and owner checking finished without constructing executable bodies.
    Checked,
    ReopenNamespaces(BTreeSet<String>, usize),
    /// Restored modules whose stored namespace refused the restore lowering needed, by source, with the reason.
    RestoreRefused(BTreeMap<String, String>, usize),
    Reopen(
        BTreeMap<String, BTreeSet<String>>,
        Vec<incan_frontend::checker_records::CompletedGraphBody>,
        usize,
    ),
}

/// What every checking attempt of one unit reads, besides the graph records that a reopened attempt updates.
pub(super) struct AttemptRequest<'a> {
    pub(super) unit: &'a UnitDescription,
    pub(super) rust: &'a RustFactsSetup,
    pub(super) resident: bool,
    pub(super) receipt: &'a RefusalReceipt,
    pub(super) graph_body_output: Option<PathBuf>,
    /// Witnesses from this activation, including selectors a completed owner will not look up again on retry.
    pub(super) rust_lookup_capture: Option<incan_frontend::loaf_index::RustLookupCapture>,
    pub(super) collect_codegraph: bool,
    pub(super) inspection: bool,
    /// Check the library's sources for its checked metadata only: no Rust facts and no native verification.
    pub(super) checked_metadata: bool,
    pub(super) test_layout: Option<&'a crate::test_unit::TestLayout>,
    /// A check command's observation. A check stops before lowering, so with one a library publishes its checked
    /// output when checking ends instead of deferring it to native preparation.
    pub(super) observation: Option<&'a std::cell::RefCell<crate::frontend::check_observation::CheckObservation>>,
}

/// Check the selected program and collect the current imports, physical owners and Body IR for this attempt.
pub(super) fn checked_attempt(
    request: &AttemptRequest<'_>,
    graph_body_records: &incan_frontend::checker_records::GraphBodyRecords,
    collected: Option<CollectedAttempt>,
) -> Result<CheckedAttempt, CheckFailure> {
    let unit = request.unit;
    let _invocation = tracing::trace_span!(target: "incan::invocation", "incan_rustc_driver::checked_modules", input = %unit.source.display()).entered();
    let library = unit.kind == UnitKind::Library;
    let collects_codegraph = request.collect_codegraph && (library || request.rust.local_headers.is_some());
    let mut analyzed = analyzed_attempt(request, graph_body_records, collects_codegraph, collected)?;
    if request.observation.is_some() {
        return checked_analysis(request, graph_body_records, analyzed);
    }
    let inputs = match analyzed.prepare_body_inputs(request)? {
        BodyPreparation::Ready(inputs) => inputs,
        BodyPreparation::ReopenNamespaces(sources) => {
            return Ok(CheckedAttempt::ReopenNamespaces(
                sources,
                analyzed.observers.body_evaluations,
            ));
        }
    };
    finish_checked_attempt(request, graph_body_records, analyzed, inputs, collects_codegraph)
}

/// End a check at its analysis boundary. Receiver and callable-input diagnostics match the ordinary source check;
/// only the checker pairs cross publication. Executable inputs and namespace retention belong to a later build.
fn checked_analysis(
    request: &AttemptRequest<'_>,
    records: &incan_frontend::checker_records::GraphBodyRecords,
    mut analyzed: AnalyzedAttempt,
) -> Result<CheckedAttempt, CheckFailure> {
    analyzed
        .session
        .check_analysis_inputs(&analyzed.modules, &mut analyzed.analysis)
        .map_err(|failure| request.receipt.diagnostic(failure))?;
    if let Some(observation) = request.observation {
        let mut observation = observation.borrow_mut();
        observation.warnings = analyzed.analysis.take_warnings();
        let selected = observation.entry_module();
        let entry = selected
            .and_then(|path| {
                analyzed
                    .modules
                    .iter()
                    .find(|module| module.path_segments.as_slice() == path)
            })
            .or_else(|| (request.unit.kind == UnitKind::Program).then(|| &analyzed.modules[analyzed.entry]));
        if let Some(module) = entry {
            let own_main = module.ast.declarations.iter().any(|declaration| {
                matches!(&declaration.node, incan_frontend::ast::Declaration::Function(function) if function.name == "main")
            });
            observation.missing_entry = !own_main
                && library_program_entry(request.unit, analyzed.session.loaves())
                    .ok()
                    .flatten()
                    .is_none();
        }
    }
    analyzed.observers.publish_checking(records, &analyzed.modules)?;
    analyzed
        .session
        .loaves()
        .validate_demands()
        .map_err(|error| error.to_string())?;
    Ok(CheckedAttempt::Checked)
}

/// Settle checked call reads, publish the checked output, then assemble the selected unit and release its
/// pass-owned state.
fn finish_checked_attempt(
    request: &AttemptRequest<'_>,
    graph_body_records: &incan_frontend::checker_records::GraphBodyRecords,
    analyzed: AnalyzedAttempt,
    inputs: CheckedBodyInputs,
    collects_codegraph: bool,
) -> Result<CheckedAttempt, CheckFailure> {
    match published_attempt(request, graph_body_records, analyzed, inputs, collects_codegraph)? {
        PublishedAttempt::Reopen(reopened) => Ok(reopened),
        PublishedAttempt::Published(published) => completed_attempt(request, graph_body_records, *published),
    }
}

/// An attempt whose checked output is published, with what assembling its unit still needs.
struct PublishedParts {
    session: CompilationSession,
    modules: Vec<incan_frontend::ParsedModule>,
    native_documentation: crate::spans::NativeDocumentation,
    tests: Vec<crate::test_unit::CollectedTest>,
    program: ProgramBodies,
    manifest: Option<LibraryManifest>,
    requested: BTreeSet<CanonicalSymbolId>,
    checked_local: BTreeSet<CanonicalSymbolId>,
    runtime_callable_bindings: Vec<incan_semantics_core::body_ir::RuntimeCallableBinding>,
    runtime_binding_scopes: Vec<(String, Vec<String>)>,
    restored: BTreeSet<String>,
    namespace_plan: incan_driver::body_ir::CompilationNamespacePlan,
    string_conversion_contract: incan_semantics_core::body_ir::StringConversionContract,
    capabilities: Vec<incan_semantics_core::authority::CapabilityGrantDeclaration>,
    body_evaluations: usize,
    signature_documentation: Option<Vec<u8>>,
    checked: CheckedPublication,
}

/// An attempt that published its checked output, or one that a changed read or a refused restore sends back.
enum PublishedAttempt {
    Published(Box<PublishedParts>),
    Reopen(CheckedAttempt),
}

/// Settle checked call reads and publish the checked output of the analyzed modules.
fn published_attempt(
    request: &AttemptRequest<'_>,
    graph_body_records: &incan_frontend::checker_records::GraphBodyRecords,
    analyzed: AnalyzedAttempt,
    inputs: CheckedBodyInputs,
    collects_codegraph: bool,
) -> Result<PublishedAttempt, CheckFailure> {
    let unit = request.unit;
    let observes_graph = request.graph_body_output.is_some();
    let CheckedBodyInputs {
        manifest,
        mut requested,
        checked_local,
        runtime_callable_bindings,
        runtime_binding_scopes,
        resolved,
    } = inputs;
    let AnalyzedAttempt {
        session,
        modules,
        native_documentation,
        tests,
        observers,
        mut analysis,
        entry,
    } = analyzed;
    // Retain launch declarations before Body IR consumes the checked module facts.
    let capabilities = executable_capabilities(unit.kind, &modules, &analysis, &session);
    if let Some(observation) = request.observation {
        observation.borrow_mut().warnings = analysis.take_warnings();
    }
    let mut program = ProgramBodies::reaching(resolved, unit, entry);
    let restored = restored_modules(unit, &modules, &analysis);
    let namespace_plan = program.prepare_authored(
        &modules,
        &mut analysis,
        &session,
        request,
        (&mut requested, &checked_local),
        graph_body_records.publishes_namespace_planning(),
        collects_codegraph,
    )?;
    let string_conversion_contract = incan_frontend::body_ir::compilation_string_conversion_contract(
        modules.iter().map(|module| &module.ast),
        session.loaves(),
        &requested,
    )
    .ok_or("unsupported Body IR string conversion contract identity")?;
    let own = program.loaf_modules;
    let settled = settle_call_reads(
        unit,
        &modules,
        &mut program,
        &analysis,
        &restored,
        graph_body_records,
        &observers.graph_body_output,
        observes_graph,
    )?;
    let (reads_by_module, settled_inputs) = match settled {
        SettledReads::Reopen(changed, reads) => {
            let current = observers
                .graph_body_output
                .completed_owners(&modules, &mut program.bodies[own..], &reads)?;
            return Ok(PublishedAttempt::Reopen(CheckedAttempt::Reopen(
                changed,
                current,
                observers.body_evaluations,
            )));
        }
        SettledReads::Settled(reads, inputs) => (reads, inputs),
    };
    let body_evaluations = observers.body_evaluations;
    let (signature_documentation, checked) = observers.publish_with_documentation(
        &modules,
        &mut program.bodies[own..],
        analysis,
        (reads_by_module, settled_inputs),
        graph_body_records,
        &restored,
        session.loaves(),
        observes_graph,
        collects_codegraph,
    )?;
    let checked = match checked {
        Publication::Checked(checked) => checked,
        Publication::RestoreRefused(refused) => {
            return Ok(PublishedAttempt::Reopen(CheckedAttempt::RestoreRefused(
                refused,
                body_evaluations,
            )));
        }
    };
    Ok(PublishedAttempt::Published(Box::new(PublishedParts {
        session,
        modules,
        native_documentation,
        tests,
        program,
        manifest,
        requested,
        checked_local,
        runtime_callable_bindings,
        runtime_binding_scopes,
        restored,
        namespace_plan,
        string_conversion_contract,
        capabilities,
        body_evaluations,
        signature_documentation,
        checked,
    })))
}

/// Assemble the selected unit from a published attempt and release its pass-owned state.
fn completed_attempt(
    request: &AttemptRequest<'_>,
    graph_body_records: &incan_frontend::checker_records::GraphBodyRecords,
    published: PublishedParts,
) -> Result<CheckedAttempt, CheckFailure> {
    let unit = request.unit;
    let package_identity = unit.package.as_str();
    let PublishedParts {
        session,
        modules,
        native_documentation,
        tests,
        mut program,
        mut manifest,
        requested,
        checked_local,
        runtime_callable_bindings,
        runtime_binding_scopes,
        restored,
        namespace_plan,
        string_conversion_contract,
        capabilities,
        body_evaluations,
        signature_documentation,
        checked,
    } = published;
    let CheckedPublication {
        pending_graph_output,
        native_meanings,
        cacheable_bodies,
        member_owners,
        codegraph_analysis,
    } = checked;
    let (graph, retained_namespaces) = program.checked_retention(
        unit,
        &session,
        &modules,
        codegraph_analysis,
        &restored,
        &namespace_plan.rebindings,
        graph_body_records,
        request.resident && unit.kind.is_executable() && !request.inspection,
    )?;
    let authored_declaration_sources = program.complete_entry(
        unit,
        session.loaves(),
        modules,
        manifest.as_mut(),
        string_conversion_contract,
        runtime_callable_bindings,
        runtime_binding_scopes,
        request.receipt,
    )?;
    let checked = AttemptProducts {
        pending_graph_output,
        native_meanings,
        signature_documentation,
        native_documentation,
        authored_declaration_sources,
        body_evaluations,
        cacheable_bodies,
        member_owners,
        retained_namespaces,
        namespace_plan,
        manifest,
        graph,
        tests,
        capabilities,
    };
    let program = checked.into_program(program, &session, requested, &checked_local, package_identity)?;
    session.loaves().validate_demands().map_err(|error| error.to_string())?;
    Ok(CheckedAttempt::Complete(program))
}

/// Check a library once for its checked source metadata: analysis only, with no Body IR and no native products.
pub(super) fn source_metadata_attempt(request: &AttemptRequest<'_>) -> Result<CheckedSourceMetadata, String> {
    let _invocation = tracing::trace_span!(target: "incan::invocation", "incan_rustc_driver::checked_modules", input = %request.unit.source.display()).entered();
    let records = incan_frontend::checker_records::GraphBodyRecords::default();
    let AnalyzedAttempt {
        session,
        modules,
        mut observers,
        analysis,
        entry,
        ..
    } = analyzed_attempt(request, &records, true, None)?;
    let path = modules[entry].file_path.clone();
    super::source_metadata::finish(&session, &path, &modules, &analysis, observers.publication.take())
}

/// An attempt's collected modules, analyzed with every observer watching.
struct AnalyzedAttempt {
    session: CompilationSession,
    modules: Vec<incan_frontend::ParsedModule>,
    native_documentation: crate::spans::NativeDocumentation,
    tests: Vec<crate::test_unit::CollectedTest>,
    observers: AttemptObservers,
    analysis: CompilationAnalysis,
    /// The index of the entry source among `modules`.
    entry: usize,
}

/// Dependency authority selected while the checker's source facts are available.
struct CheckedBodyInputs {
    manifest: Option<LibraryManifest>,
    requested: BTreeSet<CanonicalSymbolId>,
    checked_local: BTreeSet<CanonicalSymbolId>,
    runtime_callable_bindings: Vec<incan_semantics_core::body_ir::RuntimeCallableBinding>,
    runtime_binding_scopes: Vec<(String, Vec<String>)>,
    resolved: incan_frontend::executable_resolution::ResolvedExecutableModules,
}

/// Checked executable inputs, or the retained namespace headers invalidated by a changed dependency binding.
enum BodyPreparation {
    Ready(CheckedBodyInputs),
    ReopenNamespaces(BTreeSet<String>),
}

impl AnalyzedAttempt {
    /// Resolve the declarations the authored Body IR can consume after releasing decoded Rust facts and freed checker
    /// workspace.
    fn prepare_body_inputs(&mut self, request: &AttemptRequest<'_>) -> Result<BodyPreparation, CheckFailure> {
        // The checked facts own the Rust information they use. Dependency discovery reads Loaf declarations.
        self.session.loaves().release_resolved_rust_items();
        if request.graph_body_output.is_some() {
            incan_platform_clock::release_free_heap();
        }
        let _invocation = tracing::trace_span!(
            target: "incan::invocation",
            "incan_rustc_driver::prepare_body_ir_inputs"
        )
        .entered();
        let manifest =
            self.observers
                .checked_manifest(&self.modules, self.entry, request.unit, &self.analysis, &self.session)?;
        let mut requested =
            required_loaf_identities(&self.modules, &self.analysis, &request.unit.package).map_err(String::from)?;
        // A program that links its entry from its project library resolves that entry's published frame as it
        // resolves any linked declaration, so lowering can call it.
        requested.extend(
            library_program_entry(request.unit, self.session.loaves())
                .ok()
                .flatten(),
        );
        let checked_local = checked_local_identities(manifest.as_ref());
        let (runtime_callable_bindings, runtime_binding_scopes) =
            runtime_declarations(&self.session, manifest.as_ref())?;
        let package = request.unit.package.as_str();
        let inheritance = self
            .analysis
            .receiver_selection(&self.modules, package)
            .map_err(|failure| request.receipt.diagnostic(failure))?;
        requested.extend(inheritance.parents().iter().cloned());
        let resolved = match incan_frontend::executable_resolution::resolve_loaf_declarations_for_inheritance(
            self.session.loaves(),
            &requested,
            inheritance.parents(),
            &checked_local,
            &Default::default(),
        ) {
            Ok(resolved) => resolved,
            Err(error) => {
                if let Some(root) =
                    incan_frontend::executable_resolution::stale_namespace_requirement(&error, self.session.loaves())
                {
                    let sources = self
                        .analysis
                        .namespaces_requiring(root)
                        .map(str::to_owned)
                        .collect::<BTreeSet<_>>();
                    if !sources.is_empty() {
                        return Ok(BodyPreparation::ReopenNamespaces(sources));
                    }
                }
                let error = incan_driver::body_ir::BodyIrError::LoafDeclaration(error);
                return Err(CheckFailure::Refused(
                    super::executable_diagnostics::checked_requirement(
                        error,
                        &self.modules,
                        &self.analysis,
                        &[],
                        self.entry,
                    ),
                ));
            }
        };
        self.analysis
            .validate_receiver_inheritance(
                &inheritance,
                &self.modules,
                &resolved.modules,
                (request.unit.kind == UnitKind::Library).then_some(package),
            )
            .map_err(|failure| request.receipt.diagnostic(failure))?;
        Ok(BodyPreparation::Ready(CheckedBodyInputs {
            manifest,
            requested,
            checked_local,
            runtime_callable_bindings,
            runtime_binding_scopes,
            resolved,
        }))
    }
}

/// Collect the attempt's modules, analyze them with every observer watching, and validate their declarations.
fn analyzed_attempt(
    request: &AttemptRequest<'_>,
    graph_body_records: &incan_frontend::checker_records::GraphBodyRecords,
    collect_codegraph: bool,
    collected: Option<CollectedAttempt>,
) -> Result<AnalyzedAttempt, CheckFailure> {
    let AttemptRequest {
        unit,
        rust,
        resident,
        receipt,
        inspection,
        checked_metadata,
        ..
    } = *request;
    let CollectedAttempt {
        path,
        mut session,
        modules,
        native_documentation,
        tests,
        publication,
    } = match collected {
        Some(collected) => collected,
        None => collect_attempt_modules(
            AttemptSession {
                unit,
                rust,
                resident,
                receipt,
                inspection,
                checked_metadata,
                test_layout: request.test_layout,
                document: request
                    .observation
                    .and_then(|observation| observation.borrow().document_module(&request.unit.source)),
            },
            graph_body_records,
        )?,
    };
    let library = unit.kind == UnitKind::Library;
    if let Some(capture) = &request.rust_lookup_capture {
        session.capture_rust_lookup_witnesses(capture);
    }
    let mut observers = AttemptObservers {
        callable_products: callable_products::CallableProducts::prepare(unit, &mut session),
        // A library compiled with records publishes the full output a program does; without them, its owner census.
        graph_body_output: graph_body_output::GraphBodyOutput::prepare(
            request.graph_body_output.clone(),
            unit.project_root.clone(),
            library && graph_body_records.is_empty(),
        )?,
        publication,
        signature_documentation: SignatureDocumentation::new(),
        native_meanings: Default::default(),
        defer_native_output: library && request.observation.is_none(),
        body_evaluations: 0,
        retained_meanings: Vec::new(),
    };
    let imports = {
        let _invocation =
            tracing::trace_span!(target: "incan::invocation", "incan_rustc_driver::prepare_source_module_imports")
                .entered();
        std::sync::Arc::new(incan_driver::modules::SourceModuleImports::new(
            &modules,
            session.own_standard_package(),
        ))
    };
    if let Some(observation) = request.observation {
        observation
            .borrow_mut()
            .reach_from(&unit.project_root, &modules, &imports)?;
    }
    let analyzed = observers.analyze(
        AttemptSources {
            unit,
            path: &path,
            modules: &modules,
            imports: &imports,
        },
        &session,
        graph_body_records,
        collect_codegraph,
        receipt,
        request.observation,
    );
    let analysis = match analyzed {
        Ok(analysis) => analysis,
        Err(FailedAnalysis { failure, partial }) => {
            // A failed check keeps what it checked of the modules that neither failed nor read a failed one.
            if let (Some(partial), CheckFailure::Diagnostics(diagnostics)) = (partial, &failure) {
                let kept = kept_modules::KeptModules {
                    session,
                    modules,
                    native_documentation,
                    observers,
                    imports: &imports,
                    entry_path: &path,
                };
                kept.publish(request, graph_body_records, collect_codegraph, *partial, diagnostics);
            }
            return Err(failure);
        }
    };
    let entry = modules
        .iter()
        .position(|module| module.file_path == path)
        .ok_or("entry module is missing")?;
    validate_module_declarations(&modules, &analysis).inspect_err(|_| receipt.deterministic())?;
    Ok(AnalyzedAttempt {
        session,
        modules,
        native_documentation,
        tests,
        observers,
        analysis,
        entry,
    })
}

/// The project-relative modules with a checked namespace in the selected graph.
fn restored_modules(
    unit: &UnitDescription,
    modules: &[incan_frontend::ParsedModule],
    analysis: &CompilationAnalysis,
) -> BTreeSet<String> {
    modules
        .iter()
        .filter(|module| analysis.namespace_admitted(&module.file_path))
        .filter_map(|module| crate::frontend::source_keys::source_key(&unit.project_root, &module.file_path))
        .collect()
}

/// How one attempt opens its session and selects its sources.
struct AttemptSession<'a> {
    unit: &'a UnitDescription,
    rust: &'a RustFactsSetup,
    resident: bool,
    receipt: &'a RefusalReceipt,
    inspection: bool,
    checked_metadata: bool,
    test_layout: Option<&'a crate::test_unit::TestLayout>,
    /// The module whose tokens are retained for the editor document a check reports, if it reports one.
    document: Option<PathBuf>,
}

/// An attempt's resolved entry, open session, collected modules and tests, and its library publication.
pub(in crate::frontend) struct CollectedAttempt {
    path: PathBuf,
    session: CompilationSession,
    modules: Vec<incan_frontend::ParsedModule>,
    native_documentation: crate::spans::NativeDocumentation,
    tests: Vec<crate::test_unit::CollectedTest>,
    publication: Option<PublicationFacts>,
}

impl CollectedAttempt {
    /// Lend the same source modules to the declaration projector and subsequent body checking.
    pub(in crate::frontend) fn modules(&self) -> &[incan_frontend::ParsedModule] {
        &self.modules
    }

    /// Lend the checked projection to the mixed compiler before rustc chooses its crate disambiguator.
    pub(in crate::frontend) fn native_documentation(&self) -> &crate::spans::NativeDocumentation {
        &self.native_documentation
    }

    /// Lend the admitted Loaves that own the written signatures' imported types.
    pub(in crate::frontend) fn loaves(&self) -> &std::sync::Arc<incan_frontend::loaf_index::LoafIndex> {
        self.session.loaves()
    }

    /// Admit the local crate's now resolved native declarations before the first body is checked.
    pub(in crate::frontend) fn bind_local_headers(mut self, rust: &RustFactsSetup) -> Self {
        if let Some(headers) = &rust.local_headers {
            self.session.admit_local_rust_headers(std::sync::Arc::clone(headers));
        }
        self
    }
}

/// Open the ordinary compilation's sources before rustc resolves the crate that will supply its Rust headers.
pub(super) fn collect_mixed_sources(
    request: &AttemptRequest<'_>,
    graph_body_records: &incan_frontend::checker_records::GraphBodyRecords,
) -> Result<CollectedAttempt, String> {
    collect_attempt_modules(
        AttemptSession {
            unit: request.unit,
            rust: request.rust,
            resident: request.resident,
            receipt: request.receipt,
            inspection: false,
            checked_metadata: false,
            test_layout: request.test_layout,
            document: None,
        },
        graph_body_records,
    )
    .map_err(String::from)
}
/// Resolve the source, open the session for its unit, and collect its modules, test entries included.
fn collect_attempt_modules(
    attempt: AttemptSession<'_>,
    graph_body_records: &incan_frontend::checker_records::GraphBodyRecords,
) -> Result<CollectedAttempt, CheckFailure> {
    let AttemptSession {
        unit,
        rust,
        resident,
        receipt,
        inspection,
        checked_metadata,
        test_layout,
        document,
    } = attempt;
    let path = incan_loaf_names::physical(&unit.source)
        .map_err(|error| format!("cannot resolve source {}: {error}", unit.source.display()))?;
    // The resident process already keeps immutable readings. Its full canonical index needs no on-disk lookup
    // footprint, whose directory census would otherwise be repeated before and after every source edit. Checked
    // metadata reads the source graph alone, so it opens no Rust facts.
    let mut session = if checked_metadata {
        CompilationSession::for_checked_metadata(unit, rust)
    } else {
        let session = if resident {
            CompilationSession::new(unit)
        } else {
            CompilationSession::for_native_program(unit)
        };
        session.and_then(|session| session.with_rust_facts(rust))
    }
    .map_err(|error| error.to_string())?;
    session.set_graph_body_records(graph_body_records.clone());
    if let Some(module) = document {
        session.retain_document_tokens_of(module);
    }
    let (mut modules, publication) =
        super::library_sources::collect_attempt(&path, &session, receipt, inspection, checked_metadata)?;
    session
        .resolve_rust_facts(&modules)
        .map_err(|error| error.to_string())?;
    let local;
    let layout = match test_layout {
        Some(staged) => staged,
        None => {
            local = crate::test_unit::TestLayout::from(crate::test_unit::collect(unit, &session)?);
            &local
        }
    };
    // Spans and checking borrow the same generated sources for the chosen test partition.
    crate::spans::retain_checked_source_refs(&layout.sources)?;
    if layout.sources.contains_key(&path) {
        modules =
            collect_test_entries(&path, &layout.sources, &session).map_err(|failure| receipt.diagnostic(failure))?;
        session
            .resolve_rust_facts(&modules)
            .map_err(|error| error.to_string())?;
    }
    let native_documentation = if unit.kind == UnitKind::Library {
        native_source_positions(&modules)?
    } else {
        BTreeMap::new()
    };
    Ok(CollectedAttempt {
        path,
        session,
        modules,
        native_documentation,
        tests: layout.tests.clone(),
        publication,
    })
}

/// Relate retained native positions to the exact parsed source. Mixed and standalone sessions borrow the same map.
fn native_source_positions(
    modules: &[incan_frontend::ParsedModule],
) -> Result<crate::spans::NativeDocumentation, String> {
    modules
        .iter()
        .map(|module| {
            let docs = incan_frontend::api_metadata::native_documentation_spans(&module.ast);
            let positions = incan_semantics_core::native_positions::NativePositionMap::from_checked_source(
                &module.source,
                docs.into_iter().map(|span| span.start..span.end),
                module.native_trivia.iter().map(|span| span.start..span.end),
            )
            .map_err(|error| format!("{}: {error}", module.file_path.display()))?;
            Ok((module.file_path.to_string_lossy().into_owned(), positions))
        })
        .collect()
}

/// The attempt's source graph: its unit, entry, modules and their imports.
struct AttemptSources<'a> {
    unit: &'a UnitDescription,
    path: &'a PathBuf,
    modules: &'a [incan_frontend::ParsedModule],
    imports: &'a std::sync::Arc<incan_driver::modules::SourceModuleImports>,
}

impl AttemptSources<'_> {
    /// The project-relative sources a module imports, sorted and without repeats.
    fn project_dependencies(&self, index: usize) -> Vec<String> {
        let mut dependencies = self
            .imports
            .dependencies(index)
            .iter()
            .filter_map(|&dependency| {
                crate::frontend::source_keys::source_key(&self.unit.project_root, &self.modules[dependency].file_path)
            })
            .collect::<Vec<_>>();
        dependencies.sort();
        dependencies.dedup();
        dependencies
    }
}

include!("attempt_observers.rs");

/// Checked witnesses needed after graph publication, including analysis only for the optional codegraph.
struct CheckedPublication {
    pending_graph_output: Option<graph_body_output::GraphBodyOutput>,
    native_meanings: incan_lowering::AdmittedNativeMeanings,
    cacheable_bodies: Vec<(incan_semantics_core::CompilerNodeId, String)>,
    member_owners: BTreeMap<CanonicalSymbolId, String>,
    codegraph_analysis: Option<CompilationAnalysis>,
}

/// What publishing an attempt gives: its checked witnesses, or the restored modules whose stored namespace refused the
/// restore lowering needed, by source, with the reason, before anything was published.
enum Publication {
    Checked(CheckedPublication),
    RestoreRefused(BTreeMap<String, String>),
}

/// The Body IR modules an attempt lowers: the Loaf declarations it reaches first, then its own modules.
struct ProgramBodies {
    bodies: Vec<BodyIrModule>,
    files: Vec<String>,
    sources: Vec<String>,
    /// The number of reached Loaf modules at the front of `bodies`.
    loaf_modules: usize,
    entry: usize,
    package_versions: BTreeMap<String, String>,
    diagnostics: incan_semantics_core::executable_representation::ExecutableDiagnosticFacts,
    layout_admissions: incan_frontend::executable_resolution::LinkedLayoutAdmissions,
    checked_callables: incan_frontend::executable_resolution::PublishedCallableRanges,
    reached_loaves: BTreeMap<String, Vec<Vec<CanonicalSymbolId>>>,
    namespace_planning: crate::frontend::namespace_preparation::SelectedNamespaces,
}

impl ProgramBodies {
    /// Assemble authored declarations with exact retained planning handles before completing package call roots.
    fn prepare_authored(
        &mut self,
        modules: &[incan_frontend::ParsedModule],
        analysis: &mut CompilationAnalysis,
        session: &CompilationSession,
        request: &AttemptRequest<'_>,
        (requested, checked_local): (&mut BTreeSet<CanonicalSymbolId>, &BTreeSet<CanonicalSymbolId>),
        publishes_planning: bool,
        collects_codegraph: bool,
    ) -> Result<incan_driver::body_ir::CompilationNamespacePlan, CheckFailure> {
        self.namespace_planning = modules
            .iter()
            .filter_map(|module| {
                let path = &module.file_path;
                Some((path.clone(), std::sync::Arc::clone(analysis.namespace_planning(path)?)))
            })
            .collect();
        // A program defers its restored namespaces' executable payloads to lowering, which reads each on first use;
        // a check, which lowers nothing, never reads them, whatever its unit kind.
        let defer_executables = (request.unit.kind == UnitKind::Program || request.observation.is_some())
            && !request.inspection
            && request.graph_body_output.is_some()
            && publishes_planning
            && std::env::var_os(crate::frontend::REFUSAL_REPORT).is_none();
        let plan = lower_authored_modules(
            modules,
            analysis,
            session,
            &mut self.bodies,
            &mut self.files,
            request.receipt,
            defer_executables,
            collects_codegraph,
        )?;
        self.reach_retained_calls(
            modules,
            analysis,
            session,
            request.unit.package.as_str(),
            requested,
            checked_local,
            &plan.rebindings,
        )?;
        Ok(plan)
    }

    /// The declarations the program reaches in its Loaves, ahead of its own modules; `entry` indexes those modules.
    fn reaching(
        resolved: incan_frontend::executable_resolution::ResolvedExecutableModules,
        unit: &UnitDescription,
        entry: usize,
    ) -> Self {
        let mut package_versions = resolved.package_versions;
        package_versions.insert(unit.package.clone(), unit.version.clone());
        let bodies = resolved.modules;
        // Loaf declarations retain canonical spans but carry no source text. Do not attribute those spans to the entry.
        let files = bodies
            .iter()
            .map(|module| module.module_id.path().to_owned())
            .collect::<Vec<_>>();
        let loaf_modules = bodies.len();
        Self {
            sources: vec![String::new(); loaf_modules],
            files,
            bodies,
            loaf_modules,
            entry: entry + loaf_modules,
            package_versions,
            diagnostics: resolved.diagnostics,
            layout_admissions: resolved.layout_admissions,
            checked_callables: resolved.checked_callables,
            reached_loaves: resolved.entries,
            namespace_planning: BTreeMap::new(),
        }
    }

    /// Reach the Loaf declarations that retained bodies call but the checked modules did not request, keeping the
    /// lowered own modules after the reloaded Loaf modules.
    fn reach_retained_calls(
        &mut self,
        modules: &[incan_frontend::ParsedModule],
        analysis: &CompilationAnalysis,
        session: &CompilationSession,
        package_identity: &str,
        requested: &mut BTreeSet<CanonicalSymbolId>,
        checked_local: &BTreeSet<CanonicalSymbolId>,
        rebound: &incan_driver::body_ir::NamespaceRebindings,
    ) -> Result<(), String> {
        let retained_calls =
            tracing::trace_span!(target: "incan::invocation", "incan_rustc_driver::recover_retained_call_requirements")
                .entered();
        let owners = retained_generated_member_owners(modules, analysis, &self.bodies[..self.loaf_modules])?;
        let retained_requirements = retained_body_call_requirements(
            self.bodies[self.loaf_modules..]
                .iter()
                .zip(&self.files[self.loaf_modules..]),
            package_identity,
            &owners,
            &self.namespace_planning,
            rebound,
        )?;
        drop(retained_calls);
        if retained_requirements
            .iter()
            .all(|identity| requested.contains(identity))
        {
            return Ok(());
        }
        requested.extend(retained_requirements);
        let authored = &self.bodies[self.loaf_modules..];
        let resolved = load_loaf_modules(session.loaves(), requested, checked_local, &self.layout_admissions).map_err(
            |error| {
                super::executable_diagnostics::checked_requirement(
                    error,
                    modules,
                    analysis,
                    authored,
                    self.entry - self.loaf_modules,
                )
            },
        )?;
        self.layout_admissions.extend(resolved.layout_admissions);
        self.checked_callables = resolved.checked_callables;
        self.package_versions.extend(resolved.package_versions);
        self.diagnostics = resolved.diagnostics;
        self.reached_loaves = resolved.entries;
        let mut authored = self.bodies.split_off(self.loaf_modules);
        let authored_files = self.files.split_off(self.loaf_modules);
        self.entry = self.entry - self.loaf_modules + resolved.modules.len();
        let mut dependency_modules = resolved.modules;
        super::inheritance::retain_provider_receivers(&mut self.bodies, &mut dependency_modules);
        self.bodies = dependency_modules;
        self.loaf_modules = self.bodies.len();
        self.files = self
            .bodies
            .iter()
            .map(|module| module.module_id.path().to_owned())
            .chain(authored_files)
            .collect();
        self.sources = vec![String::new(); self.loaf_modules];
        self.bodies.append(&mut authored);
        Ok(())
    }

    /// The library codegraph a collecting attempt encodes, and the namespace bodies a resident program retains.
    fn checked_retention(
        &mut self,
        unit: &UnitDescription,
        session: &CompilationSession,
        modules: &[incan_frontend::ParsedModule],
        codegraph_analysis: Option<CompilationAnalysis>,
        restored: &BTreeSet<String>,
        rebound: &incan_driver::body_ir::NamespaceRebindings,
        graph_body_records: &incan_frontend::checker_records::GraphBodyRecords,
        retain_namespaces: bool,
    ) -> Result<(Option<Vec<u8>>, Vec<RetainedNamespaceBody>), String> {
        let own = self.loaf_modules;
        let graph = if let Some(analysis) = codegraph_analysis {
            Some(checked_codegraph(
                unit,
                session,
                modules,
                &analysis,
                &mut self.bodies[own..],
            )?)
        } else {
            None
        };
        let retained = if retain_namespaces {
            retained_namespace_bodies(
                modules,
                &self.bodies[own..],
                restored,
                rebound,
                graph_body_records,
                &unit.project_root,
                self.entry - own,
            )
        } else {
            Vec::new()
        };
        Ok((graph, retained))
    }

    /// Complete the entry module with the program's entry points and its program-wide conversion and runtime
    /// declarations, carrying the authored declarations and texts into publication.
    fn complete_entry(
        &mut self,
        unit: &UnitDescription,
        loaves: &incan_frontend::loaf_index::LoafIndex,
        modules: Vec<incan_frontend::ParsedModule>,
        manifest: Option<&mut LibraryManifest>,
        string_conversion_contract: incan_semantics_core::body_ir::StringConversionContract,
        runtime_callable_bindings: Vec<incan_semantics_core::body_ir::RuntimeCallableBinding>,
        runtime_binding_scopes: Vec<(String, Vec<String>)>,
        receipt: &RefusalReceipt,
    ) -> Result<incan_frontend::library_manifest::compiler_records::AuthoredDeclarationSources, String> {
        let authored_sources = if let Some(manifest) = manifest {
            crate::rust_caller_defaults::publish(manifest, &modules, &self.bodies[self.loaf_modules..]);
            super::library_sources::authored_declaration_sources(unit, &modules)?
        } else {
            Default::default()
        };
        self.sources.extend(modules.into_iter().map(|module| module.source));
        let program_entrypoints = program_entrypoints(unit, loaves, &self.bodies, &self.files, receipt)?;
        let entry_module = self
            .bodies
            .get_mut(self.entry)
            .ok_or("selected Body IR entry is missing")?;
        entry_module.program_entrypoints = program_entrypoints;
        entry_module.string_conversion_contract = string_conversion_contract;
        entry_module.runtime_callable_bindings = runtime_callable_bindings;
        entry_module.runtime_binding_scopes = runtime_binding_scopes;
        Ok(authored_sources)
    }
}

/// Settled call reads by module, or the modules whose recorded reads changed and must reopen, with the reads.
enum SettledReads {
    Reopen(
        BTreeMap<String, BTreeSet<String>>,
        BTreeMap<String, Vec<incan_frontend::body_ir::SettledCallRead>>,
    ),
    Settled(
        BTreeMap<String, Vec<incan_frontend::body_ir::SettledCallRead>>,
        Option<incan_frontend::body_ir::SettledCallInputs>,
    ),
}

/// The request's already compared call reads and the current suppliers needed to publish new rows.
type SettledCallInputs = (
    BTreeMap<String, Vec<incan_frontend::body_ir::SettledCallRead>>,
    Option<incan_frontend::body_ir::SettledCallInputs>,
);

/// Compare each module's recorded call reads with this attempt's checked bodies.
fn settle_call_reads(
    unit: &UnitDescription,
    modules: &[incan_frontend::ParsedModule],
    program: &mut ProgramBodies,
    analysis: &CompilationAnalysis,
    restored: &BTreeSet<String>,
    graph_body_records: &incan_frontend::checker_records::GraphBodyRecords,
    graph_body_output: &graph_body_output::GraphBodyOutput,
    observes_graph: bool,
) -> Result<SettledReads, String> {
    let mut reads_by_module = BTreeMap::new();
    if !observes_graph && graph_body_records.is_empty() {
        return Ok(SettledReads::Settled(reads_by_module, None));
    }
    let _invocation =
        tracing::trace_span!(target: "incan::invocation", "incan_rustc_driver::settle_checked_call_inputs").entered();
    let previous = modules
        .iter()
        .map(|module| {
            let Some(source) = crate::frontend::source_keys::source_key(&unit.project_root, &module.file_path) else {
                return Ok(None);
            };
            let replayed = restored.contains(&source);
            let reads = if replayed {
                graph_body_records.settled_call_reads(&source)?
            } else {
                graph_body_records.selected_call_reads(&source)?
            };
            Ok(Some((source, replayed, reads)))
        })
        .collect::<Result<Vec<_>, incan_frontend::body_ir::SettledCallError>>()?;
    let demanded = modules
        .iter()
        .filter_map(|module| analysis.type_info_for_path(&module.file_path))
        .flat_map(incan_frontend::typechecker::TypeCheckInfo::call_overlap_targets)
        .filter(|target| {
            matches!(&target.origin, incan_semantics_core::SymbolOrigin::Package { library, .. } if library != &unit.package)
        })
        .collect();
    let retained = previous
        .iter()
        .flatten()
        .flat_map(|(_, _, reads)| reads.iter().map(|read| read.target.as_str()))
        .filter(|target| incan_frontend::body_ir::SettledCallInputs::is_loaf_target(target))
        .collect();
    let (providers, own_bodies) = program.bodies.split_at_mut(program.loaf_modules);
    let mut access = incan_frontend::body_ir::SettledCallInputs::with_loaf_suppliers(
        own_bodies,
        providers,
        &demanded,
        &retained,
        |id| {
            let incan_semantics_core::SymbolOrigin::Module(module) = &id.origin else {
                return None;
            };
            analysis
                .type_info_for_module_path(module)?
                .declarations
                .source_identities
                .get(id)
        },
    )?;
    access.retain_stored_callable_contracts(own_bodies, analysis.stored_callable_contracts())?;
    let mut changed: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for ((previous, lowered), module) in previous.into_iter().zip(own_bodies).zip(modules) {
        let Some((source, replayed, reads)) = previous else {
            continue;
        };
        for read in &reads {
            if !access.matches(read) {
                changed.entry(source.clone()).or_default().insert(read.reader.clone());
            }
        }
        let reads = if replayed {
            reads
        } else if let Some(info) = analysis.type_info_for_path(&module.file_path) {
            access.reads_with_storage(lowered, info)
        } else {
            access.reads(lowered)
        };
        reads_by_module.insert(source, reads);
    }
    if !changed.is_empty() {
        return Ok(SettledReads::Reopen(changed, reads_by_module));
    }
    let settled_inputs = graph_body_output.requests_contracts().then_some(access);
    Ok(SettledReads::Settled(reads_by_module, settled_inputs))
}

/// Encode the admitted Incan declarations and bodies for a caller requesting a complete unit graph.
fn checked_codegraph(
    unit: &UnitDescription,
    session: &CompilationSession,
    modules: &[incan_frontend::ParsedModule],
    analysis: &CompilationAnalysis,
    own_bodies: &mut [BodyIrModule],
) -> Result<Vec<u8>, String> {
    let records =
        incan_driver::inspect::codegraph::collect_checked_unit_codegraph(unit, session, modules, analysis, own_bodies);
    session.loaves().validate_demands().map_err(|error| error.to_string())?;
    incan_codegraph::artifact::encode_graph(&records, &unit.project_root).map_err(|error| {
        format!(
            "cannot encode the codegraph of {}: {error}",
            unit.project_root.display()
        )
    })
}

/// What a complete attempt produced besides its Body IR modules.
struct AttemptProducts {
    pending_graph_output: Option<graph_body_output::GraphBodyOutput>,
    native_meanings: incan_lowering::AdmittedNativeMeanings,
    authored_declaration_sources: incan_frontend::library_manifest::compiler_records::AuthoredDeclarationSources,
    signature_documentation: Option<Vec<u8>>,
    native_documentation: crate::spans::NativeDocumentation,
    capabilities: Vec<incan_semantics_core::authority::CapabilityGrantDeclaration>,
    body_evaluations: usize,
    cacheable_bodies: Vec<(incan_semantics_core::CompilerNodeId, String)>,
    member_owners: BTreeMap<CanonicalSymbolId, String>,
    retained_namespaces: Vec<RetainedNamespaceBody>,
    namespace_plan: incan_driver::body_ir::CompilationNamespacePlan,
    manifest: Option<LibraryManifest>,
    graph: Option<Vec<u8>>,
    tests: Vec<crate::test_unit::CollectedTest>,
}

impl AttemptProducts {
    /// The checked program, with its runtime dependency context completed from the requested Loaf identities.
    fn into_program(
        self,
        program: ProgramBodies,
        session: &CompilationSession,
        requested: BTreeSet<CanonicalSymbolId>,
        checked_local: &BTreeSet<CanonicalSymbolId>,
        package_identity: &str,
    ) -> Result<CheckedProgram, String> {
        let _dependency_context =
            tracing::trace_span!(target: "incan::invocation", "incan_rustc_driver::complete_checked_dependency_context")
                .entered();
        complete_dependency_context(
            CheckedProgram {
                pending_graph_output: self.pending_graph_output,
                native_meanings: self.native_meanings,
                signature_documentation: self.signature_documentation,
                authored_declaration_sources: self.authored_declaration_sources,
                native_documentation: self.native_documentation.into(),
                body_evaluations: self.body_evaluations,
                cacheable_bodies: self.cacheable_bodies,
                member_owners: self.member_owners,
                retained_namespaces: self.retained_namespaces,
                namespace_planning: program.namespace_planning,
                rebound_calls: self.namespace_plan.rebindings,
                deferred_namespaces: self.namespace_plan.executables,
                authored_callable_start: None,
                dependencies: RuntimeDependencyContext {
                    loaves: std::sync::Arc::clone(session.loaves()),
                    requested: requested.clone(),
                    origins: requested
                        .iter()
                        .map(|identity| (identity.clone(), RootOrigin::Source))
                        .collect(),
                    checked_local: checked_local.clone(),
                    package_versions: program.package_versions,
                    diagnostics: std::sync::Arc::new(program.diagnostics),
                    layout_admissions: program.layout_admissions,
                    checked_callables: program.checked_callables,
                    package: package_identity.to_owned(),
                    layout_modules: Vec::new(),
                },
                modules: program.bodies,
                sources: program.sources,
                files: program.files,
                captured_source_paths: session.take_captured_source_paths().map_err(|error| error.message)?,
                entry: program.entry,
                own: program.loaf_modules,
                dependency_modules: program.loaf_modules,
                reached_loaves: program.reached_loaves,
                manifest: self.manifest,
                graph: self.graph,
                tests: self.tests,
                capabilities: self.capabilities,
            },
            session.loaves(),
            requested,
            package_identity,
            checked_local,
        )
    }
}
