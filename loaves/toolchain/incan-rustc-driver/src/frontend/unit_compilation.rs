//! One unit through the native pipeline: check its source, lower its plan, and compile or hand off rustc.

use std::collections::BTreeMap;
use std::sync::Mutex;

use super::{
    Arc, BTreeSet, CheckFailure, CheckedProgram, Dependencies, LibraryManifest, LoafNativeClosure, NativeAnchors,
    NativeUnionDeclaration, Path, PathBuf, PreparedSurface, RefusalReceipt, UnitCompiled, UnitDescription, UnitKind,
    callable_products, census_complete, check_compilation_source, check_observation::CheckObservation, checked_program,
    parse_dependencies, prepare_loaf_publication, publish_native_unions,
};
use incan_driver::loaf_publication::{LoafPublicationStage, StagedLoafPublication};

#[path = "native_positioned_handoff.rs"]
mod native_positioned_handoff;
#[cfg(test)]
pub(crate) use native_positioned_handoff::qualify_positioned_packet;
pub(crate) use native_positioned_handoff::{
    CheckedWorker, MAGIC as POSITIONED_NATIVE_HANDOFF, compile_positioned_handoff,
};
#[path = "mixed_check.rs"]
mod mixed_check;
pub(super) use mixed_check::check_mixed;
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
    ) -> Result<(CheckedNativeCompilation, tempfile::TempDir), Box<dyn std::error::Error>> {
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
    ) -> Result<(CheckedNativeCompilation, tempfile::TempDir), Box<dyn std::error::Error>> {
        let prepared = prepare_fixture_unit(
            source,
            description,
            output,
            bakery,
            &["main.incn", "reader.incn", "provider.incn"],
            UnitKind::Program,
            |_| Ok(()),
        )?;
        if transfer {
            prepared.reopen_fixture_transfer()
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
        let description_path = output.with_extension("unit.comic");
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

    /// Verify that the published tape retains the stored receiver carrier selected by ordinary checking.
    fn verify_stored_carrier_wire(program: &super::CheckedProgram) -> Result<(), String> {
        use incan_frontend::typechecker::executable_frames::nominal_planning::{
            decode_nominal_frames, encode_nominal_frames,
        };
        use internal_models_native::namespace_nominal_records::FrameCarrierRead;

        let mut stored_walk = false;
        for module in &program.modules[program.own..] {
            let facts = incan_lowering::namespace_nominal_frames(module);
            let restored = decode_nominal_frames(&encode_nominal_frames(&facts, None)?)?;
            assert_eq!(restored, facts);
            stored_walk |= restored.iter().any(|frame| {
                frame
                    .demands
                    .carriers
                    .iter()
                    .any(|read| matches!(read, FrameCarrierRead::StoredWalk(_)))
            });
        }
        assert!(stored_walk, "the published tape never exercised a stored walk receiver");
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
        crate::adapter::publish_staged(staged, &path)?;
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
    let _linked_crates = unit.enter_linked_crates();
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
        let compiled = intake.compile_mixed(arguments, resident, source, test_layout)?;
        installed_reads.finish()?;
        return Ok(compiled);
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
        mut source: crate::adapter::MixedRustSource,
        test_layout: Option<crate::test_unit::TestLayout>,
    ) -> Result<UnitCompiled, Box<dyn std::error::Error>> {
        use crate::adapter::MixedArchive;

        let native_name = source.name.clone();
        let output = self.output;
        let analysis_only = source.analysis_only;
        let incan_graph_path = source.incan_graph.take().map(std::path::PathBuf::from);
        self.dependencies.collect_codegraph |= incan_graph_path.is_some();
        let sources = self.collect_mixed(&native_name, resident, test_layout.as_ref(), None)?;
        let (declarations, compiler) = self.open_mixed(source, &sources)?;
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
            let mut prepared = receipt
                .checked_warnings(|| checked.prepare_checked_native(arguments))
                .map_err(|error| error.to_string())?;
            publication = prepared.publication.take();
            body_count = prepared
                .count_report
                .take()
                .map(|report| (report, prepared.body_evaluations));
            let archive = if analysis_only {
                None
            } else {
                checked
                    .dependencies
                    .native_library_reuse
                    .take()
                    .map(|request| MixedArchive {
                        request,
                        arguments: std::mem::take(&mut prepared.rustc_args),
                        target: checked.identity.target,
                        output: checked.output.to_path_buf(),
                        facades: std::mem::take(&mut prepared.library_facades),
                    })
            };
            Ok(prepared.into_mixed(archive))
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

    /// Collect the mixed unit's Incan sources with its own Rust crate among the crates they can import, and with the
    /// tokens of a check's `document` module.
    fn collect_mixed(
        &mut self,
        native_name: &str,
        resident: bool,
        test_layout: Option<&crate::test_unit::TestLayout>,
        document: Option<PathBuf>,
    ) -> Result<checked_program::CollectedAttempt, CheckFailure> {
        self.unit.rust_crates.insert(native_name.to_owned());
        checked_program::collect_mixed_sources(
            &self.unit,
            &self.dependencies.rust_facts(),
            resident,
            &self.receipt,
            &self.dependencies.graph_body_records,
            test_layout,
            document,
        )
    }

    /// Project the collected sources' written declarations and prepare the one rustc session both languages share.
    fn open_mixed(
        &mut self,
        source: crate::adapter::MixedRustSource,
        sources: &checked_program::CollectedAttempt,
    ) -> Result<(crate::adapter::MixedDeclarations, crate::adapter::MixedCompiler), Box<dyn std::error::Error>> {
        let written = crate::rust_imports::mixed_declarations(
            sources.modules(),
            sources.entry(),
            sources.loaves(),
            &source.name,
            self.unit.source_package(),
            self.unit.kind == UnitKind::Library,
        )?;
        let debug_sources = self.prepare_mixed_debug_sources(source.analysis_only, sources, &written.plan)?;
        let declarations = crate::adapter::MixedDeclarations {
            written,
            requests: incan_driver::session::imported_rust_paths(sources.modules()),
            debug_sources,
        };
        let compiler = crate::adapter::MixedCompiler::prepare(crate::adapter::MixedInputs {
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
        Ok((declarations, compiler))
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
        let (checked, _) = self.check_observed(resident, collected, headers, mixed_name, test_layout, None);
        Ok(checked?)
    }

    /// Check as [`Self::check`] does, keeping why checking stopped whole and returning the observation of a check
    /// command that asked for one.
    fn check_observed(
        self,
        resident: bool,
        collected: Option<checked_program::CollectedAttempt>,
        headers: Option<Arc<incan_frontend::rust_abi_cache::RustAbiCache>>,
        mixed_name: Option<String>,
        test_layout: Option<crate::test_unit::TestLayout>,
        observation: Option<CheckObservation>,
    ) -> (Result<CheckedUnit<'a>, CheckFailure>, Option<CheckObservation>) {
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
        let loaf_links = unit.loaves.iter().map(|loaf| loaf.native_crate.clone()).collect();
        let access = unit.toolchain_access.clone();
        let cloves = unit.cloves.clone();
        let checked = check_compilation_source(
            unit,
            rust,
            resident,
            receipt.clone(),
            dependencies.graph_body_records.clone(),
            dependencies.graph_body_output.clone(),
            dependencies.collect_codegraph,
            collected,
            test_layout,
            observation,
        );
        let program = match checked
            .result
            .and_then(|product| product.into_program().map_err(CheckFailure::from))
        {
            Ok(program) => program,
            Err(failure) => return (Err(failure), checked.observation),
        };
        dependencies.graph_body_records.report_contextual_ranked_owner();
        let unit = CheckedUnit {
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
        };
        (Ok(unit), checked.observation)
    }
}

/// Borrow the same authenticated dependency index after releasing the checker's owned projections.
#[derive(Debug)]
struct PlanDependencies {
    bodies: super::native_body_reads::BodyReads,
    loaves: Arc<incan_frontend::loaf_index::LoafIndex>,
    definitions: Mutex<BTreeMap<String, Option<RustDefinition>>>,
    generations: Mutex<BTreeMap<String, Option<Arc<str>>>>,
}

type RustDefinition = (String, incan_frontend::rust_abi_cache::LibraryDeclarationKey);

impl PlanDependencies {
    /// Retain the checked dependency producer and memoize only demanded key components.
    fn new(loaves: &Arc<incan_frontend::loaf_index::LoafIndex>) -> Self {
        Self {
            bodies: super::native_body_reads::BodyReads::default(),
            loaves: Arc::clone(loaves),
            definitions: Mutex::default(),
            generations: Mutex::default(),
        }
    }
}

impl incan_lowering::PlanDependencySource for PlanDependencies {
    /// Add the body selected by native lowering to this request's certificate.
    fn record_body(&self, identity: &incan_semantics_core::CanonicalSymbolId) -> Result<(), String> {
        self.bodies.record(&self.loaves, identity)
    }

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
            let file = crate::frontend::source_keys::source_key(root, Path::new(path))
                .ok_or_else(|| format!("source position record is outside the declaring Loaf: {path}"))?;
            incan_frontend::library_manifest::compiler_records::source_position_record(index, &file, positions)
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
