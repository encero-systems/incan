//! Native compilation of a checked and lowered unit, in the process that lowered it or in a fresh one.
//!
//! Checking and lowering leave the driver's heap fragmented: the allocator keeps the pages of freed checking and
//! lowering values dirty, the process footprint counts them, and rustc's analysis and LLVM allocate on top of them. A
//! resident worker whose footprint after lowering is above its ceiling therefore does not run rustc: it writes
//! everything native compilation needs into one handoff file beside the unit's output, answers its caller with that
//! file and retires, so the caller runs `--rustc-handoff PATH` in a fresh driver process once the worker's heap is
//! gone. Within the ceiling, and in a short-lived `--unit` process, the same [`RustcHandoff`] compiles in process.
//! Either way native compilation, the test report and Loaf publication happen in one place. Source checking and
//! lowering certify their own reproducible refusals before this native boundary; failures here remain retryable.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use incan_driver::loaf_publication::StagedLoafPublication;
use incan_driver::unit::{ToolchainAccess, UnitKind};
use incan_lowering::PlanModuleSelection;
use incan_mir_plan_native::{CompactAdmissionPin, FunctionSlot};
use serde::ser::{Error as _, SerializeSeq};
use serde::{Deserialize, Serialize, Serializer};
use sha2::{Digest, Sha256};

use crate::identity::DriverIdentity;
use crate::library_exports::LibraryFacade;
use crate::native_macro_reach::NativeMacroReach;
use crate::native_plan_report::PlanDigest;
use crate::native_timing::Timing;
use crate::plan::Plan;

/// The selected products' independent authority, retained across an optional native handoff.
#[derive(Serialize, Deserialize)]
pub(crate) struct PlanRecordProducts {
    pub(crate) root: PathBuf,
    pub(crate) selection: Option<[u8; 32]>,
    /// The settled note count and digest, including zero, when this compilation accepted a selection.
    pub(crate) compact_notes: Option<CompactAdmissionPin>,
}

impl PlanRecordProducts {
    /// Open the staged selection under the digest the caller passed independently from those files.
    pub(crate) fn read_selection(&self) -> Result<Option<PlanModuleSelection>, String> {
        self.selection
            .map(|digest| PlanModuleSelection::read(&self.root, digest))
            .transpose()
            .map_err(String::from)
    }
}

/// Keep the carrier request and linked archives selected while the executable frames are still available.
struct MacroCompilerSelection {
    carrier_request: serde_json::Value,
    archives: Vec<PathBuf>,
}

/// Everything native compilation reads and what it publishes after succeeding, owned so a fresh driver process can
/// decode it. The driver identity is not carried: a fresh process verifies it again from the sysroot.
#[derive(Serialize, Deserialize)]
pub(crate) struct RustcHandoff<NativePlan = Plan> {
    pub(crate) plan: NativePlan,
    pub(crate) crate_name: String,
    pub(crate) output: PathBuf,
    /// The consuming Loaf owns external policy and any extra declared inputs.
    pub(crate) project_root: PathBuf,
    /// The authored files whose spans the native compiler reads when the current request has no captured copy.
    pub(crate) source_paths: Vec<String>,
    pub(crate) sysroot: PathBuf,
    pub(crate) externs: Vec<(String, PathBuf)>,
    pub(crate) dependency_search_paths: Vec<PathBuf>,
    pub(crate) rustc_args: Vec<String>,
    pub(crate) access: ToolchainAccess,
    pub(crate) shared_store: Option<PathBuf>,
    pub(crate) installed: crate::native_shared::InstalledNative,
    pub(crate) kind: UnitKind,
    pub(crate) overflow_checks: bool,
    #[serde(with = "shared_value")]
    pub(crate) library_facades: Arc<Vec<LibraryFacade>>,
    pub(crate) plan_record_report: Option<PathBuf>,
    pub(crate) plan_record_products: Option<PlanRecordProducts>,
    /// A test unit's collected tests, written beside the executable once it links.
    pub(crate) tests: Option<Vec<u8>>,
    /// Capability catalog written into the executable's authenticated output set after linking succeeds.
    pub(crate) capability_catalog: Option<Vec<u8>>,
    /// A library unit's Loaf and the directory it is published in once the rlib exists (DD-0007).
    pub(crate) publication: Option<StagedLoafPublication>,
    /// The test files checked with generated case entries, each with the text it was checked as: the plan's spans
    /// resolve against these texts, and the checking process's record of them ends with that process. Filled when
    /// the handoff is written; a compile in the checking process reads its own record.
    pub(crate) checked_sources: Vec<(PathBuf, String)>,
    /// The request's captured authored bytes stay live until this native handoff completes.
    pub(crate) captured_sources: Option<PathBuf>,
    /// Checked capture texts moved into an in-process native session. A fresh process uses the leased directory.
    #[serde(skip)]
    pub(crate) captured_texts: BTreeMap<String, String>,
    /// Ordered documentation spans checked by the frontend and projected in either native worker.
    #[serde(with = "shared_value")]
    pub(crate) native_documentation: Arc<crate::spans::NativeDocumentation>,
    /// Fingerprints already settled by lowering. A fresh process authenticates the staged notes instead.
    #[serde(skip)]
    pub(crate) compact_definitions: Option<Vec<incan_mir_plan_native::AdmittedDefinition>>,
    /// The pre-expansion compiler's native reach. Only the selected process may handle this packet.
    #[serde(skip)]
    pub(crate) macro_reach: Option<NativeMacroReach>,
    /// Exact immutable carriers named in the worker's read grant.
    #[serde(skip)]
    pub(crate) admitted_carriers: Option<Vec<(String, PathBuf)>>,
}

/// Share the facade table during local compilation and write its ordinary value when handing it off.
mod shared_value {
    use super::{Arc, Deserialize, Serialize};

    /// Encode the shared value directly without cloning its contents.
    pub(super) fn serialize<T: Serialize, S: serde::Serializer>(
        value: &Arc<T>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        value.as_ref().serialize(serializer)
    }

    /// Restore one owned value for the native invocation.
    pub(super) fn deserialize<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Arc<T>, D::Error> {
        T::deserialize(deserializer).map(Arc::new)
    }
}

/// The handoff file is the last frontend reader of each executable frame. Serialize the same ordered
/// sequence while giving each encoded frame back before advancing to the next one.
struct WrittenFrames(RefCell<Option<std::vec::IntoIter<FunctionSlot>>>);

impl WrittenFrames {
    /// Own the lowered frames for one attempt at writing the original handoff stream.
    fn new(frames: Vec<FunctionSlot>) -> Self {
        Self(RefCell::new(Some(frames.into_iter())))
    }
}

impl Serialize for WrittenFrames {
    /// Encode each frame once into the existing sequence and release its executable allocation.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let frames = self
            .0
            .borrow_mut()
            .take()
            .ok_or_else(|| S::Error::custom("handoff frames already encoded"))?;
        let mut sequence = serializer.serialize_seq(Some(frames.len()))?;
        for frame in frames {
            sequence.serialize_element(&frame)?;
        }
        sequence.end()
    }
}

impl RustcHandoff {
    /// Run rustc, then write the test report and publish the Loaf; native-boundary failures remain retryable.
    pub(crate) fn compile(
        mut self,
        identity: &DriverIdentity,
        contained: bool,
    ) -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let native = tracing::trace_span!(target: "incan::invocation", "incan_rustc_driver::native_compile", input = %self.output.display(), functions = self.plan.functions.len()).entered();
        let compact = {
            let _admission =
                tracing::trace_span!(target: "incan::invocation", "incan_rustc_driver::native_compile_plan_admission")
                    .entered();
            let reopened = self.read_compact_definitions()?;
            self.compact_definitions.take().unwrap_or(reopened)
        };
        let previous_link = self
            .plan_record_products
            .as_ref()
            .map(|products| products.root.join(crate::adapter::PREDECESSOR_LOCATOR));
        let admitted_objects = self.admitted_carriers.as_ref().and_then(|_| {
            previous_link
                .as_ref()
                .and_then(|locator| locator.parent()?.parent())
                .map(|inputs| inputs.join("objects"))
        });
        let mut plan = None;
        let mut handoff = self.map_plan(|value| plan = Some(value));
        let defer = crate::adapter::compile(
            plan.ok_or("native handoff has no plan")?,
            &handoff.crate_name,
            &handoff.output,
            identity,
            &handoff.externs,
            &handoff.dependency_search_paths,
            &handoff.rustc_args,
            &handoff.access,
            handoff.shared_store.as_deref(),
            &handoff.installed,
            handoff.kind,
            handoff.overflow_checks,
            Arc::clone(&handoff.library_facades),
            handoff.plan_record_report.as_deref(),
            compact,
            previous_link.as_deref(),
            crate::spans::CapturedSourceInput {
                directory: handoff.captured_sources.clone(),
                texts: std::mem::take(&mut handoff.captured_texts),
                documentation: Arc::clone(&handoff.native_documentation),
            },
            contained,
            handoff.admitted_carriers.take(),
            admitted_objects.as_deref(),
        )
        .map_err(|error| error.to_string())?;
        drop(native);
        if let Some((reach, plan)) = defer {
            handoff.macro_reach = Some(reach);
            return Ok(Some(handoff.map_plan(|()| plan)));
        }
        if let Some(tests) = handoff.tests {
            std::fs::write(handoff.output.with_extension("tests.json"), tests)?;
        }
        if let Some(catalog) = handoff.capability_catalog {
            let mut catalog_path = handoff.output.as_os_str().to_os_string();
            catalog_path.push(incan_semantics_core::authority::AUTHORITY_CATALOG_SUFFIX);
            std::fs::write(PathBuf::from(catalog_path), catalog)?;
        }
        if let Some(publication) = handoff.publication {
            let directory = handoff.output.parent().ok_or("library output has no directory")?;
            publication.publish(directory).map_err(|error| error.to_string())?;
        }
        Ok(None)
    }

    /// Own the transferred publication in this placement's output directory before native compilation begins.
    fn adopt_publication(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        if let Some(publication) = &mut self.publication {
            let directory = self.output.parent().ok_or("library output has no directory")?;
            publication.adopt(directory)?;
        }
        Ok(())
    }

    /// Admit the same selection before either native placement reads its records.
    fn read_plan_module_selection(&self) -> Result<Option<PlanModuleSelection>, String> {
        let Some(products) = &self.plan_record_products else {
            return Ok(None);
        };
        if products.selection.is_some() && self.plan_record_report.is_none() {
            return Err("plan module selection has no native report directory".into());
        }
        products.read_selection()
    }

    /// Verify the exact published note set. A detached process also resolves its native members from the backing.
    fn read_compact_definitions(&self) -> Result<Vec<incan_mir_plan_native::AdmittedDefinition>, String> {
        let Some(products) = &self.plan_record_products else {
            return Ok(Vec::new());
        };
        let selection = self.read_plan_module_selection()?;
        let expected = match (selection.as_ref(), products.compact_notes) {
            (Some(_), None) => {
                return Err("native plan module selection has no settled compact admission outcome".into());
            }
            (None, Some(_)) => {
                return Err("settled compact admission outcome has no plan module selection".into());
            }
            (_, expected) => expected,
        };
        // An empty settled result still has a report directory when the optional native interface is absent.
        if expected.is_some_and(|pin| pin.count == 0) && !self.plan_record_report.as_deref().is_some_and(Path::is_dir) {
            return Err("plan module selection has no native report directory".into());
        }
        let whole = if self.compact_definitions.is_some() {
            incan_lowering::read_plan_module_admission_notes(&products.root, selection.as_ref())?
        } else {
            incan_lowering::read_plan_module_admissions(&products.root, selection.as_ref())?
        };
        if let Some(expected) = expected {
            let observed = incan_mir_plan_native::compact_admission_pin(
                whole
                    .iter()
                    .map(|admission| (admission.note.module.as_str(), admission.note_sha256)),
            )?;
            if expected != observed {
                return Err(format!(
                    "native compact admission set differs from the settled publication (expected {} notes, observed {})",
                    expected.count, observed.count
                ));
            }
        }
        if let Some(definitions) = &self.compact_definitions
            && i64::try_from(definitions.len()).ok() != Some(whole.iter().map(|module| module.note.count).sum())
        {
            return Err("published definition count differs from the authenticated note set".into());
        }
        Ok(whole.into_iter().flat_map(|admission| admission.definitions).collect())
    }

    /// Write the handoff beside its output, encoded straight into the file without a whole-plan buffer, and return
    /// its path for the caller that runs it.
    pub(crate) fn hand_off(
        mut self,
        identity: &DriverIdentity,
        timing: &mut Timing,
    ) -> Result<PathBuf, Box<dyn std::error::Error>> {
        let _span = tracing::trace_span!(
            target: "incan::invocation", "incan_rustc_driver::write_rustc_handoff",
        )
        .entered();
        self.captured_texts.clear();
        self.checked_sources = crate::spans::checked_texts()?;
        let path = self.output.with_extension("rustc-handoff");
        let selection = self.macro_compiler_selection(identity)?;
        let mut handoff = self.into_writer();
        let written = if timing.observes_handoff() || handoff.macro_reach.is_some() {
            write_with_proof(&handoff, &path).and_then(|proof| {
                if timing.observes_handoff() {
                    handoff.record_packet("writer", &path, proof);
                }
                handoff.write_macro_selection(&path, proof.1, selection)
            })
        } else {
            write(&handoff, &path)
        };
        if written.is_ok()
            && let Some(publication) = handoff.publication.take()
        {
            publication.transfer();
        }
        drop(handoff);
        if let Err(error) = written {
            let _ = std::fs::remove_file(&path);
            return Err(error);
        }
        timing.mark("rustc_handoff_written");
        Ok(path)
    }

    /// Select the governed link inputs before the native handoff writer consumes the executable frames.
    fn macro_compiler_selection(
        &self,
        identity: &DriverIdentity,
    ) -> Result<Option<MacroCompilerSelection>, Box<dyn std::error::Error>> {
        if self.macro_reach.is_none() {
            return Ok(None);
        }
        let carrier_request = self.shared_store.as_deref().map(|store| {
            crate::native_shared::governed::for_program(
                crate::native_crates::native_roots(&self.plan),
                self.kind == UnitKind::Test,
                &self.externs,
                &self.dependency_search_paths,
                &self.installed,
                store,
                &self.sysroot,
            )
        });
        let carrier_selection = carrier_request
            .as_ref()
            .map(|request| request.select(identity))
            .transpose()?;
        let carrier_request = carrier_request.filter(|_| {
            carrier_selection
                .as_ref()
                .is_some_and(crate::native_shared::governed::Selection::needs_producer)
        });
        Ok(Some(MacroCompilerSelection {
            carrier_request: serde_json::json!([carrier_request, carrier_selection]),
            archives: crate::foreign::linked_archives(&self.plan, &self.rustc_args),
        }))
    }

    /// Transfer the Plan's executable readers to a consuming writer with the same wire order.
    fn into_writer(self) -> RustcHandoff<Plan<WrittenFrames>> {
        self.map_plan(|plan| plan.map_functions(WrittenFrames::new))
    }
}

impl<NativePlan> RustcHandoff<NativePlan> {
    /// Transfer the Plan without changing the enclosing packet's metadata or publication lease.
    fn map_plan<Output>(self, map: impl FnOnce(NativePlan) -> Output) -> RustcHandoff<Output> {
        RustcHandoff {
            plan: map(self.plan),
            crate_name: self.crate_name,
            output: self.output,
            project_root: self.project_root,
            source_paths: self.source_paths,
            sysroot: self.sysroot,
            externs: self.externs,
            dependency_search_paths: self.dependency_search_paths,
            rustc_args: self.rustc_args,
            access: self.access,
            shared_store: self.shared_store,
            installed: self.installed,
            kind: self.kind,
            overflow_checks: self.overflow_checks,
            library_facades: self.library_facades,
            plan_record_report: self.plan_record_report,
            plan_record_products: self.plan_record_products,
            tests: self.tests,
            capability_catalog: self.capability_catalog,
            publication: self.publication,
            checked_sources: self.checked_sources,
            captured_sources: self.captured_sources,
            captured_texts: self.captured_texts,
            native_documentation: self.native_documentation,
            compact_definitions: self.compact_definitions,
            macro_reach: self.macro_reach,
            admitted_carriers: self.admitted_carriers,
        }
    }

    /// Bind the native reach to the original packet bytes.
    fn write_macro_selection(
        &self,
        packet: &Path,
        digest: [u8; 32],
        selection: Option<MacroCompilerSelection>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some(reach) = &self.macro_reach else {
            return Ok(());
        };
        let selection = selection.ok_or("native handoff has no governed link selection")?;
        let carriers = &selection.carrier_request;
        let carrier_request = &carriers[0];
        let carrier_selection = &carriers[1];
        let records = self.plan_record_products.as_ref().map(|product| &product.root);
        let receipt = serde_json::json!({
            "schema": "incan.oven.native-macro-reach/1",
            "carrier_request": carrier_request,
            "carrier_selection": carrier_selection,
            "packet_digest": hex::encode(digest),
            "artifacts": reach.artifacts,
            "macros": reach.macros,
            "output": self.output,
            "unit": self.crate_name,
            "project_root": self.project_root,
            "source_paths": self.source_paths,
            "captured_sources": self.captured_sources,
            "plan_record_report": self.plan_record_report,
            "plan_record_products": records,
            "shared_store": self.shared_store,
            "carrier_store": self.installed.store,
            "link_tools": self.installed.tools,
            "rustc_args": self.rustc_args,
            "linked_archives": selection.archives,
            "library": self.kind == UnitKind::Library,
            "publication_stage": self.publication.as_ref().map(StagedLoafPublication::directory_name),
        });
        let path = packet.with_extension("rustc-macro-reach");
        let parent = path.parent().ok_or("native handoff receipt has no parent directory")?;
        let mut staged = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer(&mut staged, &receipt)?;
        staged.persist(path)?;
        Ok(())
    }

    /// Record the original packet identity with the expectation and settled outcome carried by its bytes.
    fn record_packet(&self, role: &'static str, path: &Path, (bytes, digest): (usize, [u8; 32])) {
        let products = self.plan_record_products.as_ref();
        let selection = products.and_then(|products| products.selection).map(hex::encode);
        let notes = products.and_then(|products| products.compact_notes);
        let compact_sha = notes.map(|pin| hex::encode(pin.digest));
        tracing::trace!(target: "incan::invocation", role,
            packet = %path.display(), packet_size = bytes, packet_sha256 = %hex::encode(digest),
            selection_sha256 = %selection.as_deref().unwrap_or_default(),
            compact_count = notes.map_or(0, |pin| pin.count), compact_sha256 = %compact_sha.as_deref().unwrap_or_default(),
            "rustc handoff packet");
    }
}

/// Run native compilation from a handoff file (`--rustc-handoff PATH`) in this fresh process, removing the file once
/// it is read. A failure is printed and exits as the unit's short-lived command would.
pub(crate) fn serve(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let [path] = arguments else {
        return Err("usage: incan-rustc-driver --rustc-handoff PATH".into());
    };
    compile_packet(Path::new(path), None)
}

/// Compile through an inherited request stream. One owner holds the exchange directory and supplies exactly one
/// packet per turn. The OS grants this process the same filesystem and execution authority for its whole lifetime.
#[cfg(unix)]
pub(crate) fn serve_worker(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    use std::io::{BufRead, stdin, stdout};

    let [directory, sysroot, options @ ..] = arguments else {
        return Err("usage: incan-rustc-driver --rustc-handoff-worker EXCHANGE SYSROOT [LINK OPTIONS]".into());
    };
    let exchange = std::fs::canonicalize(directory)?;
    let identity = crate::identity::verify(Path::new(sysroot))?;
    let packet = exchange.join("in/request.rustc-handoff");
    let output = exchange.join("out/compiler.stdout");
    let errors = exchange.join("out/compiler.stderr");
    writeln!(stdout(), "incan.rustc-handoff-worker/1")?;
    stdout().flush()?;
    for request in stdin().lock().lines() {
        if request? != "compile" {
            return Err("invalid native compiler worker request".into());
        }
        let console = crate::worker::console::Capture::open_current(&output, &errors)?;
        let result = compile_packet(&packet, Some((&identity, &exchange, options)));
        let status = match result {
            Ok(()) => 0,
            Err(error) => crate::report(error.as_ref()),
        };
        console.restore()?;
        if status != 0 {
            crate::adapter::recover();
        }
        crate::spans::retain_checked_sources(&[])?;
        incan_platform_clock::release_free_heap();
        writeln!(stdout(), "{status}")?;
        stdout().flush()?;
    }
    Ok(())
}

/// Validate the handoff's own sysroot or require it to match the worker's already authenticated identity.
fn compile_packet(
    path: &Path,
    expected: Option<(&DriverIdentity, &Path, &[String])>,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut timing = Timing::requested();
    let reading = tracing::trace_span!(
        target: "incan::invocation", "incan_rustc_driver::read_rustc_handoff",
    )
    .entered();
    if expected.is_none() && path.with_extension("rustc-macro-reach").exists() {
        return Err("this native handoff requires its selected macro compiler process".into());
    }
    let encoded = std::fs::read(path)?;
    let mut handoff: RustcHandoff = postcard::from_bytes(&encoded)?;
    if timing.observes_handoff() {
        handoff.record_packet("reader", path, (encoded.len(), Sha256::digest(&encoded).into()));
    }
    drop(encoded);
    timing.mark("rustc_handoff_read");
    drop(reading);
    match expected {
        Some((identity, exchange, options)) => {
            if handoff.sysroot.canonicalize()? != identity.sysroot {
                return Err("native handoff names a different sysroot from its worker".into());
            }
            handoff.place_under_grant(exchange, options)?;
            handoff.adopt_publication()?;
            crate::spans::retain_checked_sources(&handoff.checked_sources)?;
            handoff.compile(identity, true).map(|_| ())
        }
        None => {
            let compile = || {
                handoff.adopt_publication()?;
                crate::spans::retain_checked_sources(&handoff.checked_sources)?;
                let identity = crate::identity::verify(&handoff.sysroot)?;
                timing.mark("rustc_identity_verified");
                handoff
                    .compile(&identity, false)
                    .map(|deferred| deferred.map(|handoff| (handoff, identity)))
            };
            match compile() {
                Ok(Some((mut deferred, identity))) => {
                    let mut digest = PlanDigest::new(std::io::sink());
                    std::io::copy(&mut File::open(path)?, &mut digest)?;
                    let selection = deferred.macro_compiler_selection(&identity)?;
                    deferred.write_macro_selection(path, digest.finish().1, selection)?;
                    if let Some(publication) = deferred.publication.take() {
                        publication.transfer();
                    }
                    Ok(())
                }
                result => {
                    std::fs::remove_file(path)?;
                    result.map(|_| ())
                }
            }
        }
    }
}

impl RustcHandoff {
    /// Use the owner's exchange paths for per-request files. All native compiler writes stay in its output tree.
    fn place_under_grant(
        &mut self,
        exchange: &Path,
        link_options: &[String],
    ) -> Result<(), Box<dyn std::error::Error>> {
        let inputs = exchange.join("in");
        let outputs = exchange.join("out");
        if let Some(published) = self.shared_store.take() {
            self.admitted_carriers = Some(serde_json::from_reader(File::open(
                inputs.join("native-carriers.json"),
            )?)?);
            self.installed.store = None;
            let prefix = outputs.join("cache/objects");
            let destination = published.strip_prefix("/")?;
            self.shared_store = Some(prefix.join(destination));
            self.rustc_args.push(format!(
                "-Clink-arg={}{}",
                crate::adapter::stable_link::ADMITTED_OBJECTS_ARGUMENT,
                inputs.join("objects").display(),
            ));
            if cfg!(target_os = "macos") {
                self.rustc_args.push(format!(
                    "-Clink-arg={}{}",
                    crate::adapter::stable_link::DEBUG_MAP_PREFIX_ARGUMENT,
                    prefix.display(),
                ));
            } else if cfg!(target_os = "linux") {
                let linker = crate::adapter::development_linker()?;
                let cc = self
                    .installed
                    .tools
                    .first()
                    .ok_or("governed development link has no selected C driver")?;
                self.rustc_args.extend([
                    format!("-Clinker={}", linker.display()),
                    "-Clinker-flavor=gcc".into(),
                    format!(
                        "-Clink-arg={}{}",
                        crate::adapter::stable_link::NATIVE_LINKER_ARGUMENT,
                        cc.display()
                    ),
                    format!(
                        "-Clink-arg={}{}",
                        crate::adapter::stable_link::STORE_ARGUMENT,
                        prefix.join(destination).display(),
                    ),
                ]);
            }
        }
        self.output = outputs
            .join("products")
            .join(self.output.file_name().ok_or("native output has no file name")?);
        if let Some(path) = &mut self.captured_sources {
            *path = inputs.join("sources");
        }
        if let Some(products) = &mut self.plan_record_products {
            products.root = inputs.join("records");
        }
        if let Some(report) = &mut self.plan_record_report {
            *report = outputs.join("report");
        }
        // A foreground request may already have selected a link report. Once the handoff chooses its
        // owned exchange, the linker must write the replacement report there under the worker's grant.
        const DARWIN_LINK_REPORT: &str = "-Clink-arg=-Wl,-dependency_info,";
        if link_options.iter().any(|option| option.starts_with(DARWIN_LINK_REPORT)) {
            self.rustc_args.retain(|option| !option.starts_with(DARWIN_LINK_REPORT));
        }
        self.rustc_args.extend_from_slice(link_options);
        Ok(())
    }
}

/// Encode the handoff into its file.
fn write(handoff: &impl Serialize, path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    encode_handoff(handoff, BufWriter::new(File::create(path)?))?;
    Ok(())
}

/// Observe the exact original stream accepted by the file and release its proof after flushing it.
fn write_with_proof(handoff: &impl Serialize, path: &Path) -> Result<(usize, [u8; 32]), Box<dyn std::error::Error>> {
    let writer = encode_handoff(handoff, BufWriter::new(PlanDigest::new(File::create(path)?)))?;
    Ok(writer.into_inner().map_err(|error| error.into_error())?.finish())
}

/// Both observation modes use the same serialization and require the same successful flush.
fn encode_handoff<W: Write>(handoff: &impl Serialize, writer: W) -> Result<W, Box<dyn std::error::Error>> {
    let mut writer = postcard::to_io(handoff, writer)?;
    writer.flush()?;
    Ok(writer)
}

#[cfg(test)]
mod tests {
    use super::{
        BTreeMap, CompactAdmissionPin, DriverIdentity, Path, PathBuf, Plan, PlanRecordProducts, RustcHandoff,
        StagedLoafPublication, ToolchainAccess, UnitKind, write, write_with_proof,
    };
    use incan_mir_plan_native::{
        ADMITTED_MODULE_NOTE, NativeInterface, PLAN_MODULE_SELECTION_PAGE, POSITIONED_MODULE_PAGE,
        WholeModuleAdmission, compact_admission_pin, decode_lowering_event, decode_plan_function_record,
        decode_plan_module, decode_product, encode_native_interface, encode_record_plan, encode_whole_module_admission,
        native_interface_filename,
    };
    use sha2::{Digest, Sha256};
    use std::fs;

    /// The test and both runtime placements carry the accepted selection independently of the staged files.
    fn handoff(root: &Path, selection: Option<[u8; 32]>) -> RustcHandoff {
        let span = incan_mir_plan_native::source_span("handoff.incn", 1, 1);
        RustcHandoff {
            plan: Plan::new(Vec::new(), Vec::new(), Vec::new(), Vec::new(), span),
            crate_name: "handoff".into(),
            output: root.join("output"),
            project_root: root.to_owned(),
            source_paths: Vec::new(),
            sysroot: root.join("sysroot"),
            externs: Vec::new(),
            dependency_search_paths: Vec::new(),
            rustc_args: Vec::new(),
            access: ToolchainAccess::default(),
            shared_store: None,
            installed: Default::default(),
            kind: UnitKind::Program,
            overflow_checks: true,
            library_facades: std::sync::Arc::new(Vec::new()),
            plan_record_report: Some(root.join("report")),
            plan_record_products: Some(PlanRecordProducts {
                root: root.join("products"),
                selection,
                compact_notes: None,
            }),
            tests: None,
            capability_catalog: None,
            publication: None,
            checked_sources: Vec::new(),
            captured_sources: None,
            captured_texts: BTreeMap::new(),
            native_documentation: std::sync::Arc::default(),
            compact_definitions: None,
            macro_reach: None,
            admitted_carriers: None,
        }
    }

    /// Stage exact producer bytes and their named digest without reading authority back from staging.
    fn stage_named(path: &Path, bytes: &[u8]) -> std::io::Result<[u8; 32]> {
        let digest = Sha256::digest(bytes).into();
        let mut companion = path.as_os_str().to_os_string();
        companion.push(".digest");
        std::fs::write(path, bytes)?;
        std::fs::write(PathBuf::from(companion), hex::encode(digest))?;
        Ok(digest)
    }

    /// Another valid graph selection of the same page refuses in both native placements under the original pin.
    #[test]
    fn native_handoff_refuses_a_replaced_named_plan_selection() -> Result<(), Box<dyn std::error::Error>> {
        // Incan's plan_module_authority authored the two graph generations from the same positioned probe page.
        let selection_a = include_bytes!("fixtures/plan_module_selection/selection-a.crumb");
        let selection_b = include_bytes!("fixtures/plan_module_selection/selection-b.crumb");
        let positioned = include_bytes!("fixtures/plan_module_selection/70726f6265.incnmodule.positioned");
        let root = tempfile::tempdir()?;
        let products = root.path().join("products");
        std::fs::create_dir(&products)?;
        let staged = products.join(PLAN_MODULE_SELECTION_PAGE);
        let packet = root.path().join("request.rustc-handoff");

        let mut scalar = handoff(root.path(), None);
        scalar.native_documentation = std::sync::Arc::new(BTreeMap::from([("handoff.incn".into(), vec![0..14])]));
        write(&scalar, &packet)?;
        let detached: RustcHandoff = postcard::from_bytes(&std::fs::read(&packet)?)?;
        assert!(detached.read_plan_module_selection()?.is_none());
        assert_eq!(detached.native_documentation, scalar.native_documentation);

        let original = stage_named(&staged, selection_a)?;
        let resident = handoff(root.path(), Some(original));
        let accepted = resident
            .read_plan_module_selection()?
            .ok_or("the accepted selection was lost")?;
        assert_eq!(accepted.scope().generation, 1);
        write(&resident, &packet)?;

        let replacement = stage_named(&staged, selection_b)?;
        assert_ne!(replacement, original);
        let foreign = handoff(root.path(), Some(replacement));
        let valid = foreign
            .read_plan_module_selection()?
            .ok_or("the foreign selection was lost")?;
        assert_eq!(valid.scope().generation, 2);
        let accepted_module = accepted
            .module("probe")
            .ok_or("the fixture did not select the probe module")?;
        assert_eq!(accepted_module.digest, hex::encode(Sha256::digest(positioned)));
        assert_eq!(accepted_module.count, 1);
        assert_eq!(Some(accepted_module), valid.module("probe"));

        let detached: RustcHandoff = postcard::from_bytes(&std::fs::read(packet)?)?;
        for request in [&resident, &detached] {
            let authority = request
                .plan_record_products
                .as_ref()
                .ok_or("lost plan record products")?;
            assert_eq!(authority.selection, Some(original));
            assert!(
                matches!(
                    request.read_plan_module_selection(),
                    Err(reason) if reason.contains("does not name the accepted digest")
                ),
                "a staged replacement bypassed the native selection admission"
            );
        }
        Ok(())
    }

    const MODULE: &str = "probe";
    const PAGE: &[u8] = include_bytes!("fixtures/plan_module_selection/70726f6265.incnmodule.positioned");
    const SELECTION_A: &[u8] = include_bytes!("fixtures/plan_module_selection/selection-a.crumb");
    const SELECTION_B: &[u8] = include_bytes!("fixtures/plan_module_selection/selection-b.crumb");
    const PROFILE: &[u8] = b"a86e4d83e0cb13ca8ffccd67993a2ed8ce5a663c53893c0cc802dc181d3e79b6";

    struct Fixture {
        root: tempfile::TempDir,
        note: PathBuf,
        interface: Vec<u8>,
    }

    impl Fixture {
        /// Stage the exact positioned product shared with the Incan selector.
        fn new() -> Result<Self, Box<dyn std::error::Error>> {
            let root = tempfile::tempdir()?;
            let products = root.path().join("products");
            let note = products
                .join("admissions")
                .join(format!("{}{ADMITTED_MODULE_NOTE}", hex::encode(MODULE)));
            fs::create_dir_all(note.parent().ok_or("compact note has no parent")?)?;
            fs::write(products.join("producer-profile"), PROFILE)?;
            let page = products.join(format!("{}{POSITIONED_MODULE_PAGE}", hex::encode(MODULE)));
            let _ = stage_named(&page, PAGE)?;
            let positioned = decode_plan_module(PAGE)?;
            let [member] = positioned.functions.as_slice() else {
                return Err("the compact fixture must hold exactly one function".into());
            };
            let event = decode_lowering_event(&member.event)?;
            let product = decode_plan_function_record(&event.product)?;
            let (function, externals) = decode_product(&product.function, &[])?;
            let span = function.span.clone();
            let plan = crate::plan::Plan::new(Vec::new(), Vec::new(), vec![function], externals, span);
            let interface = encode_native_interface(&NativeInterface {
                plan: encode_record_plan(&plan)?,
            })?;
            Ok(Self { root, note, interface })
        }

        /// Stage one valid production-encoded selection and its independently captured one-note outcome.
        fn stage_selection(
            &self,
            fixture: &[u8],
        ) -> Result<([u8; 32], CompactAdmissionPin), Box<dyn std::error::Error>> {
            let products = self.root.path().join("products");
            let selection = stage_named(&products.join(PLAN_MODULE_SELECTION_PAGE), fixture)?;
            let authority = incan_lowering::PlanModuleSelection::read(&products, selection)?;
            let selected = authority
                .module(MODULE)
                .ok_or("the selector fixture does not name probe")?;
            assert_eq!(selected.digest, hex::encode(Sha256::digest(PAGE)));
            assert_eq!(selected.count, 1);
            let note = encode_whole_module_admission(&WholeModuleAdmission {
                module: MODULE.into(),
                output: selected.output.clone(),
                digest: selected.digest.clone(),
                count: selected.count,
                selection: hex::encode(selection),
            })?;
            let pin = compact_admission_pin([(MODULE, Sha256::digest(&note).into())])?;
            fs::write(&self.note, &note)?;
            Ok((selection, pin))
        }

        /// Build a decoded handoff through the same Postcard writer used when the worker retires.
        fn requests(
            &self,
            pin: [u8; 32],
            notes: Option<CompactAdmissionPin>,
            interface: bool,
        ) -> Result<[RustcHandoff; 2], Box<dyn std::error::Error>> {
            let root = self.root.path();
            let report = root.join(if interface { "reported" } else { "unreported" });
            fs::create_dir_all(&report)?;
            if interface {
                fs::write(report.join(native_interface_filename()), &self.interface)?;
            }
            let mut resident = handoff(root, Some(pin));
            resident.plan_record_report = Some(report);
            resident.plan_record_products = Some(PlanRecordProducts {
                root: root.join("products"),
                selection: Some(pin),
                compact_notes: notes,
            });
            let packet = root.join("request.rustc-handoff");
            write(&resident, &packet)?;
            let detached = postcard::from_bytes(&fs::read(packet)?)?;
            Ok([resident, detached])
        }
    }

    #[test]
    fn native_compact_outcome_counts_the_same_exact_emitted_set_after_handoff() -> Result<(), Box<dyn std::error::Error>>
    {
        let fixture = Fixture::new()?;
        for interface in [false, true] {
            let (selection, notes) = fixture.stage_selection(SELECTION_A)?;
            let mut requests = fixture.requests(selection, Some(notes), interface)?;
            let observed = requests[0].read_compact_definitions()?;
            assert_eq!(
                observed.len(),
                1,
                "the native reader must retain one authoritative definition"
            );
            assert_eq!(observed[0].function, "probe_run");
            assert_eq!(observed[0].identity, "pub::probe::run");
            requests[0].compact_definitions = Some(observed);
            assert!(requests[0].read_compact_definitions()?.is_empty());
            let mut unpinned = handoff(fixture.root.path(), None);
            unpinned.compact_definitions = Some(Vec::new());
            assert!(matches!(
                unpinned.read_compact_definitions(),
                Err(reason) if reason.contains("no independently accepted selection")
            ));
            fs::remove_file(&fixture.note)?;
            for request in &requests {
                assert_eq!(
                    request
                        .plan_record_products
                        .as_ref()
                        .and_then(|products| products.compact_notes),
                    Some(notes)
                );
                assert!(
                    matches!(
                        request.read_compact_definitions(),
                        Err(reason) if reason.contains("expected 1 notes, observed 0")
                    ),
                    "the missing emitted note bypassed the native admission"
                );
            }
            fixture.stage_selection(SELECTION_A)?;
            fs::write(&fixture.note, b"damaged compact note")?;
            for request in &requests {
                assert!(request.read_compact_definitions().is_err());
            }
        }
        Ok(())
    }

    #[test]
    fn native_compact_outcome_refuses_a_coherent_foreign_pair_after_handoff() -> Result<(), Box<dyn std::error::Error>>
    {
        let fixture = Fixture::new()?;
        for interface in [false, true] {
            let (selection_a, notes_a) = fixture.stage_selection(SELECTION_A)?;
            let requests = fixture.requests(selection_a, Some(notes_a), interface)?;
            assert_eq!(requests[0].read_compact_definitions()?.len(), 1);
            let (selection_b, notes_b) = fixture.stage_selection(SELECTION_B)?;
            assert_ne!(selection_a, selection_b);
            assert_eq!(notes_a.count, notes_b.count);
            let [valid_b, _] = fixture.requests(selection_b, Some(notes_b), interface)?;
            assert_eq!(valid_b.read_compact_definitions()?.len(), 1);
            for request in &requests {
                assert!(
                    matches!(
                        request.read_compact_definitions(),
                        Err(reason) if reason.contains("does not name the accepted digest")
                    ),
                    "a coherent foreign selection and note bypassed the native pin"
                );
            }
            fixture.stage_selection(SELECTION_A)?;
            for request in &fixture.requests(selection_a, Some(notes_b), interface)? {
                assert!(
                    matches!(
                        request.read_compact_definitions(),
                        Err(reason) if reason.contains("expected 1 notes, observed 1")
                    ),
                    "the native reader compared only the number of notes"
                );
            }
        }
        Ok(())
    }

    /// A valid selected request may emit no compact note and still requires its native report location.
    #[test]
    fn native_compact_outcome_accepts_the_empty_set_and_requires_a_report() -> Result<(), Box<dyn std::error::Error>> {
        let fixture = Fixture::new()?;
        let (selection, _) = fixture.stage_selection(SELECTION_A)?;
        fs::remove_file(&fixture.note)?;
        let mut digest = [0; 32];
        hex::decode_to_slice(
            "95ee7d59f26344aeaf5603871ed13d20fbd05638dfc19c804b24d02abaf90d98",
            &mut digest,
        )?;
        let empty = CompactAdmissionPin { count: 0, digest };
        let mut different = empty;
        different.digest[0] ^= 1;
        for with_interface in [false, true] {
            for request in &fixture.requests(selection, None, with_interface)? {
                assert!(
                    matches!(request.read_compact_definitions(), Err(reason) if reason.contains("no settled compact admission outcome")),
                    "a selected request accepted an absent publication in place of the authenticated empty set"
                );
            }
            for request in &fixture.requests(selection, Some(empty), with_interface)? {
                assert!(request.read_compact_definitions()?.is_empty());
            }
            for request in &fixture.requests(selection, Some(different), with_interface)? {
                assert!(
                    matches!(request.read_compact_definitions(), Err(reason) if reason.contains("expected 0 notes, observed 0")),
                    "a selected request accepted a different digest for the empty set"
                );
            }
        }
        let root = fixture.root.path();
        for report in [None, Some(root.join("missing-native-report"))] {
            let [mut without_report, _] = fixture.requests(selection, Some(empty), false)?;
            without_report.plan_record_report = report;
            let packet = root.join("no-report.rustc-handoff");
            write(&without_report, &packet)?;
            let detached: RustcHandoff = postcard::from_bytes(&fs::read(packet)?)?;
            for request in [&without_report, &detached] {
                assert!(
                    matches!(request.read_compact_definitions(), Err(reason) if reason.contains("no native report directory")),
                    "a selected empty outcome accepted an absent report directory"
                );
            }
        }
        let mut scalar = handoff(root, None);
        scalar.plan_record_report = None;
        assert!(scalar.read_compact_definitions()?.is_empty());
        scalar
            .plan_record_products
            .as_mut()
            .ok_or("missing test products")?
            .compact_notes = Some(empty);
        let packet = root.join("no-selection.rustc-handoff");
        write(&scalar, &packet)?;
        let detached: RustcHandoff = postcard::from_bytes(&fs::read(packet)?)?;
        for request in [&scalar, &detached] {
            assert!(
                matches!(request.read_compact_definitions(), Err(reason) if reason.contains("outcome has no plan module selection"))
            );
        }
        Ok(())
    }

    /// Refuse invalid selected evidence through each native entry before publishing any unit artifacts.
    #[test]
    fn native_admission_refusal_leaves_test_and_loaf_outputs_empty() -> Result<(), Box<dyn std::error::Error>> {
        let fixture = Fixture::new()?;
        let identity = crate::identity::verify_loaded_test_sysroot()?;
        for kind in [UnitKind::Test, UnitKind::Library] {
            verify_unpublished_native_refusals(&fixture, &identity, kind)?;
        }
        Ok(())
    }

    /// Exercise the same reportless, replaced or omitted evidence before and after writing a handoff.
    fn verify_unpublished_native_refusals(
        fixture: &Fixture,
        identity: &DriverIdentity,
        kind: UnitKind,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let root = fixture.root.path();
        for failure in ["missing report", "foreign selection", "missing note"] {
            let (selection, notes) = fixture.stage_selection(SELECTION_A)?;
            let [mut resident, mut handed] = fixture.requests(selection, Some(notes), true)?;
            let output = tempfile::tempdir_in(root)?;
            for request in [&mut resident, &mut handed] {
                request.output = output.path().join("probe");
                request.sysroot = identity.sysroot.clone();
                request.kind = kind;
                if kind == UnitKind::Test {
                    request.tests = Some(b"[]".to_vec());
                }
                if failure == "missing report" {
                    request.plan_record_report = None;
                }
            }
            let expected = match failure {
                "missing report" => "no native report directory",
                "foreign selection" => {
                    fixture.stage_selection(SELECTION_B)?;
                    "does not name the accepted digest"
                }
                _ => {
                    fs::remove_file(&fixture.note)?;
                    "expected 1 notes, observed 0"
                }
            };
            let check = |placement,
                         outcome: Result<(), Box<dyn std::error::Error>>|
             -> Result<(), Box<dyn std::error::Error>> {
                let reason = outcome.err().map(|error| error.to_string()).unwrap_or_default();
                assert!(
                    reason.contains(expected),
                    "{placement} did not give the expected {failure} refusal for {kind:?}: {reason}"
                );
                assert!(
                    fs::read_dir(output.path())?.next().is_none(),
                    "{placement} published a refused {kind:?}"
                );
                Ok(())
            };
            if kind == UnitKind::Library {
                resident.publication = Some(stage_probe_loaf(output.path())?);
            }
            check("resident", resident.compile(identity, false).map(|_| ()))?;
            if kind == UnitKind::Library {
                handed.publication = Some(stage_probe_loaf(output.path())?);
            }
            let packet = handed.hand_off(identity, &mut crate::native_timing::Timing::requested())?;
            check("handoff", super::serve(&[packet.to_string_lossy().into_owned()]))?;
            assert!(!packet.exists(), "the detached entry did not consume its handoff");
        }
        Ok(())
    }

    /// Stage a real Loaf artifact set before testing that a failed native request keeps it private.
    fn stage_probe_loaf(directory: &Path) -> Result<StagedLoafPublication, String> {
        use incan_driver::loaf_publication::{prepare_executable_surface, prepare_loaf_publication};
        use incan_frontend::library_manifest::LibraryManifest;
        use incan_frontend::loaf_index::{LoafNativeClosure, NativeAnchors};

        let manifest = LibraryManifest::new("probe", "0.1.0");
        let surface = prepare_executable_surface(&manifest, &[], false).map_err(|error| error.message)?;
        prepare_loaf_publication(
            directory,
            manifest,
            surface,
            &LoafNativeClosure::default(),
            &NativeAnchors::default(),
            None,
            None,
        )
        .and_then(|publication| publication.stage(directory))
        .map_err(|error| error.message)
    }

    /// The flushed observed packet has the ordinary bytes and the independently retained selection and outcome.
    #[test]
    fn handoff_proof_matches_the_original_flushed_bytes_and_pins() -> Result<(), Box<dyn std::error::Error>> {
        let fixture = Fixture::new()?;
        let (selection, notes) = fixture.stage_selection(SELECTION_A)?;
        let [mut resident, _] = fixture.requests(selection, Some(notes), false)?;
        let root = fixture.root.path();
        resident
            .checked_sources
            .push((root.join("captured.incn"), "captured text\n".repeat(2000)));
        for name in ["first", "second"] {
            let span = incan_mir_plan_native::source_span(name, 1, 1);
            resident.plan.functions.push(
                incan_mir_plan_native::Function::new(
                    name.to_owned(),
                    Vec::new(),
                    incan_mir_plan_native::PlanType::Unit,
                    Vec::new(),
                    Vec::new(),
                    span,
                )
                .into(),
            );
        }
        let ordinary = root.join("ordinary.rustc-handoff");
        let observed = root.join("observed.rustc-handoff");
        write(&resident, &ordinary)?;
        let proof = write_with_proof(&resident.into_writer(), &observed)?;
        let bytes = fs::read(observed)?;
        assert_eq!(bytes, fs::read(ordinary)?);
        assert_eq!(proof, (bytes.len(), Sha256::digest(&bytes).into()));
        let handoff: RustcHandoff = postcard::from_bytes(&bytes)?;
        let frames = handoff
            .plan
            .functions
            .iter()
            .map(|frame| frame.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(frames, ["first", "second"]);
        let products = handoff.plan_record_products.ok_or("lost original Plan products")?;
        assert_eq!(products.selection, Some(selection));
        assert_eq!(products.compact_notes, Some(notes));
        Ok(())
    }
}
