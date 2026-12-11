//! Check a unit and lend its verified executable owners to the process that runs rustc.

use super::{
    Arc, BTreeSet, CheckedProgram, Dependencies, LibraryManifest, LoafNativeClosure, NativeAnchors,
    NativeUnionDeclaration, Path, PathBuf, PreparedSurface, RefusalReceipt, UnitCompiled, UnitDescription, UnitKind,
    callable_products, census_complete, check_compilation_source, native_crate_name, parse_dependencies,
    prepare_loaf_publication, publish_native_unions,
};

use super::checked_unit_spool::{CheckedSpoolProducts, CheckedUnitSpool};

#[path = "native_publication_receipt.rs"]
mod native_publication_receipt;
#[path = "native_trial_receipt.rs"]
mod native_trial_receipt;
#[path = "native_unit_trial.rs"]
mod native_unit_trial;
pub(crate) use native_trial_receipt::compile_native_handoff;

/// Compile one unit with the invocation's immutable-input retention policy; source checking and native execution
/// remain fresh for both short-lived and resident callers. A leading `--certify PATH` option names where a refusal
/// that unchanged inputs reproduce writes its receipt. Checking, lowering and native compilation retain their
/// separate refusal boundaries; only successful compilation publishes library artifacts. Native compilation runs in
/// this process unless `hands_off` answers yes after checking and the caller receives the checked receipt instead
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
    let mut checked = check_unit(arguments, unit, resident)?;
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
    identity: crate::identity::DriverIdentity,
    output: &'a Path,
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

/// Read the invocation's options and dependencies against the unit, then check its source.
fn check_unit(
    arguments: &[String],
    mut unit: UnitDescription,
    resident: bool,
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
        receipt,
        dependencies.graph_body_records.clone(),
        dependencies.graph_body_output.clone(),
        dependencies.collect_codegraph,
    )?;
    dependencies.graph_body_records.report_contextual_ranked_owner();
    Ok(CheckedUnit {
        identity,
        output: Path::new(&arguments[2]),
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
