//! One unit through the native pipeline: check its source, lower its plan, and compile or hand off rustc.

use super::{
    Arc, BTreeSet, CanonicalSymbolId, CheckedProgram, Dependencies, LibraryManifest, LoafNativeClosure, NativeAnchors,
    NativeUnionDeclaration, Path, PathBuf, PlanAdmissions, PreparedSurface, RefusalReceipt, RuntimePlanRecords,
    UnitCompiled, UnitDescription, UnitKind, callable_products, census_complete, check_compilation_source,
    checked_program, lower_compilation_plan, macro_externs, native_crate_name, parse_dependencies,
    prepare_loaf_publication, prepare_native_executable_surface, publication_sources, publish_native_unions,
    reached_names, report_uncovered_declarations,
};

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
    let mut checked = check_unit(arguments, unit, resident, timing)?;
    if census_complete(&mut checked.program, checked.kind, checked.overflow_checks)? {
        return Ok(UnitCompiled::InProcess);
    }
    let receipt = checked.receipt.clone();
    let prepared = receipt.checked_warnings(|| {
        let lowered = checked.lower()?;
        checked.prepare_native(lowered, arguments)
    })?;
    prepared.compile(arguments, hands_off)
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
    let rust = dependencies.rust_facts(&unit, Path::new(&arguments[3]));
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
        let recorded_layouts = match (&self.dependencies.namespace_pages, &self.dependencies.graph_body_output) {
            (Some(pages), Some(output)) => pages.prepare_layouts(program, &self.project_root, output)?,
            _ => Arc::default(),
        };
        // Return the checker and publication pages before lowering allocates its contexts.
        incan_platform::release_free_heap();
        self.timing.mark("checked_heap_released");
        let mut fragments = prepare_native_executable_surface(program)?;
        let publication_owners = if fragments.is_some() {
            program.modules[program.own..]
                .iter()
                .map(|module| module.module_id.path().to_owned())
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let linked_static_exports = fragments.as_mut().map_or_else(Arc::default, |surface| {
            Arc::new(std::mem::take(&mut surface.fragments.linked_statics))
        });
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
                let sources = publication_sources(program, &publication_owners, &self.project_root);
                let native_export = |identity: &CanonicalSymbolId| {
                    let name = incan_semantics_core::encode_incan_symbol_identity(identity);
                    plan.exports.iter().any(|export| export.name == name)
                };
                let surface = surface
                    .encode(manifest, true, native_export, &sources)
                    .map_err(|error| error.to_string())?;
                report_uncovered_declarations(manifest, &surface, &sources);
                Ok::<_, String>(surface)
            })
            .transpose()?;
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

    /// Finish the remaining source and library publication reads before publishing native plan records.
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
        let library_facades = crate::library_exports::resolve_facades(&plan, self.program.manifest.as_ref())?;
        let native_externs = crate::native_crates::link_externs(
            &plan,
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
        let body_evaluations = self.program.body_evaluations;
        let captured_texts = checked_program::take_captured_texts(&mut self.program);
        drop(self.program);
        drop(dependencies.graph_body_records);
        drop(dependencies.namespace_pages);
        // Return freed frontend pages before the plan-record writer allocates its own buffers.
        incan_platform::release_free_heap();
        self.timing.mark("frontend_heap_released");

        // ---- Publish records using the plan and its selected evidence ----
        let mut plan_record_products = dependencies.plan_record_products;
        if let (Some(products), Some(report)) = (&mut plan_record_products, &dependencies.plan_record_report) {
            let _publication = tracing::trace_span!(
                target: "incan::invocation", "incan_rustc_driver::publish_plan_records",
            )
            .entered();
            products.compact_notes = incan_lowering::publish_plan_records(
                &plan,
                &products.root.to_string_lossy(),
                &report.to_string_lossy(),
                &plan_admissions,
            )?;
            runtime_records.publish(&products.root)?;
        }

        // ---- Native process inputs ----
        // Clove archives a checked binding links are found in the directories Oven compiled them into (RFC 159).
        let mut rustc_args = dependencies.rustc_args;
        rustc_args.extend(
            crate::foreign::clove_link_arguments(&plan, &self.cloves).map_err(|error| {
                self.receipt.deterministic();
                error.to_string()
            })?,
        );
        let kind = self.kind;
        let handoff = crate::rustc_process::RustcHandoff {
            plan,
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
            plan_record_report: dependencies.plan_record_report,
            plan_record_products,
            tests: (kind == UnitKind::Test)
                .then(|| serde_json::to_vec(&tests))
                .transpose()?,
            publication,
            checked_sources: Vec::new(),
            captured_sources: self.captured_sources,
            captured_texts,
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
