// Source-owned observations captured before checker fact retirement and encoded at their final publication boundary.

/// What observes each module as the session checks it: callable products, graph output and library publication.
struct AttemptObservers {
    signature_documentation: SignatureDocumentation,
    callable_products: callable_products::CallableProducts,
    graph_body_output: graph_body_output::GraphBodyOutput,
    publication: Option<PublicationFacts>,
    /// Producer meanings captured before Body IR construction retires the selected source facts.
    retained_meanings: Vec<(incan_semantics_core::CompilerNodeId, String)>,
    /// Individual native proofs stay owned by the same selected physical frames until native admission.
    native_meanings: incan_lowering::AdmittedNativeMeanings,
    /// Library namespace capsules and source owners publish after native preparation completes.
    defer_native_output: bool,
    /// The concrete callable bodies checked in this attempt.
    body_evaluations: usize,
}

/// An analysis that failed: its failure, and the products of the modules the pass checked, when it checked them.
struct FailedAnalysis {
    failure: CheckFailure,
    partial: Option<Box<incan_driver::typecheck::TypecheckedModules>>,
}

impl From<CheckFailure> for FailedAnalysis {
    /// A failure with no products.
    fn from(failure: CheckFailure) -> Self {
        Self { failure, partial: None }
    }
}

impl From<String> for FailedAnalysis {
    /// A refusal with no products.
    fn from(message: String) -> Self {
        CheckFailure::from(message).into()
    }
}

impl AttemptObservers {
    /// Analyze the unit under its request's entry contract, letting every observer see each checked module and its
    /// dependency interface. Source-module selection changes only process ABI validation, never source products.
    fn analyze(
        &mut self,
        sources: AttemptSources<'_>,
        session: &CompilationSession,
        graph_body_records: &incan_frontend::checker_records::GraphBodyRecords,
        collect_codegraph: bool,
        receipt: &RefusalReceipt,
        observation: Option<&std::cell::RefCell<crate::frontend::check_observation::CheckObservation>>,
    ) -> Result<CompilationAnalysis, FailedAnalysis> {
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
        let entry_check = observation.map_or(Ok(incan_driver::unit::ProgramEntryCheck::Selected), |observation| {
            observation.borrow().program_entry_check()
        })?;
        let analysis = {
            let _invocation = tracing::trace_span!(target: "incan::invocation", "incan_rustc_driver::analyze_modules", modules = sources.modules.len()).entered();
            let analysis = session.analyze_unit_keeping_checks_with_entry_contract(
                sources.modules,
                library.then_some(package_identity),
                std::sync::Arc::clone(sources.imports),
                collect_codegraph,
                entry_check,
                &mut |module, checker, provider| {
                    let checked_bodies = checker.check_work().body_local_checks;
                    self.body_evaluations = self.body_evaluations.saturating_add(checked_bodies);
                    if contextual_rank {
                        graph_body_records.count_contextual_statements(checked_bodies);
                    }
                    self.callable_products.observe(module, checker);
                    self.native_meanings.extend(
                        checker
                            .type_info()
                            .selected_native_meanings()
                            .map(|(owner, proof)| (owner.clone(), std::sync::Arc::clone(proof))),
                    );

                    if let Some(observation) = observation {
                        observation.borrow_mut().observe_module(
                            &sources.unit.project_root,
                            &sources.unit.source,
                            module,
                            checker,
                        );
                    }
                    self.retained_meanings.extend(
                        checker
                            .type_info()
                            .selected_callable_meanings()
                            .map(|(owner, meaning)| (owner.clone(), format!("namespace-body:{meaning}"))),
                    );
                    super::super::signature_documentation::observe(
                        &mut self.signature_documentation,
                        &sources.unit.project_root,
                        &module.file_path,
                        checker.type_info(),
                    );
                    let publication = self.publication.as_mut().and_then(|facts| {
                        if self.graph_body_output.requests_contracts() {
                            Some(facts.visit_namespace(module, checker, module.file_path == *sources.path))
                        } else {
                            facts.visit(module, checker, module.file_path == *sources.path);
                            None
                        }
                    });
                    if let Some(indexes) = &namespace_indexes
                        && let Some(&index) = indexes.get(module.file_path.as_path())
                    {
                        let dependencies = sources.project_dependencies(index);
                        self.graph_body_output.observe_publication(
                            module,
                            checker,
                            provider,
                            &dependencies,
                            sources.unit.source_package(),
                            publication,
                        );
                    }
                },
            );
            if let Some(observation) = observation {
                observation.borrow_mut().complete_attempt(
                    &sources.unit.project_root,
                    session,
                    sources.modules,
                    &analysis,
                );
            }
            match analysis {
                Ok(analysis) => analysis,
                Err(failed) => {
                    return Err(FailedAnalysis {
                        failure: receipt.diagnostic(failed.failure),
                        partial: failed.partial,
                    });
                }
            }
        };
        self.admit_restored_publications(&sources, &analysis, session)?;
        if let Some(indexes) = &namespace_indexes {
            self.graph_body_output
                .include_restored_imports(sources.path, indexes, |index| sources.project_dependencies(index))?;
        }
        Ok(analysis)
    }

    /// Admit already checked contributions or derive only missing ones from restored namespace facts.
    fn admit_restored_publications(
        &mut self,
        sources: &AttemptSources<'_>,
        analysis: &CompilationAnalysis,
        session: &CompilationSession,
    ) -> Result<(), String> {
        let package_identity = sources.unit.package.as_str();
        if let Some(publication) = self.publication.as_mut() {
            let mut reader = incan_frontend::typechecker::TypeChecker::new();
            reader.set_loaves(std::sync::Arc::clone(session.loaves()));
            for (index, module) in sources.modules.iter().enumerate() {
                let Some(source) =
                    crate::frontend::source_keys::source_key(&sources.unit.project_root, &module.file_path)
                else {
                    continue;
                };
                let Some(interface) = analysis.lowering_namespace_interface(&source) else {
                    continue;
                };
                let contribution = match interface.publication(session.loaves())? {
                    Some(contribution) => Some(contribution),
                    None => {
                        let (registry_path, published_path) =
                            publication.namespace_publication_paths(module, module.file_path == *sources.path);
                        match interface.derive_publication(
                            session.loaves(), &module.ast, package_identity, registry_path, &published_path,
                        )? {
                            Some(derived) => {
                                let contribution = derived.publication();
                                let header = analysis.lowering_namespace_header(&source)
                                    .ok_or("derived namespace has no admitted source header")?;
                                self.graph_body_output.capture_restored_publication(
                                    header, derived, &sources.project_dependencies(index), package_identity,
                                );
                                contribution
                            }
                            None => None,
                        }
                    }
                }.ok_or_else(|| format!(
                    "library namespace `{source}` has no publication contribution; rebuild it with the current compiler"
                ))?;
                if contribution.package != package_identity || contribution.module_path != module.path_segments {
                    return Err(format!(
                        "library namespace `{source}` publication belongs to another package or module"
                    )
                    .into());
                }
                self.native_meanings.extend(
                    contribution
                        .native_meanings
                        .iter()
                        .map(|(owner, meaning)| (owner.clone(), std::sync::Arc::clone(meaning))),
                );
                publication.admit_module(&contribution, &reader);
            }
        }
        Ok(())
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

    /// Publish only owner checking pairs. A check never completes executable projections or namespace frames.
    fn publish_checking(
        self,
        records: &incan_frontend::checker_records::GraphBodyRecords,
        modules: &[incan_frontend::ParsedModule],
    ) -> Result<(), String> {
        self.graph_body_output
            .checking_only(modules)?
            .publish(records, None, None)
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
        loaves: &std::sync::Arc<incan_frontend::loaf_index::LoafIndex>,
        observes_graph: bool,
        collects_codegraph: bool,
    ) -> Result<(Option<Vec<u8>>, Publication), String> {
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
            loaves,
            observes_graph,
            collects_codegraph,
            documentation.as_deref(),
        )?;
        Ok((documentation, checked))
    }

    /// Attach the settled Body IR and release checker-owned data before the sidecar writer allocates its rows.
    /// A restored module whose stored namespace refuses the restore lowering needs publishes nothing: the refusal is
    /// returned.
    fn publish_checked(
        self,
        modules: &[incan_frontend::ParsedModule],
        own_bodies: &mut [BodyIrModule],
        mut analysis: CompilationAnalysis,
        (reads_by_module, settled_inputs): SettledCallInputs,
        graph_body_records: &incan_frontend::checker_records::GraphBodyRecords,
        loaves: &std::sync::Arc<incan_frontend::loaf_index::LoafIndex>,
        observes_graph: bool,
        collects_codegraph: bool,
        signature_documentation: Option<&[u8]>,
    ) -> Result<Publication, String> {
        if !collects_codegraph {
            analysis.release_source_check_facts();
            if observes_graph {
                incan_platform_clock::release_free_heap();
            }
        }
        let cacheable_bodies = lowering_inputs(
            self.callable_products,
            modules,
            own_bodies,
            &analysis,
            &reads_by_module,
            self.retained_meanings,
        )?;
        let mut graph_body_output = self.graph_body_output;
        if self.defer_native_output && graph_body_output.enabled() {
            graph_body_output = graph_body_output.for_native_preparation()?;
        }
        graph_body_output.attach_body_ir(
            modules,
            own_bodies,
            &cacheable_bodies,
            &reads_by_module,
            settled_inputs.as_ref(),
            graph_body_records.publishes_namespace_planning(),
        )?;
        let members =
            graph_body_output.selected_generic_members(modules, own_bodies, &analysis, &cacheable_bodies, loaves)?;
        if !members.refused.is_empty() {
            return Ok(Publication::RestoreRefused(members.refused));
        }
        let member_owners = members.selected;
        drop(reads_by_module);
        drop(settled_inputs);
        // Ordinary graph rows own their inputs. Only the optional codegraph still reads the analysis.
        let codegraph_analysis = collects_codegraph.then_some(analysis);
        let pending_graph_output = if self.defer_native_output && graph_body_output.enabled() {
            Some(graph_body_output)
        } else {
            graph_body_output.publish(graph_body_records, signature_documentation, None)?;
            None
        };
        Ok(Publication::Checked(CheckedPublication {
            pending_graph_output,
            native_meanings: self.native_meanings,
            cacheable_bodies,
            member_owners,
            codegraph_analysis,
        }))
    }
}
