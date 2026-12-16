//! One unit through the native pipeline: check its source, lower its plan, and compile or hand off rustc.

use std::collections::BTreeMap;

use super::{
    Arc, BTreeSet, CanonicalSymbolId, CheckedProgram, Dependencies, LibraryManifest, LoafNativeClosure, NativeAnchors,
    NativeUnionDeclaration, Path, PathBuf, PlanAdmissions, PreparedSurface, RefusalReceipt, RuntimePlanRecords,
    UnitCompiled, UnitDescription, UnitKind, callable_products, census_complete, check_compilation_source,
    checked_program, lower_compilation_plan, macro_externs, native_crate_name, parse_dependencies,
    prepare_loaf_publication, prepare_native_executable_surface, publication_sources, publish_native_unions,
    reached_names, report_uncovered_declarations,
};
use incan_driver::loaf_publication::{LoafPublicationStage, PreparedLoafPublication};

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
    let unit = UnitDescription::read(Path::new(&arguments[0])).map_err(|error| error.message)?;
    timing.mark("unit_descriptor");
    let source_path = unit.source.clone();
    let _invocation = tracing::trace_span!(target: "incan::invocation", "incan_rustc_driver::compile_unit", input = %source_path.display()).entered();
    let report = arguments[4..]
        .windows(2)
        .find(|pair| pair[0] == "--plan-record-report")
        .map(|pair| Path::new(&pair[1]));
    let installed_reads = incan_frontend::loaf_index::InstalledRecordReads::begin(report);
    let mut intake = UnitIntake::new(arguments, unit, timing)?;
    if let Some(source) = intake.dependencies.mixed_rust.take() {
        return intake.compile_mixed(arguments, resident, source);
    }
    let mut checked = intake.check(resident, None, None, None)?;
    if census_complete(&mut checked.program, checked.kind, checked.overflow_checks)? {
        installed_reads.finish()?;
        return Ok(UnitCompiled::InProcess);
    }
    let receipt = checked.receipt.clone();
    let lowered = receipt.checked_warnings(|| checked.lower())?;
    installed_reads.finish()?;
    checked
        .prepare_native(lowered, arguments)?
        .compile(arguments, hands_off)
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
    /// The one native crate implementing this Loaf's Incan and Rust declarations.
    mixed_name: Option<String>,
    program: CheckedProgram,
}

/// A unit's lowered plan, with the executable surface and native unions its library publication needs.
struct LoweredUnit {
    plan: crate::plan::Plan,
    surface: Option<StagedLibrarySurface>,
    published_unions: Vec<NativeUnionDeclaration>,
    tests: serde_json::Value,
    plan_admissions: PlanAdmissions,
    runtime_records: RuntimePlanRecords,
}

/// The encoded library surface and its privately staged checked implementations.
struct StagedLibrarySurface {
    surface: PreparedSurface,
    stage: LoafPublicationStage,
}

/// Native inputs and the small execution state needed after checked source and record publication finish.
struct PreparedUnit {
    handoff: crate::rustc_process::RustcHandoff,
    timing: crate::native_timing::Timing,
    identity: crate::identity::DriverIdentity,
    body_count: Option<(PathBuf, usize)>,
}

/// Validated inputs that can enter one checking session before or after local Rust declarations are available.
struct UnitIntake<'a> {
    unit: UnitDescription,
    output: &'a Path,
    timing: crate::native_timing::Timing,
    identity: crate::identity::DriverIdentity,
    receipt: RefusalReceipt,
    dependencies: Dependencies,
    selection: Option<incan_lowering::PlanModuleSelection>,
}

impl<'a> UnitIntake<'a> {
    /// Validate the unit's arguments and native inputs once, before either language checks bodies.
    fn new(
        arguments: &'a [String],
        mut unit: UnitDescription,
        timing: crate::native_timing::Timing,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        crate::native_timing::observe_frontend(true);
        let identity = crate::identity::verify(Path::new(&arguments[3]))?;
        let (certificate, options) = crate::certified_options(&arguments[4..]);
        let (captured_sources, options) = incan_driver::sources::captured_source_options(options)?;
        unit.captured_sources = captured_sources.map(Path::to_path_buf);
        let receipt = RefusalReceipt(certificate.map(Path::to_path_buf));
        let mut dependencies = parse_dependencies(&unit, options, false, true)?;
        if let Some(reuse) = &dependencies.native_library_reuse {
            unit.authored_source_inputs = reuse.authored_inputs()?.map(Arc::new);
            if reuse.authored_only() {
                dependencies.native_library_reuse = None;
            }
        }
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
        if dependencies.compile_body_count_report.is_some() && unit.kind != UnitKind::Library {
            return Err("the compilation count companion requires a library unit".into());
        }
        Ok(Self {
            unit,
            timing,
            identity,
            receipt,
            dependencies,
            selection,
            output: Path::new(&arguments[2]),
        })
    }

    /// Stage the checked Incan continuation inside the Rust root's native session, then publish the same Loaf
    /// products an Incan-only compilation would publish.
    fn compile_mixed(
        mut self,
        arguments: &[String],
        resident: bool,
        source: crate::adapter::MixedRustSource,
    ) -> Result<UnitCompiled, Box<dyn std::error::Error>> {
        use crate::adapter::{MixedBodies, MixedCompiler, MixedDeclarations, MixedInputs};

        let native_name = source.name.clone();
        let output = self.output;
        let analysis_only = source.analysis_only;
        let incan_graph_path = source.incan_graph.clone();
        self.dependencies.collect_codegraph |= incan_graph_path.is_some();
        self.unit.rust_crates.insert(native_name.clone());
        let sources = checked_program::collect_mixed_sources(
            &self.unit,
            &self.dependencies.rust_facts(),
            resident,
            &self.receipt,
            &self.dependencies.graph_body_records,
        )?;
        let written = crate::rust_imports::mixed_declarations(
            sources.modules(),
            sources.loaves(),
            &native_name,
            (self.unit.kind == UnitKind::Library).then_some(self.unit.package.as_str()),
        )?;
        let debug = !analysis_only && self.unit.kind == UnitKind::Library && self.unit.profile == "debug";
        let mut debug_texts = BTreeMap::new();
        if let Some(reuse) = &mut self.dependencies.native_library_reuse
            && let Some(metadata) = self
                .dependencies
                .rustc_args
                .iter_mut()
                .find(|argument| argument.starts_with("-Cmetadata=incan-unit-"))
        {
            *metadata = reuse.mixed_disambiguator(
                &self.unit.project_root,
                sources.modules(),
                sources.native_documentation(),
                debug.then_some(&mut debug_texts),
            )?;
        }
        let debug_sources = debug
            .then(|| {
                crate::spans::MixedDebugSources::new(
                    debug_texts,
                    sources.modules(),
                    sources.native_documentation(),
                    &written.plan,
                )
            })
            .transpose()?;
        let declarations = MixedDeclarations {
            written,
            requests: incan_driver::session::imported_rust_paths(sources.modules()),
            debug_sources,
        };
        let compiler = MixedCompiler::prepare(MixedInputs {
            source,
            project: &self.unit.project_root,
            output: self.output,
            identity: &self.identity,
            externs: &self.dependencies.externs,
            search: &self.dependencies.directories,
            args: &self.dependencies.rustc_args,
            access: &self.unit.toolchain_access,
            kind: self.unit.kind,
            overflow: self.unit.profile != "release",
        })?;
        let mut publication = None;
        let mut native_library = None;
        let mut incan_graph = None;
        let mut body_count = None;
        let receipt = self.receipt.clone();
        compiler.compile(declarations, |headers| {
            let (checked, lowered) = receipt
                .checked_warnings(|| {
                    let mut checked = self.check(resident, Some(sources), Some(headers), Some(native_name))?;
                    if incan_graph_path.is_some() {
                        incan_graph = checked.program.graph.take();
                    }
                    let lowered = checked.lower()?;
                    Ok::<_, Box<dyn std::error::Error>>((checked, lowered))
                })
                .map_err(|error| error.to_string())?;
            let prepared = checked
                .prepare_native(lowered, arguments)
                .map_err(|error| error.to_string())?;
            body_count = prepared.body_count;
            let handoff = prepared.handoff;
            publication = handoff.publication;
            native_library = handoff.native_library;
            Ok(MixedBodies {
                source_positions: handoff.native_documentation,
                archive_reused: native_library.as_ref().is_some_and(|receipt| receipt.reused),
                plan: Arc::try_unwrap(handoff.plan).map_err(|_| "mixed native session retained the lowered plan")?,
                report: handoff.plan_record_report,
                definitions: handoff.compact_definitions.unwrap_or_default(),
                source_texts: handoff.captured_texts,
            })
        })?;
        if let Some(path) = incan_graph_path {
            let graph = incan_graph.ok_or("mixed analysis produced no checked Incan graph")?;
            let parent = path.parent().ok_or("mixed Incan graph has no output directory")?;
            let mut staged = tempfile::NamedTempFile::new_in(parent)?;
            std::io::Write::write_all(&mut staged, &graph)?;
            staged.persist(path)?;
        }
        if !analysis_only && let Some(receipt) = native_library {
            receipt.write(output)?;
        }
        if !analysis_only && let Some(products) = publication {
            let directory = output.parent().ok_or("mixed library output has no directory")?;
            products.publish(directory)?;
        }
        publish_body_count(body_count, &arguments[0]);
        Ok(UnitCompiled::InProcess)
    }

    /// Check the authored source once the selected local Rust headers, if any, are available.
    fn check(
        self,
        resident: bool,
        collected: Option<checked_program::CollectedAttempt>,
        headers: Option<Arc<incan_frontend::rust_abi_cache::RustAbiCache>>,
        mixed_name: Option<String>,
    ) -> Result<CheckedUnit<'a>, Box<dyn std::error::Error>> {
        let Self {
            unit,
            output,
            timing,
            identity,
            receipt,
            dependencies,
            selection,
        } = self;
        let mut rust = dependencies.rust_facts();
        rust.local_headers = headers;
        let kind = unit.kind;
        let captured_sources = unit.captured_sources.clone();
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
            collected,
        )?;
        dependencies.graph_body_records.report_contextual_ranked_owner();
        Ok(CheckedUnit {
            timing,
            source_path,
            identity,
            output,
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
            mixed_name,
            program,
        })
    }
}

impl CheckedUnit<'_> {
    /// Lower the checked program and select its publication inputs while source diagnostics are still available.
    fn lower(&mut self) -> Result<LoweredUnit, Box<dyn std::error::Error>> {
        if let Some(activation) = self.dependencies.caller_activation.take() {
            let manifest = self
                .program
                .manifest
                .as_ref()
                .ok_or("caller activation requires checked declarations")?;
            self.dependencies.open_native_callables = activation.select(manifest, self.mixed_name.is_some())?;
        }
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
        incan_platform_clock::release_free_heap();
        self.timing.mark("checked_heap_released");
        drop(release);
        let mut fragments = prepare_native_executable_surface(program)?;
        let linked_static_exports = fragments.as_mut().map_or_else(Arc::default, |surface| {
            Arc::new(std::mem::take(&mut surface.fragments.linked_statics))
        });
        let mut published_unions = Vec::new();
        let mut runtime_records = RuntimePlanRecords::read(self.dependencies.plan_products());
        let mut plan_admissions = PlanAdmissions::with_selection(self.selection.take());
        let mut open_callables = crate::rust_caller_open::OpenCallables::select(
            program.manifest.as_ref(),
            self.dependencies.open_native_callables,
        );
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
            &self.dependencies.externs,
            &mut open_callables,
        )?;
        open_callables.finish(program.manifest.as_mut());
        if self.dependencies.open_native_callables
            && let Some(manifest) = &program.manifest
        {
            tracing::debug!(target: "incan::invocation",
                library = %manifest.name, release = !self.overflow_checks,
                functions = plan.functions.iter().filter(|frame| !frame.open_parameters.is_empty()).count(),
                traits = plan.open_traits.len(), "open native publication");
        }
        let surface = if let (Some(surface), Some(manifest)) = (fragments, program.manifest.as_ref()) {
            // The Plan has consumed the provider modules. The archive reads only authored implementations.
            let authored = std::mem::take(&mut program.modules).split_off(program.own);
            let sources = publication_sources(
                &authored,
                &program.files[program.own..],
                &program.sources[program.own..],
                &self.project_root,
            );
            let native_exports: BTreeMap<_, _> = plan
                .exports
                .iter()
                .filter_map(|export| Some((export.declaration.as_ref()?, export.name.as_str())))
                .collect();
            let native_export = |identity: &CanonicalSymbolId| native_exports.get(identity).copied();
            let directory = self.output.parent().ok_or("library output has no directory")?;
            let mut stage = LoafPublicationStage::new(directory).map_err(|error| error.to_string())?;
            let surface = stage
                .encode_checked_archive(&manifest.name, |archive| {
                    surface.encode(manifest, true, native_export, &sources, &authored, archive)
                })
                .map_err(|error| error.to_string())?;
            report_uncovered_declarations(manifest, &surface, &sources);
            Some(StagedLibrarySurface { surface, stage })
        } else {
            None
        };
        if program.manifest.is_some() {
            // Library attempts publish their bodies to the Loaf archive and keep no resident namespace bodies.
            self.dependencies.graph_body_records.settle_namespace_retention();
            incan_platform_clock::release_free_heap();
        }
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
        drop(dependencies.graph_body_records);
        drop(dependencies.namespace_pages);
        let native_inputs = tracing::trace_span!(
            target: "incan::invocation", "incan_rustc_driver::prepare_native_inputs",
        )
        .entered();
        let library_facades = crate::library_exports::resolve_facades(
            &plan,
            self.program.manifest.as_ref(),
            &self.program.dependencies.loaves,
        )?;
        let native_externs = crate::native_crates::link_externs(
            &plan,
            &library_facades,
            &dependencies.externs,
            &self.loaves,
            &reached_names(&self.program),
            &dependencies.anchors,
            self.mixed_name.as_deref(),
        )?;
        drop(self.loaves);
        if let Some(documentation) = self.program.signature_documentation.as_deref() {
            let directory = self.output.parent().ok_or("native output has no staging directory")?;
            super::signature_documentation::write(directory, Some(documentation))?;
        }
        let body_evaluations = self.program.body_evaluations;
        let capabilities = std::mem::take(&mut self.program.capabilities);
        let captured_texts = if self.mixed_name.is_some() {
            self.program
                .files
                .iter()
                .zip(&mut self.program.sources)
                .filter(|(file, text)| !file.starts_with("pub::") && !text.is_empty())
                .map(|(file, text)| (file.clone(), std::mem::take(text)))
                .collect()
        } else {
            checked_program::take_captured_texts(&mut self.program)
        };
        let native_documentation = Arc::new(std::mem::take(&mut self.program.native_documentation));
        // A capture can contain only the edited files. Native spans also refer to the unchanged authored modules
        // selected by the checker, so their exact filenames remain inputs to the detached compiler.
        let mut source_paths = std::mem::take(&mut self.program.files);
        source_paths.retain(|file| Path::new(file).is_absolute());
        let closure = |manifest: &LibraryManifest| LoafNativeClosure {
            externs: native_externs.clone(),
            search: std::mem::take(&mut self.published_search),
            macro_externs: macro_externs(manifest, &dependencies.externs, &self.loaf_links),
        };
        let publication = library_publication(
            self.program,
            published_unions,
            self.output,
            surface,
            &dependencies.anchors,
            &self.project_root,
            &native_documentation,
            closure,
        )?;
        self.timing.mark("native_inputs_prepared");
        drop(native_inputs);
        let release = tracing::trace_span!(
            target: "incan::invocation", "incan_rustc_driver::release_planning_context",
        )
        .entered();
        // Native compilation consumes the Plan and the selected libraries. Keep the generation-guarded path views
        // for the next edit, but retire this request's decoded installed groups before the footprint decision.
        incan_frontend::loaf_index::settle_retained_loaves(true);
        // Stage publication before rustc starts. Native compilation consumes its plan while the encoded Loaf
        // members wait on disk for native success.
        let publication = publication
            .map(|(stage, publication)| stage.finish(publication))
            .transpose()?;
        // Return frontend and publication buffers before checking the native handoff limit.
        incan_platform_clock::release_free_heap();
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
        let native_library = if self.kind == UnitKind::Library {
            let metadata = crate::native_plan_report::library_metadata(
                &plan,
                &self.project_root,
                &self.identity.target,
                &mut rustc_args,
                &native_documentation,
            )?;
            dependencies
                .native_library_reuse
                .zip(metadata)
                .map(|(reuse, metadata)| {
                    reuse.prepare(
                        self.output,
                        &self.project_root,
                        &rustc_args[metadata],
                        &library_facades,
                        &captured_texts,
                        &native_documentation,
                    )
                })
                .transpose()?
        } else {
            None
        };
        rustc_args.extend(
            crate::foreign::clove_link_arguments(&plan, &self.cloves).map_err(|error| {
                self.receipt.deterministic();
                error.to_string()
            })?,
        );
        let kind = self.kind;
        let handoff = crate::rustc_process::RustcHandoff {
            plan: Arc::new(plan),
            crate_name: arguments[1].clone(),
            output: self.output.to_path_buf(),
            project_root: self.project_root,
            source_paths,
            sysroot: PathBuf::from(&arguments[3]),
            externs: native_externs,
            dependency_search_paths: dependencies.directories,
            rustc_args,
            access: self.access,
            shared_store: dependencies.shared_native,
            installed: dependencies.installed_native,
            kind,
            overflow_checks: self.overflow_checks,
            library_facades: Arc::new(library_facades),
            plan_record_report: plan_record_products.as_ref().and(dependencies.plan_record_report),
            plan_record_products,
            tests: (kind == UnitKind::Test)
                .then(|| serde_json::to_vec(&tests))
                .transpose()?,
            capability_catalog: (kind != UnitKind::Library)
                .then(|| serde_json::to_vec(&capabilities))
                .transpose()?,
            publication,
            checked_sources: Vec::new(),
            captured_sources: self.captured_sources,
            captured_texts,
            native_documentation,
            native_library,
            compact_definitions,
            macro_reach: None,
            admitted_carriers: None,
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
        let completed = if self
            .handoff
            .native_library
            .as_ref()
            .is_some_and(|receipt| receipt.reused)
        {
            self.handoff.publish_library()?;
            UnitCompiled::InProcess
        } else if hands_off.is_some_and(|hands_off| hands_off()) {
            UnitCompiled::HandedOff(self.handoff.hand_off(&self.identity, &mut self.timing)?)
        } else if let Some(deferred) = self.handoff.compile(&self.identity, false)? {
            UnitCompiled::HandedOff(deferred.hand_off(&self.identity, &mut self.timing)?)
        } else {
            UnitCompiled::InProcess
        };
        publish_body_count(self.body_count, &arguments[0]);
        Ok(completed)
    }
}

/// The caller admits provider counts only after the selected native compilation or reuse succeeds.
fn publish_body_count(count: Option<(PathBuf, usize)>, descriptor: &str) {
    if let Some((report, body_evaluations)) = count
        && let Err(reason) = crate::checked_body_counts::publish_provider(&report, descriptor, body_evaluations)
    {
        tracing::warn!(target: "incan::invocation", %reason, "provider body tally unavailable");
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
/// native closure, executable surface and install record. Drop the checked program before constructing the
/// publication records. Other units publish nothing.
fn library_publication(
    mut program: CheckedProgram,
    published_unions: Vec<NativeUnionDeclaration>,
    output: &Path,
    surface: Option<StagedLibrarySurface>,
    anchors: &NativeAnchors,
    root: &Path,
    native_documentation: &crate::spans::NativeDocumentation,
    closure: impl FnOnce(&LibraryManifest) -> LoafNativeClosure,
) -> Result<Option<(LoafPublicationStage, PreparedLoafPublication)>, String> {
    let Some(mut manifest) = program.manifest.take() else {
        return Ok(None);
    };
    publish_native_unions(&mut manifest, published_unions).map_err(|error| error.to_string())?;
    let directory = output.parent().ok_or("library output has no directory")?;
    let closure = closure(&manifest);
    let loaves = std::mem::take(&mut program.dependencies.loaves);
    let graph = program.graph.take();
    let authored_sources = std::mem::take(&mut program.authored_declaration_sources);
    if authored_sources.is_empty() && !native_documentation.is_empty() {
        return Err("compiled Loaf declaration positions require Oven's authored source inputs".into());
    }
    drop(program);
    let mut checker = incan_frontend::typechecker::TypeChecker::new();
    checker.set_loaves(Arc::clone(&loaves));
    let install = checker.loaf_install_record(&manifest.name, &manifest);
    drop(checker);
    loaves.validate_demands().map_err(|error| error.to_string())?;
    drop(loaves);
    let position_records = native_documentation
        .iter()
        .enumerate()
        .map(|(index, (path, positions))| {
            let file = Path::new(path)
                .strip_prefix(root)
                .map_err(|_| format!("source position record is outside the declaring Loaf: {path}"))?;
            let file = file.to_str().ok_or("source position record file is not UTF-8")?;
            incan_frontend::library_manifest::compiler_records::source_position_record(index, file, positions)
                .map_err(|error| error.to_string())
        })
        .collect::<Result<_, String>>()?;
    let StagedLibrarySurface { surface, stage } = surface.ok_or("library plan has no prepared executable surface")?;
    let prepared = prepare_loaf_publication(
        directory,
        manifest,
        surface,
        &closure,
        anchors,
        graph,
        Some(&install),
        position_records,
        Some(&authored_sources),
    )
    .map_err(|error| error.to_string())?;
    Ok(Some((stage, prepared)))
}
