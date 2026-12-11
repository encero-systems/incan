//! One unit through the native pipeline: check its source, lower its plan, and compile or hand off rustc.

use super::{
    Arc, BTreeSet, CanonicalSymbolId, CheckedProgram, Dependencies, LibraryManifest, LoafNativeClosure, NativeAnchors,
    NativeUnionDeclaration, Path, PathBuf, PlanAdmissions, PreparedSurface, RefusalReceipt, RuntimePlanRecords,
    UnitCompiled, UnitDescription, UnitKind, callable_products, census_complete, check_compilation_source,
    checked_program, lower_compilation_plan, macro_externs, native_crate_name, parse_dependencies,
    prepare_loaf_publication, prepare_native_executable_surface, publication_sources, publish_native_unions,
    reached_names, report_uncovered_declarations,
};
use incan_semantics_core::executable_representation::CompiledSurfaceBodies;

use super::checked_unit_spool::{CheckedSpoolProducts, CheckedUnitSpool};

#[path = "native_publication_receipt.rs"]
mod native_publication_receipt;
#[path = "native_trial_receipt.rs"]
mod native_trial_receipt;
#[path = "native_unit_trial.rs"]
mod native_unit_trial;
pub(crate) use native_trial_receipt::try_native_handoff;

/// Compile one unit with the invocation's immutable-input retention policy; source checking and native execution
/// remain fresh for both short-lived and resident callers. A leading `--certify PATH` option names where a refusal
/// that unchanged inputs reproduce writes its receipt. Checking, lowering and native compilation retain their
/// separate refusal boundaries; only successful compilation publishes library artifacts. Native compilation runs in
/// this process unless `hands_off` answers yes after lowering, when the unit's handoff goes to the caller instead
/// (`crate::rustc_process`).
pub(super) fn compile_unit(
    arguments: &[String],
    resident: bool,
    hands_off: Option<&dyn Fn() -> bool>,
) -> Result<UnitCompiled, Box<dyn std::error::Error>> {
    if arguments.len() < 4 {
        return Err(
            "usage: --unit UNIT CRATE OUTPUT SYSROOT [--certify PATH] [--rustc-arg ARG] [--library] [--shared-native DIR] [--toolchain-root DIR] [--bakery-root DIR] [--graph-body-records PATH] [--graph-body-output PATH]"
                .into(),
        );
    }
    let mut timing = crate::native_timing::Timing::requested();
    let unit_path = Path::new(&arguments[0]);
    let description = std::fs::read(unit_path)?;
    let unit = UnitDescription::parse(&description, unit_path).map_err(|error| error.message)?;
    timing.mark("unit_descriptor");
    let source_path = unit.source.clone();
    let _invocation = tracing::trace_span!(target: "incan::invocation", "incan_rustc_driver::compile_unit", input = %source_path.display()).entered();
    let report = arguments[4..]
        .windows(2)
        .find(|pair| pair[0] == "--plan-record-report")
        .map(|pair| Path::new(&pair[1]));
    let installed_reads = incan_frontend::loaf_index::InstalledRecordReads::begin(report);
    let mut checked = check_unit(arguments, unit, resident, timing)?;
    if census_complete(&mut checked.program, checked.kind, checked.overflow_checks)? {
        installed_reads.finish()?;
        return Ok(UnitCompiled::InProcess);
    }
    installed_reads.finish()?;
    if hands_off.is_some_and(|handoff| handoff()) {
        checked.hand_off_native_trial(arguments, &description)
    } else {
        drop(description);
        checked.compile_native_trial(arguments)
    }
}

/// One unit checked for native compilation: the native inputs its description grants, its dependencies, and its
/// checked program.
struct CheckedUnit<'a> {
    timing: crate::native_timing::Timing,
    source_path: PathBuf,
    identity: crate::identity::DriverIdentity,
    output: &'a Path,
    receipt: RefusalReceipt,
    dependencies: Dependencies,
    selection: Option<incan_lowering::PlanModuleSelection>,
    kind: UnitKind,
    project_root: PathBuf,
    overflow_checks: bool,
    loaves: Vec<incan_driver::unit::UnitLoaf>,
    /// A library's closure publishes only the directories beyond the toolchain generation's search index.
    published_search: Vec<PathBuf>,
    loaf_links: BTreeSet<String>,
    /// The grant comes only from the description, read after the identity check and the bootstrap refusal.
    access: incan_driver::unit::ToolchainAccess,
    cloves: Vec<incan_driver::unit::UnitClove>,
    native_products: Option<String>,
    captured_sources: Option<PathBuf>,
    program: CheckedProgram,
}

/// A unit's lowered plan, with the executable surface and native unions its library publication needs.
struct LoweredUnit {
    plan: crate::plan::Plan,
    surface: Option<PreparedSurface>,
    published_unions: Vec<NativeUnionDeclaration>,
    tests: serde_json::Value,
    plan_admissions: PlanAdmissions,
    runtime_records: RuntimePlanRecords,
}

/// Native inputs and the small execution state needed after checked source and record publication finish.
struct PreparedUnit {
    handoff: crate::rustc_process::RustcHandoff,
    timing: crate::native_timing::Timing,
    identity: crate::identity::DriverIdentity,
    body_count: Option<(PathBuf, usize)>,
}

/// Read the invocation's options and dependencies against the unit, then check its source.
fn check_unit(
    arguments: &[String],
    mut unit: UnitDescription,
    resident: bool,
    timing: crate::native_timing::Timing,
) -> Result<CheckedUnit<'_>, Box<dyn std::error::Error>> {
    crate::native_timing::observe_frontend(true);
    let identity = crate::identity::verify(Path::new(&arguments[3]))?;
    let (certificate, options) = crate::certified_options(&arguments[4..]);
    let (captured_sources, options) = incan_driver::sources::captured_source_options(options)?;
    let captured_sources = captured_sources.map(Path::to_path_buf);
    // Checking owns the unit and may release it before rustc runs; both stages need the directory path, not a copy of
    // its contents.
    unit.captured_sources = captured_sources.clone();
    let receipt = RefusalReceipt(certificate.map(Path::to_path_buf));
    let mut dependencies = parse_dependencies(&unit, options, false, true)?;
    let selection = match &dependencies.plan_record_products {
        Some(products) => products.read_selection()?,
        None => None,
    };
    if dependencies.library {
        if unit.kind == UnitKind::Test {
            return Err("a test unit cannot also be a library".into());
        }
        unit.kind = UnitKind::Library;
    }
    let kind = unit.kind;
    if dependencies.compile_body_count_report.is_some() && kind != UnitKind::Library {
        return Err("the compilation count companion requires a library unit".into());
    }
    let rust = dependencies.rust_facts();
    let native_products = dependencies
        .plan_products()
        .map(|path| path.to_string_lossy().into_owned())
        .or_else(|| callable_products::native_directory(&unit));
    let source_path = unit.source.clone();
    let project_root = unit.project_root.clone();
    let overflow_checks = unit.profile != "release";
    let loaves = unit.loaves.clone();
    let published_search = unit.own_search.clone();
    let loaf_links = unit.loaves.iter().map(|loaf| native_crate_name(&loaf.name)).collect();
    let access = unit.toolchain_access.clone();
    let cloves = unit.cloves.clone();
    let program = check_compilation_source(
        unit,
        rust,
        resident,
        receipt.clone(),
        dependencies.graph_body_records.clone(),
        dependencies.graph_body_output.clone(),
        dependencies.collect_codegraph,
    )?;
    dependencies.graph_body_records.report_contextual_ranked_owner();
    Ok(CheckedUnit {
        timing,
        source_path,
        identity,
        output: Path::new(&arguments[2]),
        receipt,
        dependencies,
        selection,
        kind,
        project_root,
        overflow_checks,
        loaves,
        published_search,
        loaf_links,
        access,
        cloves,
        native_products,
        captured_sources,
        program,
    })
}

impl CheckedUnit<'_> {
    /// Lower the checked program and select its publication inputs while source diagnostics are still available.
    fn lower(&mut self) -> Result<LoweredUnit, Box<dyn std::error::Error>> {
        let program = &mut self.program;
        let mut recorded_layouts = match (&self.dependencies.namespace_pages, &self.dependencies.graph_body_output) {
            (Some(pages), Some(output)) => tracing::trace_span!(
                target: "incan::invocation", "incan_rustc_driver::prepare_namespace_layouts",
            )
            .in_scope(|| pages.prepare_layouts(program, &self.project_root, output))?,
            _ => Arc::default(),
        };
        if self.native_products.is_some() {
            Arc::make_mut(&mut recorded_layouts).select_dependencies(Arc::new(PlanDependencies {
                loaves: Arc::clone(&program.dependencies.loaves),
                generations: Default::default(),
            }));
        }
        let release = tracing::trace_span!(
            target: "incan::invocation", "incan_rustc_driver::release_checked_context",
        )
        .entered();
        // Return the checker and publication pages before lowering allocates its contexts.
        incan_platform::release_free_heap();
        self.timing.mark("checked_heap_released");
        drop(release);
        let mut fragments = prepare_native_executable_surface(program)?;
        let linked_static_exports = fragments.as_mut().map_or_else(Arc::default, |surface| {
            Arc::new(std::mem::take(&mut surface.fragments.linked_statics))
        });
        let mut returned = program
            .retained_namespaces
            .iter()
            .map(|module| module.authored_offset())
            .peekable();
        let outgoing = program.modules[program.own..]
            .iter_mut()
            .zip(&program.sources[program.own..])
            .enumerate()
            .filter_map(|(offset, (module, source))| {
                if returned.next_if_eq(&offset).is_some() {
                    None
                } else {
                    Some((module, source.as_str()))
                }
            });
        let products =
            (self.native_products.is_some() && !program.cacheable_bodies.is_empty()).then(|| CheckedSpoolProducts {
                admitted: program.cacheable_bodies.iter().map(|(owner, _)| owner).collect(),
                positioned: self.dependencies.plan_record_report.is_some(),
            });
        let spool = StagedCheckedBodies::issue(self.output, Arc::make_mut(&mut recorded_layouts), outgoing, products)?;
        let mut published_unions = Vec::new();
        let mut runtime_records = RuntimePlanRecords::read(self.dependencies.plan_products());
        let mut plan_admissions = PlanAdmissions::with_selection(self.selection.take());
        let plan = lower_compilation_plan(
            program,
            self.kind,
            self.overflow_checks,
            &self.source_path,
            &self.receipt,
            &self.loaves,
            &mut published_unions,
            &linked_static_exports,
            self.native_products.take(),
            recorded_layouts,
            self.dependencies
                .plan_record_report
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned()),
            &mut runtime_records,
            &mut plan_admissions,
            &self.dependencies.graph_body_records,
        )?;
        let surface = fragments
            .zip(program.manifest.as_ref())
            .map(|(surface, manifest)| {
                let sources = publication_sources(program, &self.project_root);
                let native_export = |identity: &CanonicalSymbolId| {
                    let name = incan_semantics_core::encode_incan_symbol_identity(identity);
                    plan.exports.iter().any(|export| export.name == name)
                };
                let surface = surface
                    .encode(
                        manifest,
                        true,
                        native_export,
                        &sources,
                        CompiledSurfaceBodies {
                            modules: &program.modules[program.own..],
                            archived: &|body| match &spool {
                                Some(spool) => spool.reader.encoded_callable(body),
                                None => Ok(None),
                            },
                        },
                    )
                    .map_err(|error| error.to_string())?;
                report_uncovered_declarations(manifest, &surface, &sources);
                Ok::<_, String>(surface)
            })
            .transpose()?;
        // The compiled Loaf surface publishes checked implementation bodies from the authored modules.
        if program.manifest.is_some() {
            checked_program::return_retained_namespaces(program, &self.dependencies.graph_body_records);
            self.dependencies.graph_body_records.settle_namespace_retention();
            drop(std::mem::take(&mut program.modules));
            incan_platform::release_free_heap();
        }
        drop(spool);
        self.timing.mark("plan_lowered");
        let tests = crate::test_unit::report(&program.tests, &plan.tests)?;
        Ok(LoweredUnit {
            plan,
            surface,
            published_unions,
            tests,
            plan_admissions,
            runtime_records,
        })
    }

    /// Finish the checked reads before publishing native plan records. Namespace bodies kept for reuse return to
    /// their exact resident records, and rustc receives only its plan, link inputs, and captured source texts.
    fn prepare_native(
        mut self,
        lowered: LoweredUnit,
        arguments: &[String],
    ) -> Result<PreparedUnit, Box<dyn std::error::Error>> {
        // ---- Exact native dependencies, including checked Loaf implementation layouts ----
        let LoweredUnit {
            plan,
            surface,
            published_unions,
            tests,
            plan_admissions,
            runtime_records,
        } = lowered;
        let dependencies = self.dependencies;
        let native_inputs = tracing::trace_span!(
            target: "incan::invocation", "incan_rustc_driver::prepare_native_inputs",
        )
        .entered();
        let facades = crate::library_exports::FacadeDeclarations::new(
            (&plan).into(),
            crate::native_declarations::CallableDeclarations::Positioned(&plan.functions),
            &plan.exports,
        );
        let library_facades = crate::library_exports::resolve_facades(&facades, self.program.manifest.as_ref())?;
        let requirements = crate::native_requirements::NativeRequirements::from_plan(&plan);
        let native_externs = crate::native_crates::link_externs(
            &requirements,
            &library_facades,
            &dependencies.externs,
            &self.loaves,
            &reached_names(&self.program),
            &dependencies.anchors,
        )?;
        let closure = |manifest: &LibraryManifest| LoafNativeClosure {
            externs: native_externs.clone(),
            search: std::mem::take(&mut self.published_search),
            macro_externs: macro_externs(manifest, &dependencies.externs, &self.loaf_links),
        };
        let publication = library_publication(
            &mut self.program,
            published_unions,
            self.output,
            surface,
            &dependencies.anchors,
            closure,
        )?;
        self.timing.mark("native_inputs_prepared");
        drop(native_inputs);
        let release = tracing::trace_span!(
            target: "incan::invocation", "incan_rustc_driver::release_planning_context",
        )
        .entered();
        let body_evaluations = self.program.body_evaluations;
        let captured_texts = checked_program::take_captured_texts(&mut self.program);
        drop(self.program);
        drop(dependencies.graph_body_records);
        drop(dependencies.namespace_pages);
        // Native compilation consumes the Plan and the selected libraries. Keep the generation-guarded path views
        // for the next edit, but retire this request's decoded installed groups before the footprint decision.
        incan_frontend::loaf_index::settle_retained_loaves(true);
        // Return freed frontend pages before allocating publication buffers or checking the native handoff limit.
        incan_platform::release_free_heap();
        self.timing.mark("frontend_heap_released");
        drop(release);

        // ---- Publish records using the retained plan and its selected evidence ----
        let mut plan_record_products = dependencies.plan_record_products;
        let compact_definitions = publish_lowered_records(
            &plan,
            &plan_admissions,
            runtime_records,
            &mut plan_record_products,
            dependencies.plan_record_report.as_deref(),
        )?;
        drop(plan_admissions);
        self.timing.mark("plan_records_published");

        // Clove archives a checked binding links are found in the directories Oven compiled them into (RFC 159).
        let mut rustc_args = dependencies.rustc_args;
        rustc_args.extend(
            crate::foreign::clove_link_arguments(&requirements.foreign, &self.cloves).map_err(|error| {
                self.receipt.deterministic();
                error.to_string()
            })?,
        );
        let kind = self.kind;
        let handoff = crate::rustc_process::RustcHandoff {
            plan,
            requirements,
            crate_name: arguments[1].clone(),
            output: self.output.to_path_buf(),
            sysroot: PathBuf::from(&arguments[3]),
            externs: native_externs,
            dependency_search_paths: dependencies.directories,
            rustc_args,
            access: self.access,
            shared_store: dependencies.shared_native,
            installed: dependencies.installed_native,
            kind,
            overflow_checks: self.overflow_checks,
            library_facades,
            plan_record_report: plan_record_products.as_ref().and(dependencies.plan_record_report),
            plan_record_products,
            tests: (kind == UnitKind::Test)
                .then(|| serde_json::to_vec(&tests))
                .transpose()?,
            publication,
            checked_sources: Vec::new(),
            captured_sources: self.captured_sources,
            captured_texts,
            compact_definitions,
        };
        Ok(PreparedUnit {
            handoff,
            timing: self.timing,
            identity: self.identity,
            body_count: dependencies
                .compile_body_count_report
                .map(|report| (report, body_evaluations)),
        })
    }
}

/// One native unit's checked reader, with custody of the private staging directory through its last consumer.
struct StagedCheckedBodies {
    reader: Arc<incan_lowering::SpooledExecutables<std::fs::File>>,
    _directory: tempfile::TempDir,
}

impl StagedCheckedBodies {
    /// Issue and open the exact per-owner checked archive and its selected product inputs beside the unit's output.
    fn issue<'a, 'source>(
        output: &Path,
        layouts: &mut incan_lowering::RecordedLayouts,
        modules: impl Iterator<Item = (&'a mut incan_semantics_core::body_ir::BodyIrModule, &'source str)>,
        products: Option<CheckedSpoolProducts<'_>>,
    ) -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let mut modules = modules.peekable();
        if modules.peek().is_none() {
            return Ok(None);
        }
        let staging = output
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let directory = tempfile::Builder::new().prefix("checked-unit-").tempdir_in(staging)?;
        let Some(lease) = CheckedUnitSpool::issue_selected(directory.path(), layouts, modules, products)? else {
            return Ok(None);
        };
        let reader = lease.install(directory.path(), layouts)?;
        Ok(Some(Self {
            reader,
            _directory: directory,
        }))
    }
}

/// Publish selected Plan products after releasing source checking state. A report without product inputs
/// still receives the standalone interface produced from the same assembled native Plan.
fn publish_lowered_records(
    plan: &crate::plan::Plan,
    admissions: &PlanAdmissions,
    runtime: RuntimePlanRecords,
    products: &mut Option<crate::rustc_process::PlanRecordProducts>,
    report: Option<&Path>,
) -> Result<Option<Vec<incan_mir_plan_native::AdmittedDefinition>>, Box<dyn std::error::Error>> {
    let Some(report) = report else {
        return Ok(None);
    };
    let Some(products) = products else {
        incan_lowering::publish_whole_plan_record(plan, report)?;
        return Ok(None);
    };
    let _publication = tracing::trace_span!(
        target: "incan::invocation", "incan_rustc_driver::publish_plan_records",
    )
    .entered();
    let published = incan_lowering::publish_plan_records(
        plan,
        &products.root.to_string_lossy(),
        &report.to_string_lossy(),
        admissions,
    )?;
    products.compact_notes = published.pin;
    runtime.publish(&products.root)?;
    Ok(Some(published.definitions))
}

impl PreparedUnit {
    /// Run or hand off rustc before certifying the original provider's observed body evaluations.
    fn compile(
        mut self,
        arguments: &[String],
        hands_off: Option<&dyn Fn() -> bool>,
    ) -> Result<UnitCompiled, Box<dyn std::error::Error>> {
        // A worker over its footprint ceiling answers with the handoff and retires; its caller runs rustc fresh.
        let completed = if hands_off.is_some_and(|hands_off| hands_off()) {
            UnitCompiled::HandedOff(self.handoff.hand_off(&mut self.timing)?)
        } else {
            self.handoff.compile(&self.identity)?;
            UnitCompiled::InProcess
        };
        // The caller admits this observation only after the original native work succeeds, including when handed off.
        if let Some((report, body_evaluations)) = self.body_count
            && let Err(reason) = crate::checked_body_counts::publish_provider(&report, &arguments[0], body_evaluations)
        {
            tracing::warn!(target: "incan::invocation", %reason, "provider body tally unavailable");
        }
        Ok(completed)
    }
}

/// Borrow the same authenticated dependency index after releasing the checker's owned projections.
#[derive(Debug)]
struct PlanDependencies {
    loaves: Arc<incan_frontend::loaf_index::LoafIndex>,
    generations: std::sync::Mutex<std::collections::BTreeMap<String, Option<Arc<str>>>>,
}

impl incan_lowering::PlanDependencySource for PlanDependencies {
    /// Follow the admitted Rust path lookup to the defining declaration.
    fn definition(&self, path: &str) -> Option<(String, incan_frontend::rust_abi_cache::LibraryDeclarationKey)> {
        self.loaves.rust_declaration_identity(path)
    }

    /// Read each governed provider's manifest identity once, from the package catalog already checked for ambiguity.
    fn package_generation(&self, library: &str) -> Option<Arc<str>> {
        let mut generations = self.generations.lock().ok()?;
        if let Some(generation) = generations.get(library) {
            return generation.clone();
        }
        let generation = self
            .loaves
            .package_names()
            .find_map(|(key, name)| (name == library).then_some(key))
            .and_then(|key| self.loaves.package_identity(key).ok().flatten())
            .map(|identity| Arc::from(identity.stable_key()));
        generations.insert(library.to_owned(), generation.clone());
        generation
    }
}

/// A library unit's prepared Loaf publication beside its output: its manifest with the published native unions, its
/// native closure, executable surface and install record. Other units publish nothing.
fn library_publication(
    program: &mut CheckedProgram,
    published_unions: Vec<NativeUnionDeclaration>,
    output: &Path,
    surface: Option<PreparedSurface>,
    anchors: &NativeAnchors,
    closure: impl FnOnce(&LibraryManifest) -> LoafNativeClosure,
) -> Result<Option<(PathBuf, incan_driver::loaf_publication::PreparedLoafPublication)>, String> {
    let Some(mut manifest) = program.manifest.take() else {
        return Ok(None);
    };
    publish_native_unions(&mut manifest, published_unions).map_err(|error| error.to_string())?;
    let directory = output.parent().ok_or("library output has no directory")?.to_path_buf();
    let closure = closure(&manifest);
    let loaves = std::mem::take(&mut program.dependencies.loaves);
    let mut checker = incan_frontend::typechecker::TypeChecker::new();
    checker.set_loaves(Arc::clone(&loaves));
    let install = checker.loaf_install_record(&manifest.name, &manifest);
    drop(checker);
    loaves.validate_demands().map_err(|error| error.to_string())?;
    drop(loaves);
    let prepared = prepare_loaf_publication(
        &directory,
        manifest,
        surface.ok_or("library plan has no prepared executable surface")?,
        &closure,
        anchors,
        program.graph.as_deref(),
        Some(&install),
    )
    .map_err(|error| error.to_string())?;
    Ok(Some((directory, prepared)))
}
