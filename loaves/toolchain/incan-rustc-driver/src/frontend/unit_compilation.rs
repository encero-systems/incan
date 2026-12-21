//! One unit through the native pipeline: check its source, lower its plan, and compile or hand off rustc.

use std::collections::BTreeMap;
use std::sync::Mutex;

use super::{
    Arc, BTreeSet, CheckedProgram, Dependencies, LibraryManifest, LoafNativeClosure, NativeAnchors,
    NativeUnionDeclaration, Path, PathBuf, PreparedSurface, RefusalReceipt, UnitCompiled, UnitDescription, UnitKind,
    callable_products, census_complete, check_compilation_source, checked_program, native_crate_name,
    parse_dependencies, prepare_loaf_publication, publish_native_unions,
};
use incan_driver::loaf_publication::{LoafPublicationStage, StagedLoafPublication};

use super::checked_unit_spool::{AuthoredSpoolInput, CheckedSpoolProducts, CheckedUnitSpool};

#[path = "native_body_inputs.rs"]
mod native_body_inputs;
#[path = "native_positioned_handoff.rs"]
mod native_positioned_handoff;
pub(crate) use native_positioned_handoff::{
    CheckedWorker, MAGIC as POSITIONED_NATIVE_HANDOFF, compile_positioned_handoff,
};
#[path = "native_unit_trial.rs"]
mod native_unit_trial;

#[cfg(test)]
mod checked_fixture {
    use super::native_unit_trial::PreparedCheckedNative;
    use super::{Arc, BTreeMap, UnitDescription, UnitIntake, UnitKind};
    use crate::adapter::CheckedNativeCompilation;
    use sha2::{Digest, Sha256};
    use std::path::Path;

    /// Admit a real described library, including the installed declarations it reaches, before any body demand.
    pub(crate) fn prepare_fixture_native(
        source: &Path,
        description: &[u8],
        output: &Path,
        bakery: &Path,
        authored: &[&str],
    ) -> Result<(CheckedNativeCompilation, Option<tempfile::TempDir>), Box<dyn std::error::Error>> {
        let prepared = prepare_fixture_unit(
            source,
            description,
            output,
            bakery,
            authored,
            UnitKind::Library,
            verify_stored_carrier_wire,
        )?;
        Ok((prepared.native, prepared.staging))
    }

    /// Prepare a cold program that reads a scalar declared by another source module.
    pub(crate) fn prepare_fixture_sibling_scalar(
        source: &Path,
        description: &[u8],
        output: &Path,
        bakery: &Path,
        transfer: bool,
    ) -> Result<(CheckedNativeCompilation, Option<tempfile::TempDir>), Box<dyn std::error::Error>> {
        let prepared = prepare_fixture_unit(
            source,
            description,
            output,
            bakery,
            &["main.incn", "reader.incn", "provider.incn"],
            UnitKind::Program,
            verify_sibling_scalar_wire,
        )?;
        if transfer {
            let (native, stage) = prepared.reopen_fixture_transfer(output)?;
            Ok((native, Some(stage)))
        } else {
            Ok((prepared.native, prepared.staging))
        }
    }

    /// Admit the fixture's real authored modules and installed declarations through the unit intake.
    fn prepare_fixture_unit(
        source: &Path,
        description: &[u8],
        output: &Path,
        bakery: &Path,
        authored: &[&str],
        kind: UnitKind,
        verify: impl FnOnce(&super::CheckedProgram) -> Result<(), String>,
    ) -> Result<PreparedCheckedNative, Box<dyn std::error::Error>> {
        let mut unit = UnitDescription::parse(description, source).map_err(|why| why.message)?;
        let inputs = authored
            .iter()
            .map(|&path| {
                let bytes = std::fs::read(unit.project_root.join(path))?;
                Ok::<_, std::io::Error>((path.to_owned(), Sha256::digest(bytes).into()))
            })
            .collect::<Result<BTreeMap<_, _>, _>>()?;
        unit.authored_source_inputs = Some(Arc::new(inputs));
        let identity = crate::identity::verify_loaded_test_sysroot()
            .map_err(|why| format!("verify stored fixture sysroot: {why:?}"))?;
        // The sysroot can live in the host cache. The unit names the generation that owns its standard Loaves.
        let toolchain = unit
            .loaves
            .iter()
            .filter(|loaf| loaf.standard)
            .find_map(|loaf| loaf.dir.ancestors().find(|dir| dir.join("toolchain.json").is_file()))
            .ok_or("the fixture has no installed standard Loaf")?;
        let description_path = output.with_extension("unit.json");
        std::fs::write(&description_path, description)?;
        let mut arguments = vec![
            description_path.to_string_lossy().into_owned(),
            "stored_probe".to_owned(),
            output.to_string_lossy().into_owned(),
            identity.sysroot.to_string_lossy().into_owned(),
            "--bakery-root".to_owned(),
            bakery.to_string_lossy().into_owned(),
            "--toolchain-root".to_owned(),
            toolchain.to_string_lossy().into_owned(),
        ];
        if kind == UnitKind::Library {
            arguments.push("--library".to_owned());
        }
        let intake = UnitIntake::new(&arguments, unit, crate::native_timing::Timing::requested())?;
        let mut checked = intake.check(false, None, None, None, None)?;
        assert_eq!(checked.kind, kind);
        verify(&checked.program)?;
        checked.prepare_checked_native(&arguments)
    }

    /// Check the reader's own projected directory before native preparation joins the producer module.
    fn verify_sibling_scalar_wire(program: &super::CheckedProgram) -> Result<(), String> {
        use incan_frontend::typechecker::executable_frames::nominal_planning::{
            decode_nominal_frames, encode_nominal_frames,
        };
        use internal_models_native::namespace_nominal_records::StaticCollectionOperation;
        use internal_models_native::namespace_operation_sites::{OperationFact, OperationFactKind, OperationInput};

        let reader = program.modules[program.own..]
            .iter()
            .find(|module| module.bodies.iter().any(|body| body.name == "read"))
            .ok_or("sibling scalar fixture lost its reader module")?;
        assert!(reader.static_declarations.is_empty());
        let frames = incan_lowering::namespace_nominal_frames(reader, &reader.loaf_callables);
        let restored = decode_nominal_frames(&encode_nominal_frames(&frames)?)?;
        assert_eq!(restored, frames);
        let frame = restored
            .iter()
            .find(|frame| frame.canonical.declaration_name == "read")
            .ok_or("sibling scalar fixture lost its checked read")?;
        let [read] = frame.demands.static_collections.as_slice() else {
            return Err("sibling scalar fixture did not retain one whole-cell intent".into());
        };
        assert_eq!(read.operation, StaticCollectionOperation::ScalarRead);
        assert_eq!(read.storage.storage.declaration_name, "VALUE");
        let sites = frame
            .demands
            .operation_sites
            .as_ref()
            .ok_or("sibling scalar lost its checked operation sites")?;
        assert!(
            sites.operations.iter().any(|operation| {
                operation.address.input == OperationInput::Result
                    && operation.facts
                        == [OperationFact {
                            kind: OperationFactKind::StaticCollection,
                            position: 0,
                        }]
            }),
            "sibling scalar did not retain the exact result position"
        );
        let frame = restored
            .iter()
            .find(|frame| frame.canonical.declaration_name == "combine")
            .ok_or("sibling scalar fixture lost its checked binary inputs")?;
        let sites = frame
            .demands
            .operation_sites
            .as_ref()
            .ok_or("binary inputs lost their operation sites")?;
        let cell = |operation: &internal_models_native::namespace_operation_sites::CheckedOperation| {
            let [
                OperationFact {
                    kind: OperationFactKind::StaticCollection,
                    position,
                },
            ] = operation.facts.as_slice()
            else {
                return None;
            };
            Some(
                frame
                    .demands
                    .static_collections
                    .get(*position)?
                    .storage
                    .storage
                    .declaration_name
                    .as_str(),
            )
        };
        assert!(
            sites.operations.iter().any(|left| {
                left.address.input == OperationInput::WrittenArgument(0)
                    && cell(left) == Some("VALUE")
                    && sites.operations.iter().any(|right| {
                        right.address.site != left.address.site
                            && sites.sites[left.address.site.0].parent == sites.sites[right.address.site.0].parent
                            && right.address.input == OperationInput::WrittenArgument(0)
                            && cell(right) == Some("OTHER")
                    })
            }),
            "the checked temporaries must each retain their own source cell read: {:?}\n{}",
            sites.operations,
            reader
                .bodies
                .iter()
                .find(|body| body.name == "combine")
                .ok_or("missing combine body")?
                .render_snapshot()
        );
        Ok(())
    }

    /// Verify that the published tape retains the stored receiver carrier selected by ordinary checking.
    fn verify_stored_carrier_wire(program: &super::CheckedProgram) -> Result<(), String> {
        use incan_frontend::typechecker::executable_frames::nominal_planning::{
            decode_nominal_frames, encode_nominal_frames,
        };
        use internal_models_native::namespace_nominal_records::FrameCarrierRead;

        let mut stored_walk = false;
        let mut stored_restore = false;
        for module in &program.modules[program.own..] {
            let facts = incan_lowering::namespace_nominal_frames(module, &module.loaf_callables);
            let restored = decode_nominal_frames(&encode_nominal_frames(&facts)?)?;
            assert_eq!(restored, facts);
            stored_walk |= restored.iter().any(|frame| {
                frame
                    .demands
                    .carriers
                    .iter()
                    .any(|read| matches!(read, FrameCarrierRead::StoredWalk(_)))
            });
            stored_restore |= restored.iter().any(|frame| {
                frame
                    .demands
                    .native_calls
                    .iter()
                    .any(|call| call.stored_reconstruction_arguments().is_some())
            });
        }
        assert!(stored_walk, "the published tape never exercised a stored walk receiver");
        assert!(
            stored_restore,
            "the published tape never exercised a stored reconstruction"
        );
        Ok(())
    }
}

#[cfg(test)]
pub(crate) use checked_fixture::{prepare_fixture_native, prepare_fixture_sibling_scalar};

/// Stage and publish the checked Incan analysis graph requested by a mixed compilation.
fn publish_mixed_graph(path: Option<PathBuf>, graph: Option<Vec<u8>>) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(path) = path {
        let graph = graph.ok_or("mixed analysis produced no checked Incan graph")?;
        let parent = path.parent().ok_or("mixed Incan graph has no output directory")?;
        let mut staged = tempfile::NamedTempFile::new_in(parent)?;
        std::io::Write::write_all(&mut staged, &graph)?;
        staged.persist(path)?;
    }
    Ok(())
}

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
    let (unit, description) = UnitDescription::read_with_bytes(unit_path).map_err(|error| error.message)?;
    timing.mark("unit_descriptor");
    let source_path = unit.source.clone();
    let _invocation = tracing::trace_span!(target: "incan::invocation", "incan_rustc_driver::compile_unit", input = %source_path.display()).entered();
    let report = arguments[4..]
        .windows(2)
        .find(|pair| pair[0] == "--plan-record-report")
        .map(|pair| Path::new(&pair[1]));
    let installed_reads = incan_frontend::loaf_index::InstalledRecordReads::begin(report);
    let test_layout = crate::test_planning::stage(&unit)?;
    let mut intake = UnitIntake::new(arguments, unit, timing)?;
    if let Some(source) = intake.dependencies.mixed_rust.take() {
        return intake.compile_mixed(arguments, resident, source, test_layout);
    }
    let mut checked = intake.check(resident, None, None, None, test_layout)?;
    if census_complete(&mut checked.program, checked.kind, checked.overflow_checks)? {
        installed_reads.finish()?;
        return Ok(UnitCompiled::InProcess);
    }
    let receipt = checked.receipt.clone();
    installed_reads.finish()?;
    receipt.checked_warnings(|| checked.compile_native_trial(arguments, &description, hands_off))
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
        test_layout: Option<crate::test_unit::TestLayout>,
    ) -> Result<UnitCompiled, Box<dyn std::error::Error>> {
        use crate::adapter::{MixedArchive, MixedBodies, MixedCompiler, MixedDeclarations, MixedInputs};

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
            test_layout.as_ref(),
        )?;
        let written = crate::rust_imports::mixed_declarations(
            sources.modules(),
            sources.loaves(),
            &native_name,
            (self.unit.kind == UnitKind::Library).then_some(self.unit.package.as_str()),
        )?;
        let debug_sources = self.prepare_mixed_debug_sources(analysis_only, &sources, &written.plan)?;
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
        let mut incan_graph = None;
        let mut body_count = None;
        let archive_receipt = compiler.compile(declarations, |headers| {
            let mut checked = self
                .check(resident, Some(sources), Some(headers), Some(native_name), test_layout)
                .map_err(|error| error.to_string())?;
            if incan_graph_path.is_some() {
                incan_graph = checked.program.graph.take();
            }
            let receipt = checked.receipt.clone();
            let prepared = receipt
                .checked_warnings(|| checked.prepare_checked_native(arguments))
                .map_err(|error| error.to_string())?;
            publication = prepared.publication;
            body_count = prepared.count_report.map(|report| (report, prepared.body_evaluations));
            let archive = if analysis_only {
                None
            } else {
                checked
                    .dependencies
                    .native_library_reuse
                    .take()
                    .map(|request| MixedArchive {
                        request,
                        arguments: prepared.rustc_args,
                        target: checked.identity.target,
                        output: checked.output.to_path_buf(),
                        facades: prepared.library_facades,
                    })
            };
            Ok(MixedBodies {
                checked: prepared.native,
                report: prepared.report,
                products: prepared.products.map(|records| records.root),
                staging: prepared.staging,
                source_texts: prepared.captured_texts,
                native_documentation: prepared.native_documentation,
                archive,
            })
        })?;
        publish_mixed_graph(incan_graph_path, incan_graph)?;
        if let Some(receipt) = archive_receipt {
            receipt.write(output)?;
        }
        if !analysis_only
            && let Some((report, body_evaluations)) = body_count
            && let Err(reason) = crate::checked_body_counts::publish_provider(&report, &arguments[0], body_evaluations)
        {
            tracing::warn!(target: "incan::invocation", %reason, "provider body tally unavailable");
        }
        if !analysis_only && let Some(products) = publication {
            let directory = output.parent().ok_or("mixed library output has no directory")?;
            products.publish(directory)?;
        }
        Ok(UnitCompiled::InProcess)
    }

    /// Disambiguate the selected mixed archive and retain debug source only for a native debug library.
    fn prepare_mixed_debug_sources(
        &mut self,
        analysis_only: bool,
        sources: &checked_program::CollectedAttempt,
        plan: &crate::plan::Plan,
    ) -> Result<Option<crate::spans::MixedDebugSources>, Box<dyn std::error::Error>> {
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
                    plan,
                )
            })
            .transpose()?;
        Ok(debug_sources)
    }

    /// Check the authored source once the selected local Rust headers, if any, are available.
    fn check(
        self,
        resident: bool,
        collected: Option<checked_program::CollectedAttempt>,
        headers: Option<Arc<incan_frontend::rust_abi_cache::RustAbiCache>>,
        mixed_name: Option<String>,
        test_layout: Option<crate::test_unit::TestLayout>,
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
            test_layout,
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

/// One native unit's checked reader, with custody of the private staging directory through its last consumer.
struct StagedCheckedBodies {
    reader: Arc<incan_lowering::SpooledExecutables<std::fs::File>>,
    receipt: CheckedUnitSpool,
    directory: tempfile::TempDir,
}

impl StagedCheckedBodies {
    /// Issue and open the exact per-owner checked archive and its selected product inputs beside the unit's output.
    fn issue<'a, 'source>(
        output: &Path,
        layouts: &mut incan_lowering::RecordedLayouts,
        modules: impl Iterator<Item = AuthoredSpoolInput<'a, 'source>>,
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
        let reader = lease.clone().install(directory.path(), layouts)?;
        Ok(Some(Self {
            reader,
            receipt: lease,
            directory,
        }))
    }
}

/// Borrow the same authenticated dependency index after releasing the checker's owned projections.
#[derive(Debug)]
struct PlanDependencies {
    loaves: Arc<incan_frontend::loaf_index::LoafIndex>,
    definitions: Mutex<BTreeMap<String, Option<RustDefinition>>>,
    generations: Mutex<BTreeMap<String, Option<Arc<str>>>>,
}

type RustDefinition = (String, incan_frontend::rust_abi_cache::LibraryDeclarationKey);

/// Exact dependency key components that the prepared worker can use without the producer's Loaf index.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct PlanDependencyReceipt {
    definitions: BTreeMap<String, Option<RustDefinition>>,
    generations: BTreeMap<String, String>,
}

impl PlanDependencies {
    /// Retain the checked dependency producer and memoize only demanded key components.
    fn new(loaves: &Arc<incan_frontend::loaf_index::LoafIndex>) -> Self {
        Self {
            loaves: Arc::clone(loaves),
            definitions: Mutex::default(),
            generations: Mutex::default(),
        }
    }

    /// Settle the remaining package keys for the selected published executables and retain earlier native lookups.
    fn receipt<'a>(&self, published: impl Iterator<Item = &'a str>) -> Result<PlanDependencyReceipt, String> {
        use incan_lowering::PlanDependencySource;
        for owner in published {
            self.package_generation(owner);
        }
        let definitions = self.definitions.lock().map_err(|why| why.to_string())?.clone();
        let generations = self
            .generations
            .lock()
            .map_err(|why| why.to_string())?
            .iter()
            .filter_map(|(name, generation)| Some((name.clone(), generation.as_deref()?.to_owned())))
            .collect();
        Ok(PlanDependencyReceipt {
            definitions,
            generations,
        })
    }
}

impl incan_lowering::PlanDependencySource for PlanDependencies {
    /// Follow the admitted Rust path lookup to the defining declaration.
    fn definition(&self, path: &str) -> Option<RustDefinition> {
        let mut definitions = self.definitions.lock().ok()?;
        if let Some(definition) = definitions.get(path) {
            return definition.clone();
        }
        let definition = self.loaves.rust_declaration_identity(path);
        definitions.insert(path.to_owned(), definition.clone());
        definition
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

impl incan_lowering::PlanDependencySource for PlanDependencyReceipt {
    /// Lend the same definition used when the compiler prepared the native declaration.
    fn definition(&self, path: &str) -> Option<RustDefinition> {
        self.definitions.get(path)?.clone()
    }

    /// Lend the manifest identity of the selected implementation supplier.
    fn package_generation(&self, library: &str) -> Option<Arc<str>> {
        self.generations
            .get(library)
            .map(|generation| Arc::from(generation.as_str()))
    }
}

/// A library unit's prepared Loaf publication beside its output: its manifest with the published native unions, its
/// native closure, executable surface and install record. Drop the checked program before constructing the
/// publication records. Other units publish nothing.
fn library_publication(
    program: &mut CheckedProgram,
    published_unions: Vec<NativeUnionDeclaration>,
    output: &Path,
    surface: Option<(PreparedSurface, LoafPublicationStage)>,
    anchors: &NativeAnchors,
    root: &Path,
    closure: impl FnOnce(&LibraryManifest) -> LoafNativeClosure,
) -> Result<Option<StagedLoafPublication>, String> {
    let Some(mut manifest) = program.manifest.take() else {
        return Ok(None);
    };
    publish_native_unions(&mut manifest, published_unions).map_err(|error| error.to_string())?;
    let directory = output.parent().ok_or("library output has no directory")?;
    let closure = closure(&manifest);
    let loaves = std::mem::take(&mut program.dependencies.loaves);
    let graph = program.graph.take();
    let authored_sources = std::mem::take(&mut program.authored_declaration_sources);
    if authored_sources.is_empty() && !program.native_documentation.is_empty() {
        return Err("compiled Loaf declaration positions require Oven's authored source inputs".into());
    }
    let mut checker = incan_frontend::typechecker::TypeChecker::new();
    checker.set_loaves(Arc::clone(&loaves));
    let install = checker.loaf_install_record(&manifest.name, &manifest);
    drop(checker);
    loaves.validate_demands().map_err(|error| error.to_string())?;
    drop(loaves);
    let position_records = program
        .native_documentation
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
    let (surface, stage) = surface.ok_or("library declarations have no prepared executable surface")?;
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
    stage.finish(prepared).map(Some).map_err(|why| why.to_string())
}
