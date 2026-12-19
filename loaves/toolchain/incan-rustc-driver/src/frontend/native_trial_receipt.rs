//! Reopen checked declaration and executable leases in the driver process that owns rustc.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::OpenOptions;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use incan_driver::session::CompilationSession;
use incan_frontend::executable_resolution::PublishedCallableFiles;
use incan_frontend::library_manifest::compiler_records::{AuthoredDeclarationSources, AuthoredSource};
use incan_frontend::loaf_index::LoafIndex;
use incan_frontend::module::{canonicalize_library_declaration_module_path, canonicalize_source_module_segments};
use incan_frontend::typechecker::executable_frames::nominal_planning::encode_nominal_frames;
use incan_lowering::{AuthoredProductInputs, RecordedLayouts};
use incan_semantics_core::body_ir::BodyIrModule;
use incan_semantics_core::executable_representation::{
    CompiledSurfaceBodies, CoverageReason, ExecutableDiagnosticFacts, PublishedSource,
};
use incan_semantics_core::{CanonicalSymbolId, CompilerNodeId};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::native_publication_receipt::{NativePublication, NativePublicationReceipt};
use super::native_unit_trial::NativeSurface;
use super::{CheckedUnit, UnitDescription, UnitKind, callable_products, native_crate_name, parse_dependencies};
use crate::dependency_report::RootOrigin;
use crate::frontend::checked_declaration_archive::CheckedDeclarationArchive;
use crate::frontend::checked_unit_spool::{AuthoredSpoolInput, CheckedSpoolProducts, CheckedUnitSpool};
use crate::frontend::namespace_lease::NamespaceLeases;
use crate::frontend::{
    CheckedProgram, LoafSurfaceFragments, RuntimeDependencyContext, UnitCompiled, prepare_native_executable_surface,
    prepare_runtime_layouts, publication_sources, report_uncovered_declarations,
};

#[path = "native_source_receipt.rs"]
mod source_receipts;
use crate::frontend::native_loaf_receipt::NativeLoafReceipt;
use source_receipts::NativeSourceReceipt;

/// Version 7 identifies linked Loaf implementation ranges by their checked declaration roles.
const MAGIC: &[u8] = b"incan.checked-native-handoff/7\n";

/// The worker's already verified sysroot and fixed exchange for one authenticated request.
pub(crate) struct CheckedWorker<'a> {
    pub(crate) identity: &'a crate::identity::DriverIdentity,
    pub(crate) exchange: &'a Path,
    pub(crate) link_options: &'a [String],
}

/// The exact bytes and request staging owned by an ordinary handoff producer.
pub(super) struct CheckedHandoffOwner<'a> {
    pub(super) packet: &'a Path,
    pub(super) staging: &'a Path,
    pub(super) digest: [u8; 32],
}

/// A checked program's exact input handles and the metadata needed to restore its declaration scope.
#[derive(Serialize, Deserialize)]
struct NativeTrialReceipt {
    arguments: Vec<String>,
    description: [u8; 32],
    staging: PathBuf,
    modules: Vec<(CheckedDeclarationArchive, Option<NativeLoafReceipt>)>,
    spool: Option<CheckedUnitSpool>,
    authored_products: AuthoredProductInputs,
    namespaces: Option<NamespaceLeases>,
    publication: Option<NativePublicationReceipt>,
    tests: Vec<crate::test_unit::CollectedTest>,
    capabilities: Vec<incan_semantics_core::authority::CapabilityGrantDeclaration>,
    sources: Vec<NativeSourceReceipt>,
    files: Vec<String>,
    captured_source_paths: BTreeSet<String>,
    native_documentation: crate::spans::NativeDocumentation,
    entry: usize,
    own: usize,
    dependency_modules: usize,
    body_evaluations: usize,
    authored_callable_start: Option<usize>,
    cacheable_bodies: Vec<(CompilerNodeId, String)>,
    member_owners: BTreeMap<CanonicalSymbolId, String>,
    dependencies: SelectedDependencyReceipt,
    reached_loaves: BTreeMap<String, Vec<Vec<CanonicalSymbolId>>>,
}

/// The already selected package declarations and their checked source positions, without dependency executables.
#[derive(Serialize, Deserialize)]
struct SelectedDependencyReceipt {
    requested: BTreeSet<CanonicalSymbolId>,
    origins: BTreeMap<CanonicalSymbolId, RootOrigin>,
    checked_local: BTreeSet<CanonicalSymbolId>,
    package_versions: BTreeMap<String, String>,
    sources: BTreeMap<CanonicalSymbolId, PublishedSource>,
    uncovered: BTreeMap<CanonicalSymbolId, CoverageReason>,
}

impl SelectedDependencyReceipt {
    /// Move the selected dependency facts after the checker has finished extending the declaration context.
    fn take(context: &mut RuntimeDependencyContext) -> Result<Self, String> {
        if !context.layout_modules.is_empty() {
            return Err("checked native handoff still requires the pending runtime layout receipt".into());
        }
        let diagnostics = Arc::try_unwrap(std::mem::take(&mut context.diagnostics))
            .map_err(|_| "checked dependency diagnostics still have another reader")?;
        Ok(Self {
            requested: std::mem::take(&mut context.requested),
            origins: std::mem::take(&mut context.origins),
            checked_local: std::mem::take(&mut context.checked_local),
            package_versions: std::mem::take(&mut context.package_versions),
            sources: diagnostics.sources,
            uncovered: diagnostics.uncovered,
        })
    }

    /// Restore the exact reached roots against the same compiled dependency catalog in the native process.
    fn reopen(self, loaves: Arc<incan_frontend::loaf_index::LoafIndex>, package: &str) -> RuntimeDependencyContext {
        RuntimeDependencyContext {
            loaves,
            requested: self.requested,
            origins: self.origins,
            checked_local: self.checked_local,
            package_versions: self.package_versions,
            diagnostics: Arc::new(ExecutableDiagnosticFacts {
                sources: self.sources,
                uncovered: self.uncovered,
            }),
            layout_admissions: Default::default(),
            checked_callables: Default::default(),
            package: package.to_owned(),
            layout_modules: Vec::new(),
        }
    }
}

impl CheckedUnit<'_> {
    /// Stage the program's already checked declarations and executable archive before the worker retires.
    pub(super) fn hand_off_native_trial(
        mut self,
        arguments: &[String],
        description: &[u8],
    ) -> Result<UnitCompiled, Box<dyn std::error::Error>> {
        let program = &mut self.program;
        let (mut recorded, namespaces) =
            match (&self.dependencies.namespace_pages, &self.dependencies.graph_body_output) {
                (Some(pages), Some(output)) => {
                    let (recorded, leases) = pages.prepare_leased_layouts(program, &self.project_root, output)?;
                    (recorded, Some(leases))
                }
                _ if !program.deferred_namespaces.is_empty() => {
                    return Err("checked native handoff has no selected namespace companion".into());
                }
                _ => (Arc::default(), None),
            };
        let file = program
            .files
            .get(program.entry)
            .ok_or("selected Body IR entry source is missing")?
            .clone();
        let layouts = incan_lowering::layout_runtime_requirements(&program.modules, file);
        prepare_runtime_layouts(program, layouts)?;
        let parent = self
            .output
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        if let Some(documentation) = program.signature_documentation.take() {
            crate::frontend::signature_documentation::write(parent, Some(&documentation))?;
        }
        let staging = tempfile::Builder::new().prefix("checked-unit-").tempdir_in(parent)?;
        let fragments = prepare_native_executable_surface(program)?;
        let products = CheckedSpoolProducts::selected(
            &program.cacheable_bodies,
            self.native_products.as_deref(),
            self.dependencies.plan_record_report.is_some(),
        );
        let spool = CheckedUnitSpool::issue_selected(
            staging.path(),
            Arc::make_mut(&mut recorded),
            program.modules[program.own..]
                .iter_mut()
                .zip(&program.sources[program.own..])
                .map(|(module, source)| AuthoredSpoolInput {
                    module,
                    source,
                    keep_resident: false,
                }),
            products,
        )?;
        let authored_products = Arc::make_mut(&mut recorded).take_authored_products()?;
        let publication = fragments
            .map(|fragments| stage_publication(program, &self.project_root, staging.path(), fragments, spool.as_ref()))
            .transpose()?;
        let modules = std::mem::take(&mut program.modules)
            .into_iter()
            .zip(&program.files)
            .enumerate()
            .map(|(position, (mut module, source))| {
                let (encoded, dependency) = if position < program.own && module.executable_roles().next().is_some() {
                    let nominals = incan_lowering::namespace_nominal_frames(&module);
                    let dependency = NativeLoafReceipt::take(&mut module, &mut program.dependencies.checked_callables)?;
                    (encode_nominal_frames(&nominals)?, dependency)
                } else {
                    let facts = recorded.authored_nominals(module.module_id.path()).unwrap_or_default();
                    (encode_nominal_frames(facts)?, None)
                };
                let receipt = CheckedDeclarationArchive::stage(staging.path(), source, module, &encoded)?;
                Ok::<_, String>((receipt, dependency))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let sources = NativeSourceReceipt::stage(
            staging.path(),
            &program.files,
            std::mem::take(&mut program.sources),
            &program.captured_source_paths,
            self.captured_sources.is_some() && self.kind != UnitKind::Test,
        )?;
        std::fs::write(staging.path().join("checked-description"), description)?;
        let receipt = NativeTrialReceipt {
            arguments: arguments.to_vec(),
            description: Sha256::digest(description).into(),
            staging: staging.path().to_owned(),
            modules,
            spool,
            authored_products,
            namespaces,
            publication,
            tests: std::mem::take(&mut program.tests),
            capabilities: std::mem::take(&mut program.capabilities),
            sources,
            files: std::mem::take(&mut program.files),
            captured_source_paths: std::mem::take(&mut program.captured_source_paths),
            native_documentation: std::mem::take(&mut program.native_documentation),
            entry: program.entry,
            own: program.own,
            dependency_modules: program.dependency_modules,
            body_evaluations: program.body_evaluations,
            authored_callable_start: program.authored_callable_start,
            cacheable_bodies: std::mem::take(&mut program.cacheable_bodies),
            member_owners: std::mem::take(&mut program.member_owners),
            dependencies: SelectedDependencyReceipt::take(&mut program.dependencies)?,
            reached_loaves: std::mem::take(&mut program.reached_loaves),
        };
        let path = self.output.with_extension("rustc-handoff");
        receipt.write(&path)?;
        staging.keep();
        Ok(UnitCompiled::HandedOff(path))
    }
}

/// Attach checked Loaf implementations already resident in the process that owns rustc.
pub(super) fn install_resident_loaf_receipts(
    program: &mut CheckedProgram,
    recorded: &mut RecordedLayouts,
) -> Result<BTreeMap<String, Arc<NativeLoafReceipt>>, String> {
    let published = &mut program.dependencies.checked_callables;
    let mut receipts = BTreeMap::new();
    for module in &mut program.modules[..program.own] {
        if let Some(selected) = NativeLoafReceipt::install_resident(module, published, recorded)? {
            receipts.insert(module.module_id.path().to_owned(), selected);
        }
    }
    Ok(receipts)
}

impl NativeTrialReceipt {
    /// Issue the native-ready handles with a distinct version and flush before the worker sends the path.
    fn write(&self, path: &Path) -> Result<(), Box<dyn std::error::Error>> {
        let output = OpenOptions::new().write(true).create_new(true).open(path)?;
        let mut writer = BufWriter::new(output);
        writer.write_all(MAGIC)?;
        let mut writer = postcard::to_io(self, writer)?;
        writer.flush()?;
        Ok(())
    }

    /// Resume the actual checked unit with its existing declaration and body authority, without source checking.
    fn compile(
        mut self,
        worker: Option<CheckedWorker<'_>>,
        owner: Option<CheckedHandoffOwner<'_>>,
    ) -> Result<UnitCompiled, Box<dyn std::error::Error>> {
        let arguments = std::mem::take(&mut self.arguments);
        let [descriptor, _crate_name, output, sysroot, options @ ..] = arguments.as_slice() else {
            return Err("checked native handoff omitted its unit arguments".into());
        };
        let mut unit = self.open_unit(Path::new(descriptor), worker.is_some())?;
        let identity = crate::identity::verify(Path::new(sysroot))?;
        let (_, options) = crate::certified_options(options);
        let (captured_sources, options) = incan_driver::sources::captured_source_options(options)?;
        let mut dependencies = parse_dependencies(&unit, options, false, true)?;
        let TrialPlacement {
            output,
            capture,
            admitted_objects,
            admitted_carriers,
        } = place_trial(
            &identity,
            worker.as_ref(),
            PathBuf::from(output),
            captured_sources,
            &mut dependencies,
        )?;
        let selection = dependencies
            .plan_record_products
            .as_ref()
            .map(crate::rustc_process::PlanRecordProducts::read_selection)
            .transpose()?
            .flatten();
        if dependencies.library {
            unit.kind = UnitKind::Library;
        }
        let session = CompilationSession::for_native_program(&unit)
            .and_then(|session| session.with_rust_facts(&dependencies.rust_facts()))
            .map_err(|why| why.message)?;
        let mut recorded = RecordedLayouts::default();
        recorded.install_authored_products(std::mem::take(&mut self.authored_products));
        let modules = self.read_modules(session.loaves(), &mut recorded)?;
        if let Some(namespaces) = self.namespaces.take() {
            namespaces.install(&modules, &mut recorded, None)?;
        }
        let spool = self
            .spool
            .take()
            .map(|lease| lease.install(&self.staging, &mut recorded))
            .transpose()?;
        let native_products = dependencies
            .plan_products()
            .map(|path| path.to_string_lossy().into_owned())
            .or_else(|| callable_products::native_directory(&unit));
        let publication = self
            .publication
            .take()
            .map(|value| value.open(&self.staging))
            .transpose()?;
        let sources = self.open_sources(&unit, &modules, capture.as_deref(), publication.is_some())?;
        let mut program = self.program(modules, sources, Arc::clone(session.loaves()), &unit.package);
        let surface = publication.map(
            |NativePublication {
                 manifest,
                 surface,
                 graph,
             }| {
                program.manifest = Some(manifest);
                program.graph = graph;
                NativeSurface::Staged(surface)
            },
        );
        let checked = CheckedUnit {
            identity,
            output: &output,
            source_path: unit.source.clone(),
            dependencies,
            selection,
            kind: unit.kind,
            project_root: unit.project_root,
            overflow_checks: unit.profile != "release",
            published_search: unit.own_search,
            loaf_links: unit.loaves.iter().map(|loaf| native_crate_name(&loaf.name)).collect(),
            loaves: unit.loaves,
            access: unit.toolchain_access,
            cloves: unit.cloves,
            native_products,
            captured_sources: capture,
            receipt: super::RefusalReceipt(None),
            timing: crate::native_timing::Timing::requested(),
            mixed_name: None,
            program,
        };
        let placement = match worker {
            Some(_) => crate::adapter::NativePlacement::Governed {
                carriers: admitted_carriers,
                objects: admitted_objects.as_deref(),
                issued_output: None,
            },
            None => crate::adapter::NativePlacement::Local,
        };
        checked.compile_leased_native_trial(
            &arguments,
            Arc::new(recorded),
            spool.as_deref(),
            surface,
            placement,
            owner,
        )
    }

    /// Admit the same unit descriptor that the checking process bound to this receipt.
    fn open_unit(&self, origin: &Path, governed: bool) -> Result<UnitDescription, Box<dyn std::error::Error>> {
        let bytes = if governed {
            std::fs::read(self.staging.join("checked-description"))?
        } else {
            std::fs::read(origin)?
        };
        let observed: [u8; 32] = Sha256::digest(&bytes).into();
        if observed != self.description {
            return Err("checked native handoff changed its selected unit description".into());
        }
        Ok(UnitDescription::parse(&bytes, origin).map_err(|why| why.message)?)
    }

    /// Reopen checked storage with its exact module order before attaching any executable lease.
    fn read_modules(
        &mut self,
        loaves: &Arc<LoafIndex>,
        recorded: &mut RecordedLayouts,
    ) -> Result<Vec<incan_semantics_core::body_ir::BodyIrModule>, String> {
        let count = self.modules.len();
        if self.sources.len() != count
            || self.files.len() != count
            || self.dependency_modules > self.own
            || self.own > self.entry
            || self.entry >= count
        {
            return Err("checked native handoff has an invalid module roster".into());
        }
        let files = Arc::new(Mutex::new(PublishedCallableFiles::default()));
        std::mem::take(&mut self.modules)
            .into_iter()
            .enumerate()
            .map(|(position, (receipt, dependency))| {
                let (module, facts) = receipt.open(&self.staging)?;
                if let Some(dependency) = dependency {
                    if position >= self.own {
                        return Err("authored module selected a published dependency implementation".into());
                    }
                    dependency.install_fresh(&module, facts, loaves, &files, recorded)?;
                } else if position >= self.own
                    && self
                        .namespaces
                        .as_ref()
                        .is_none_or(|namespaces| !namespaces.contains(&module.module_id))
                {
                    recorded.install_authored_nominals(module.module_id.path(), facts)?;
                }
                Ok(module)
            })
            .collect()
    }

    /// Reopen checked texts and bind their verified digests to Oven's authored Loaf inputs in the same pass.
    fn open_sources(
        &mut self,
        unit: &UnitDescription,
        modules: &[BodyIrModule],
        capture: Option<&Path>,
        publish: bool,
    ) -> Result<(Vec<String>, AuthoredDeclarationSources), String> {
        let authored_inputs = unit
            .authored_source_inputs
            .as_deref()
            .filter(|_| publish)
            .map(|inputs| (inputs, format!("pub::{}::", unit.package)));
        let mut authored = AuthoredDeclarationSources::new();
        let texts = std::mem::take(&mut self.sources)
            .into_iter()
            .zip(self.files.iter().zip(modules))
            .enumerate()
            .map(|(slot, (source, (file, module)))| {
                let (text, digest) = source.open(&self.staging, capture, slot, file)?;
                if let Some((inputs, prefix)) = authored_inputs.as_ref().filter(|_| slot >= self.own) {
                    let path = Path::new(file)
                        .strip_prefix(&unit.project_root)
                        .ok()
                        .and_then(Path::to_str)
                        .ok_or_else(|| format!("checked source is outside the declaring Loaf: {file}"))?;
                    let expected = inputs
                        .get(path)
                        .ok_or_else(|| format!("checked source has no authored input receipt: {path}"))?;
                    if digest.unwrap_or_else(|| Sha256::digest([]).into()) != *expected {
                        return Err(format!(
                            "checked source differs from the selected authored input: {path}"
                        ));
                    }
                    let owner = module
                        .module_id
                        .path()
                        .strip_prefix(prefix.as_str())
                        .ok_or_else(|| format!("checked source module is outside the declaring Loaf: {file}"))?;
                    let segments = if owner == "<module>" {
                        Vec::new()
                    } else {
                        owner.split("::").map(str::to_owned).collect()
                    };
                    let owner =
                        canonicalize_library_declaration_module_path(&canonicalize_source_module_segments(&segments));
                    if authored
                        .insert(
                            owner,
                            AuthoredSource {
                                path: path.to_owned(),
                                digest: *expected,
                            },
                        )
                        .is_some()
                    {
                        return Err(format!("checked authored module is supplied more than once: {path}"));
                    }
                }
                Ok(text)
            })
            .collect::<Result<Vec<_>, String>>()?;
        Ok((texts, authored))
    }

    /// Move the invocation's checked values into the same owned program used by in-process native compilation.
    fn program(
        self,
        modules: Vec<incan_semantics_core::body_ir::BodyIrModule>,
        (sources, authored_declaration_sources): (Vec<String>, AuthoredDeclarationSources),
        loaves: Arc<incan_frontend::loaf_index::LoafIndex>,
        package: &str,
    ) -> CheckedProgram {
        CheckedProgram {
            body_evaluations: self.body_evaluations,
            cacheable_bodies: self.cacheable_bodies,
            member_owners: self.member_owners,
            retained_namespaces: Vec::new(),
            namespace_planning: BTreeMap::new(),
            rebound_calls: Default::default(),
            deferred_namespaces: BTreeMap::new(),
            authored_callable_start: self.authored_callable_start,
            dependencies: self.dependencies.reopen(loaves, package),
            modules,
            sources,
            files: self.files,
            captured_source_paths: self.captured_source_paths,
            native_documentation: self.native_documentation,
            authored_declaration_sources,
            signature_documentation: None,
            entry: self.entry,
            own: self.own,
            dependency_modules: self.dependency_modules,
            reached_loaves: self.reached_loaves,
            manifest: None,
            graph: None,
            tests: self.tests,
            capabilities: self.capabilities,
        }
    }
}

/// Request paths after remapping the checked receipt to the worker's exchange.
struct TrialPlacement {
    output: PathBuf,
    capture: Option<PathBuf>,
    admitted_carriers: Option<Vec<(String, PathBuf)>>,
    admitted_objects: Option<PathBuf>,
}

/// Admit the worker's exact link inputs while leaving the detached invocation's paths as issued.
fn place_trial(
    identity: &crate::identity::DriverIdentity,
    worker: Option<&CheckedWorker<'_>>,
    mut output: PathBuf,
    captured_sources: Option<&Path>,
    dependencies: &mut crate::frontend::Dependencies,
) -> Result<TrialPlacement, Box<dyn std::error::Error>> {
    let mut capture = captured_sources.map(Path::to_path_buf);
    let mut admitted_objects = None;
    let mut admitted_carriers = None;
    if let Some(worker) = worker {
        if identity.sysroot != worker.identity.sysroot {
            return Err("checked native handoff names a different sysroot from its worker".into());
        }
        let input = worker.exchange.join("in");
        let products = worker.exchange.join("out/products");
        output = products.join(output.file_name().ok_or("checked native output has no file name")?);
        if capture.is_some() {
            capture = Some(input.join("sources"));
        }
        if let Some(records) = &mut dependencies.plan_record_products {
            records.root = input.join("records");
        }
        if let Some(report) = &mut dependencies.plan_record_report {
            *report = worker.exchange.join("out/report");
        }
        admitted_carriers = crate::rustc_process::place_governed_link(
            &input,
            &worker.exchange.join("out"),
            &mut dependencies.shared_native,
            &mut dependencies.installed_native,
            &mut dependencies.rustc_args,
        )?;
        if admitted_carriers.is_some() {
            admitted_objects = Some(input.join("objects"));
        }
        crate::rustc_process::apply_worker_link_options(&mut dependencies.rustc_args, worker.link_options);
    }
    Ok(TrialPlacement {
        output,
        capture,
        admitted_carriers,
        admitted_objects,
    })
}

/// Issue the library's checked publication while the source diagnostics and exact archive extents remain available.
fn stage_publication(
    program: &mut CheckedProgram,
    project_root: &Path,
    staging: &Path,
    fragments: LoafSurfaceFragments,
    spool: Option<&CheckedUnitSpool>,
) -> Result<NativePublicationReceipt, Box<dyn std::error::Error>> {
    let manifest = program
        .manifest
        .as_ref()
        .ok_or("checked library publication omitted its manifest")?;
    if manifest
        .exports
        .newtypes
        .iter()
        .any(|newtype| !newtype.type_params.is_empty())
    {
        return Err("checked library publication still requires its generic newtype layout roster".into());
    }
    let spool = spool.map(|lease| lease.publication_reader(staging)).transpose()?;
    let authored = program.own..;
    let sources = publication_sources(
        &program.modules[authored.clone()],
        &program.files[authored.clone()],
        &program.sources[authored],
        project_root,
    );
    let mut archive = Vec::new();
    let mut surface = fragments
        .encode(
            manifest,
            true,
            |_| None,
            &sources,
            CompiledSurfaceBodies {
                modules: &program.modules[program.own..],
                archived: &|body| {
                    spool
                        .as_ref()
                        .map_or_else(|| Ok(None), |opened| opened.encoded_callable(body))
                },
            },
            &mut archive,
        )
        .map_err(|why| why.to_string())?;
    surface.checked_bodies = archive;
    report_uncovered_declarations(manifest, &surface, &sources);
    NativePublicationReceipt::stage(staging, manifest, surface, program.graph.take())
}

/// Recognize the checked envelope before deserializing either source format.
pub(crate) fn is_checked_native_handoff(encoded: &[u8]) -> bool {
    encoded.starts_with(MAGIC)
}

/// Admit the checked receipt and retire its request-owned files after the native reader completes.
pub(crate) fn compile_native_handoff(
    path: &Path,
    encoded: &[u8],
    worker: Option<CheckedWorker<'_>>,
) -> Result<(), Box<dyn std::error::Error>> {
    let payload = encoded
        .strip_prefix(MAGIC)
        .ok_or("unsupported checked native handoff format")?;
    let mut receipt: NativeTrialReceipt = postcard::from_bytes(payload)?;
    if let Some(worker) = worker {
        if path != worker.exchange.join("in/request.rustc-handoff") {
            return Err("checked handoff falls outside the worker's request slot".into());
        }
        receipt.staging = worker.exchange.join("in/checked");
        return receipt.compile(Some(worker), None).map(|_| ());
    }
    let output = receipt
        .arguments
        .get(2)
        .map(Path::new)
        .ok_or("checked native handoff has no output")?;
    if path != output.with_extension("rustc-handoff")
        || receipt.staging.parent() != path.parent()
        || !receipt
            .staging
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("checked-unit-"))
    {
        return Err("checked native handoff is outside its issued staging directory".into());
    }
    let staging = receipt.staging.clone();
    let owner = CheckedHandoffOwner {
        packet: path,
        staging: &staging,
        digest: Sha256::digest(encoded).into(),
    };
    let result = receipt.compile(None, Some(owner));
    if matches!(result, Ok(UnitCompiled::HandedOff(_))) {
        return Ok(());
    }
    let retired_packet = std::fs::remove_file(path);
    let retired_staging = std::fs::remove_dir_all(&staging);
    result?;
    retired_packet?;
    retired_staging?;
    Ok(())
}
