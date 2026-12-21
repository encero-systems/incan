//! One checking attempt: collect the selected program, analyze it, reach its Loaf declarations, settle its recorded
//! call reads and assemble its Body IR, or name the modules a changed read reopens.

use internal_models_native::library_fact_archive::SignatureDocumentation;

use super::{
    BTreeMap, BTreeSet, BodyIrModule, CanonicalSymbolId, CheckedProgram, CheckedSourceMetadata, CompilationAnalysis,
    CompilationSession, LibraryManifest, PathBuf, PublicationFacts, RefusalReceipt, RetainedNamespaceBody, RootOrigin,
    RuntimeDependencyContext, RustFactsSetup, UnitDescription, UnitKind, callable_products, canonical_lowering_inputs,
    checked_local_identities, collect_test_entries, complete_dependency_context, graph_body_output, load_loaf_modules,
    lower_authored_modules, program_entrypoints, required_loaf_identities, retained_body_call_requirements,
    retained_generated_member_owners, retained_namespace_bodies, runtime_declarations, settle_lowering_witnesses,
    validate_module_declarations,
};

pub(super) enum CheckedAttempt {
    Complete(CheckedProgram),
    ReopenNamespaces(BTreeSet<String>, usize),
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
}

/// Check the selected program and collect the current imports, physical owners and Body IR for this attempt.
pub(super) fn checked_attempt(
    request: &AttemptRequest<'_>,
    graph_body_records: &incan_frontend::checker_records::GraphBodyRecords,
    collected: Option<CollectedAttempt>,
) -> Result<CheckedAttempt, String> {
    let unit = request.unit;
    let _invocation = tracing::trace_span!(target: "incan::invocation", "incan_rustc_driver::checked_modules", input = %unit.source.display()).entered();
    let library = unit.kind == UnitKind::Library;
    let collects_codegraph = request.collect_codegraph && (library || request.rust.local_headers.is_some());
    let mut analyzed = analyzed_attempt(request, graph_body_records, collects_codegraph, collected)?;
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

/// Settle checked call reads before assembling the selected unit and releasing its pass-owned state.
fn finish_checked_attempt(
    request: &AttemptRequest<'_>,
    graph_body_records: &incan_frontend::checker_records::GraphBodyRecords,
    analyzed: AnalyzedAttempt,
    inputs: CheckedBodyInputs,
    collects_codegraph: bool,
) -> Result<CheckedAttempt, String> {
    let unit = request.unit;
    let package_identity = unit.package.as_str();
    let observes_graph = request.graph_body_output.is_some();
    let CheckedBodyInputs {
        mut manifest,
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
            return Ok(CheckedAttempt::Reopen(changed, current, observers.body_evaluations));
        }
        SettledReads::Settled(reads, inputs) => (reads, inputs),
    };
    let capabilities = executable_capabilities(unit.kind, &modules, &analysis, &session);
    let body_evaluations = observers.body_evaluations;
    let (signature_documentation, checked) = observers.publish_with_documentation(
        &modules,
        &mut program.bodies[own..],
        analysis,
        (reads_by_module, settled_inputs),
        graph_body_records,
        &restored,
        observes_graph,
        collects_codegraph,
    )?;
    let CheckedPublication {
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
        request.resident && unit.kind == UnitKind::Program && !request.inspection,
    )?;
    let authored_declaration_sources = program.complete_entry(
        unit,
        modules,
        manifest.as_mut(),
        string_conversion_contract,
        runtime_callable_bindings,
        runtime_binding_scopes,
    )?;
    let checked = AttemptProducts {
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

/// Retain the checked capability declarations needed for policy resolution on executable units.
fn executable_capabilities(
    kind: UnitKind,
    modules: &[incan_frontend::parsed_module::ParsedModule],
    analysis: &CompilationAnalysis,
    session: &CompilationSession,
) -> Vec<incan_semantics_core::authority::CapabilityGrantDeclaration> {
    if kind == UnitKind::Library {
        return Vec::new();
    }
    let loaves = session.loaves();
    let runtime_package = incan_lang::lang::stdlib::STDLIB_NAMESPACES
        .iter()
        .find(|entry| entry.name == incan_lang::lang::stdlib::STDLIB_RUNTIME)
        .and_then(|entry| entry.package);
    let runtime = runtime_package.and_then(|package| loaves.manifest(package));
    let manifests = runtime.into_iter().chain(
        loaves
            .provider_operation_entries()
            .map(|entry| entry.artifact.manifest.as_ref()),
    );
    let mut selected = BTreeMap::new();
    for manifest in manifests {
        for checked in &manifest.contract_metadata.provider.capability_declarations {
            selected
                .entry(checked.identity.clone())
                .or_insert_with(|| checked.clone());
        }
        for operation in &manifest.contract_metadata.provider.operation_descriptors {
            if let Some(checked) = loaves.capability_declaration(&operation.required_capability) {
                selected
                    .entry(checked.identity.clone())
                    .or_insert_with(|| checked.clone());
            }
        }
    }
    for module in modules {
        if let Some(info) = analysis.type_info_for_path(&module.file_path) {
            for checked in info.declarations.capabilities.values() {
                selected
                    .entry(checked.capability.clone())
                    .or_insert_with(|| checked.grant_declaration(checked.capability.clone()));
            }
        }
    }
    selected.into_values().collect()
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
    fn prepare_body_inputs(&mut self, request: &AttemptRequest<'_>) -> Result<BodyPreparation, String> {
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
        let mut requested = required_loaf_identities(&self.modules, &self.analysis, &request.unit.package)?;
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
                return Err(super::executable_diagnostics::checked_requirement(
                    error,
                    &self.modules,
                    &self.analysis,
                    &[],
                    self.entry,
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
) -> Result<AnalyzedAttempt, String> {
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
        body_evaluations: 0,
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
    let analysis = observers.analyze(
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
    )?;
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
        .filter_map(|module| module.file_path.strip_prefix(&unit.project_root).ok())
        .map(|path| path.to_string_lossy().into_owned())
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
        },
        graph_body_records,
    )
}
/// Resolve the source, open the session for its unit, and collect its modules, test entries included.
fn collect_attempt_modules(
    attempt: AttemptSession<'_>,
    graph_body_records: &incan_frontend::checker_records::GraphBodyRecords,
) -> Result<CollectedAttempt, String> {
    let AttemptSession {
        unit,
        rust,
        resident,
        receipt,
        inspection,
        checked_metadata,
        test_layout,
    } = attempt;
    let path = unit
        .source
        .canonicalize()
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
                self.modules[dependency]
                    .file_path
                    .strip_prefix(&self.unit.project_root)
                    .ok()
                    .map(|path| path.to_string_lossy().into_owned())
            })
            .collect::<Vec<_>>();
        dependencies.sort();
        dependencies.dedup();
        dependencies
    }
}

/// What observes each module as the session checks it: callable products, graph output and library publication.
struct AttemptObservers {
    signature_documentation: SignatureDocumentation,
    callable_products: callable_products::CallableProducts,
    graph_body_output: graph_body_output::GraphBodyOutput,
    publication: Option<PublicationFacts>,
    /// The concrete callable bodies checked in this attempt.
    body_evaluations: usize,
}

impl AttemptObservers {
    /// Analyze the unit, letting every observer see each checked module and its dependency interface.
    fn analyze(
        &mut self,
        sources: AttemptSources<'_>,
        session: &CompilationSession,
        graph_body_records: &incan_frontend::checker_records::GraphBodyRecords,
        collect_codegraph: bool,
        receipt: &RefusalReceipt,
    ) -> Result<CompilationAnalysis, String> {
        let library = sources.unit.kind == UnitKind::Library;
        let package_identity = sources.unit.package.as_str();
        let namespace_indexes = self.graph_body_output.enabled().then(|| {
            sources
                .modules
                .iter()
                .enumerate()
                .map(|(index, module)| (module.file_path.clone(), index))
                .collect::<BTreeMap<_, _>>()
        });
        let contextual_rank = graph_body_records.has_contextual_rank();
        let analysis = {
            let _invocation = tracing::trace_span!(target: "incan::invocation", "incan_rustc_driver::analyze_modules", modules = sources.modules.len()).entered();
            session
                .analyze_unit_with_imports(
                    sources.modules,
                    library.then_some(package_identity),
                    std::sync::Arc::clone(sources.imports),
                    collect_codegraph,
                    &mut |module, checker, provider| {
                        let checked_bodies = checker.check_work().body_local_checks;
                        self.body_evaluations = self.body_evaluations.saturating_add(checked_bodies);
                        if contextual_rank {
                            graph_body_records.count_contextual_statements(checked_bodies);
                        }
                        self.callable_products.observe(module, checker);
                        super::super::signature_documentation::observe(
                            &mut self.signature_documentation,
                            &sources.unit.project_root,
                            &module.file_path,
                            checker.type_info(),
                        );
                        if let Some(indexes) = &namespace_indexes
                            && let Some(&index) = indexes.get(module.file_path.as_path())
                        {
                            let dependencies = sources.project_dependencies(index);
                            // Package-owned library declarations cannot enter the module namespace interface.
                            let namespace_provider = provider.filter(|_| !library);
                            self.graph_body_output.observe(
                                module,
                                checker,
                                namespace_provider,
                                &dependencies,
                                package_identity,
                            );
                        }
                        if let Some(publication) = self.publication.as_mut() {
                            publication.visit(module, checker, module.file_path == *sources.path);
                        }
                    },
                )
                .map_err(|failure| receipt.diagnostic(failure))?
        };
        if let Some(indexes) = &namespace_indexes {
            self.graph_body_output
                .include_restored_imports(sources.path, indexes, |index| sources.project_dependencies(index))?;
        }
        Ok(analysis)
    }

    /// Gather a library's checked manifest while its source facts are still available.
    fn checked_manifest(
        &mut self,
        modules: &[incan_frontend::ParsedModule],
        entry: usize,
        unit: &UnitDescription,
        analysis: &CompilationAnalysis,
        session: &CompilationSession,
    ) -> Result<Option<LibraryManifest>, String> {
        self.publication
            .take()
            .map(|publication| {
                publication
                    .library_manifest(
                        modules,
                        &modules[entry],
                        unit,
                        analysis,
                        &session.contract_model_bundles,
                    )
                    .map_err(|error| error.to_string())
            })
            .transpose()
    }

    /// Publish documentation from this attempt and the matching settled declaration and body records.
    fn publish_with_documentation(
        mut self,
        modules: &[incan_frontend::ParsedModule],
        own_bodies: &mut [BodyIrModule],
        analysis: CompilationAnalysis,
        inputs: SettledCallInputs,
        graph_body_records: &incan_frontend::checker_records::GraphBodyRecords,
        restored: &BTreeSet<String>,
        observes_graph: bool,
        collects_codegraph: bool,
    ) -> Result<(Option<Vec<u8>>, CheckedPublication), String> {
        let documentation = super::super::signature_documentation::encode(
            std::mem::take(&mut self.signature_documentation),
            restored,
            graph_body_records,
        )?;
        let checked = self.publish_checked(
            modules,
            own_bodies,
            analysis,
            inputs,
            graph_body_records,
            observes_graph,
            collects_codegraph,
            documentation.as_deref(),
        )?;
        Ok((documentation, checked))
    }

    /// Attach the settled Body IR and release checker-owned data before the sidecar writer allocates its rows.
    fn publish_checked(
        self,
        modules: &[incan_frontend::ParsedModule],
        own_bodies: &mut [BodyIrModule],
        mut analysis: CompilationAnalysis,
        (reads_by_module, settled_inputs): SettledCallInputs,
        graph_body_records: &incan_frontend::checker_records::GraphBodyRecords,
        observes_graph: bool,
        collects_codegraph: bool,
        signature_documentation: Option<&[u8]>,
    ) -> Result<CheckedPublication, String> {
        if !collects_codegraph {
            analysis.release_source_check_facts();
            if observes_graph {
                incan_platform_clock::release_free_heap();
            }
        }
        let cacheable_bodies =
            lowering_inputs(self.callable_products, modules, own_bodies, &analysis, &reads_by_module)?;
        let mut graph_body_output = self.graph_body_output;
        graph_body_output.attach_body_ir(
            modules,
            own_bodies,
            &cacheable_bodies,
            &reads_by_module,
            settled_inputs.as_ref(),
            graph_body_records.publishes_namespace_planning(),
        )?;
        let member_owners =
            graph_body_output.selected_generic_members(modules, own_bodies, &analysis, &cacheable_bodies)?;
        drop(reads_by_module);
        drop(settled_inputs);
        // Ordinary graph rows own their inputs. Only the optional codegraph still reads the analysis.
        let codegraph_analysis = collects_codegraph.then_some(analysis);
        graph_body_output.publish(graph_body_records, signature_documentation)?;
        Ok(CheckedPublication {
            cacheable_bodies,
            member_owners,
            codegraph_analysis,
        })
    }
}

/// Checked witnesses needed after graph publication, including analysis only for the optional codegraph.
struct CheckedPublication {
    cacheable_bodies: Vec<(incan_semantics_core::CompilerNodeId, String)>,
    member_owners: BTreeMap<CanonicalSymbolId, String>,
    codegraph_analysis: Option<CompilationAnalysis>,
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
    ) -> Result<incan_driver::body_ir::CompilationNamespacePlan, String> {
        self.namespace_planning = modules
            .iter()
            .filter_map(|module| {
                let path = &module.file_path;
                Some((path.clone(), std::sync::Arc::clone(analysis.namespace_planning(path)?)))
            })
            .collect();
        let defer_executables = request.unit.kind == UnitKind::Program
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
        modules: Vec<incan_frontend::ParsedModule>,
        manifest: Option<&mut LibraryManifest>,
        string_conversion_contract: incan_semantics_core::body_ir::StringConversionContract,
        runtime_callable_bindings: Vec<incan_semantics_core::body_ir::RuntimeCallableBinding>,
        runtime_binding_scopes: Vec<(String, Vec<String>)>,
    ) -> Result<incan_frontend::library_manifest::compiler_records::AuthoredDeclarationSources, String> {
        let authored_sources = if let Some(manifest) = manifest {
            crate::rust_caller_defaults::publish(manifest, &modules, &self.bodies[self.loaf_modules..]);
            super::library_sources::authored_declaration_sources(unit, &modules)?
        } else {
            Default::default()
        };
        self.sources.extend(modules.into_iter().map(|module| module.source));
        let program_entrypoints = program_entrypoints(unit, &self.bodies, &self.files)?;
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
            let Ok(relative) = module.file_path.strip_prefix(&unit.project_root) else {
                return Ok(None);
            };
            let source = relative.to_string_lossy().into_owned();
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

/// The lowering input witnesses: published callable products, namespace inputs, and every remaining own body, storage
/// computation and decorated original.
fn lowering_inputs(
    callable_products: callable_products::CallableProducts,
    modules: &[incan_frontend::ParsedModule],
    own_bodies: &[BodyIrModule],
    analysis: &CompilationAnalysis,
    reads_by_module: &BTreeMap<String, Vec<incan_frontend::body_ir::SettledCallRead>>,
) -> Result<Vec<(incan_semantics_core::CompilerNodeId, String)>, String> {
    let _lowering_witnesses =
        tracing::trace_span!(target: "incan::invocation", "incan_rustc_driver::prepare_lowering_input_witnesses")
            .entered();
    let mut cacheable_bodies = callable_products.publish(modules, own_bodies);
    let mut witnessed = cacheable_bodies
        .iter()
        .chain(analysis.namespace_lowering_inputs())
        .map(|(identity, _)| std::borrow::Cow::Borrowed(identity))
        .collect::<std::collections::HashSet<_>>();
    let mut additional = Vec::new();
    for (body, role) in own_bodies.iter().flat_map(BodyIrModule::executable_roles) {
        let owner = role.record_node(&body.direct_call_id);
        if witnessed.insert(owner.clone()) {
            let mut unwitnessed = body.clone();
            let witness = incan_semantics_core::semantic_digest::body_semantic_digest(&mut unwitnessed)
                .map_err(|error| format!("cannot witness namespace Body IR for lowering: {error}"))?;
            additional.push((owner.into_owned(), format!("namespace-body:{witness}")));
        }
    }
    cacheable_bodies.extend(additional);
    let settled = settle_lowering_witnesses(&mut cacheable_bodies, reads_by_module.values().flatten())?;
    let carried = cacheable_bodies.len();
    cacheable_bodies.extend(analysis.namespace_lowering_inputs().cloned());
    tracing::trace!(target: "incan::invocation", fresh_settled = settled, namespace_witnesses = cacheable_bodies.len() - carried,
        "prepared lowering inputs");
    canonical_lowering_inputs(cacheable_bodies)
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
