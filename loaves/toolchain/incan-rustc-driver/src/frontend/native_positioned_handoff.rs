//! Resume the preparing compiler's settled native unit under the selected worker's existing exchange.

use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use incan_driver::loaf_publication::StagedLoafPublication;
use incan_driver::unit::{ToolchainAccess, UnitKind};
use incan_semantics_core::authority::AUTHORITY_CATALOG_SUFFIX;
use incan_std_primitives::held_files::{remove_file_when_free, when_free};
use sha2::{Digest, Sha256};

use crate::adapter::{CheckedNativeReceipt, CompilationSession, NativePlacement};
use crate::library_exports::LibraryFacade;
use crate::native_plan_report::PlanDigest;
use crate::native_shared::InstalledNative;
use crate::rustc_process::{PlanRecordProducts, place_governed_link};

/// Version 10 separates compact native request authority from independently selected typed source rows.
/// No predecessor packet payload is decoded.
pub(crate) const MAGIC: &[u8] = b"incan.positioned-native-handoff/10\n";

/// The worker's already verified sysroot and fixed exchange for one authenticated request.
pub(crate) struct CheckedWorker<'a> {
    pub(crate) identity: &'a crate::identity::DriverIdentity,
    pub(crate) exchange: &'a Path,
    pub(crate) link_options: &'a [String],
    /// The unit's native state that the worker was granted, when Oven keeps one.
    pub(crate) session: Option<&'a Path>,
}

/// Selected rustc inputs and publication handles under the preparing process's descriptor pin.
pub(super) struct PositionedNativeHandoff<P = StagedLoafPublication, A = crate::library_native_reuse::Prepared> {
    pub(super) descriptor: [u8; 32],
    pub(super) arguments: Vec<String>,
    pub(super) native: CheckedNativeReceipt,
    pub(super) externs: Vec<(String, PathBuf)>,
    pub(super) directories: Vec<PathBuf>,
    pub(super) rustc_args: Vec<String>,
    pub(super) access: ToolchainAccess,
    pub(super) shared_native: Option<PathBuf>,
    pub(super) installed: InstalledNative,
    pub(super) kind: UnitKind,
    pub(super) overflow_checks: bool,
    pub(super) facades: Vec<LibraryFacade>,
    pub(super) report: Option<PathBuf>,
    pub(super) products: Option<PlanRecordProducts>,
    pub(super) capture: Option<PathBuf>,
    pub(super) native_documentation: crate::spans::NativeDocumentation,
    pub(super) published_sources: crate::spans::PublishedSources,
    pub(super) project_root: PathBuf,
    pub(super) staging: PathBuf,
    pub(super) governed: bool,
    pub(super) tests: Option<Vec<u8>>,
    pub(super) capabilities: Option<Vec<incan_semantics_core::authority::CapabilityGrantDeclaration>>,
    pub(super) publication: Option<P>,
    pub(super) archive_receipt: Option<A>,
    pub(super) checked_sources: Vec<(PathBuf, String)>,
    pub(super) body_count: Option<(PathBuf, usize)>,
}

/// Paths admitted for one positioned receipt under the process placement that will consume it.
struct PositionedPaths {
    output: PathBuf,
    staging: PathBuf,
    carriers: Option<Vec<(String, PathBuf)>>,
    objects: Option<PathBuf>,
    body_count_slot: Option<PathBuf>,
    capture: Option<PathBuf>,
    session: Option<PathBuf>,
}

#[path = "native_positioned_handoff/wire.rs"]
mod wire;

impl PositionedNativeHandoff<&StagedLoafPublication, &crate::library_native_reuse::Prepared> {
    /// Seal the packet that Oven authenticates against the macro-reach receipt.
    pub(super) fn write(self, path: &Path) -> Result<[u8; 32], Box<dyn std::error::Error>> {
        let parent = path.parent().ok_or("prepared native packet has no staging directory")?;
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        let mut writer = PlanDigest::new(BufWriter::new(file.as_file_mut()));
        writer.write_all(MAGIC)?;
        let selection = self.products.as_ref().and_then(|products| products.selection);
        let encoded = wire::encode(self).map_err(|reason| {
            format!(
                "positioned native handoff {}: {reason}; prepare the request again with the matching toolchain",
                path.display()
            )
        })?;
        writer.write_all(&encoded)?;
        writer.flush()?;
        let (size, digest) = writer.finish();
        crate::adapter::publish_new(file, path)?;
        if observes_packet() {
            record_packet("writer", path, size, digest, selection);
        }
        Ok(digest)
    }
}

impl<P, A> PositionedNativeHandoff<P, A> {
    /// Identify the same issued packet before or after it moves through the exchange.
    fn record_packet(&self, role: &'static str, path: &Path, size: usize, digest: [u8; 32]) {
        record_packet(
            role,
            path,
            size,
            digest,
            self.products.as_ref().and_then(|products| products.selection),
        );
    }
}

impl PositionedNativeHandoff {
    /// Reopen the already prepared native inputs from the selected process's authenticated staging.
    fn compile(mut self, packet: &Path, worker: Option<CheckedWorker<'_>>) -> Result<(), Box<dyn std::error::Error>> {
        let arguments = std::mem::take(&mut self.arguments);
        let [_, crate_name, original_output, sysroot, ..] = arguments.as_slice() else {
            return Err("prepared native receipt omitted its unit arguments".into());
        };
        let original_output = Path::new(original_output);
        if self.governed != worker.is_some() {
            return Err("prepared native receipt arrived in a different process placement".into());
        }
        let local_identity;
        let (identity, paths) = if let Some(worker) = worker {
            let paths = self.place_governed(packet, Path::new(sysroot), original_output, &worker)?;
            (worker.identity, paths)
        } else {
            if !self.matches_detached_stage(packet, &arguments) {
                return Err("prepared native receipt is outside its issued staging directory".into());
            }
            local_identity = crate::identity::verify(Path::new(sysroot))?;
            (
                &local_identity,
                PositionedPaths {
                    output: original_output.to_path_buf(),
                    staging: self.staging.clone(),
                    carriers: None,
                    objects: None,
                    body_count_slot: None,
                    capture: self.capture.take(),
                    session: None,
                },
            )
        };
        let PositionedPaths {
            output,
            staging,
            carriers,
            objects,
            body_count_slot,
            capture,
            session,
        } = paths;
        let publication_directory = output.parent().ok_or("native publication has no directory")?;
        if let Some(publication) = &mut self.publication {
            publication.adopt(publication_directory)?;
        }
        if let Some(records) = &self.products
            && let Some(selection) = records.selection
        {
            incan_lowering::PlanModuleSelection::verify_name(&records.root, selection)?;
        }
        let mut digest = PlanDigest::new(std::io::sink());
        std::io::copy(&mut File::open(staging.join("checked-description"))?, &mut digest)?;
        if digest.finish().1 != self.descriptor {
            return Err("prepared native receipt has a different unit description".into());
        }
        let records = self.products.as_ref().map(|records| records.root.as_path());
        let predecessor = records.map(|path| path.join(crate::adapter::PREDECESSOR_LOCATOR));
        let placement = if self.governed {
            NativePlacement::Governed {
                carriers,
                objects: objects.as_deref(),
                issued_output: Some(original_output),
                session: session.as_deref(),
            }
        } else {
            NativePlacement::Detached
        };
        let native = self.native.open(&staging, records)?;
        crate::spans::retain_checked_sources(&self.checked_sources)?;
        if native
            .compile_at(
                CompilationSession {
                    crate_name,
                    output: &output,
                    identity,
                    externs: &self.externs,
                    dependency_search_paths: &self.directories,
                    rustc_args: &self.rustc_args,
                    access: &self.access,
                    shared_store: self.shared_native.as_deref(),
                    installed: &self.installed,
                    kind: self.kind,
                    archive_reuse: None,
                    overflow_checks: self.overflow_checks,
                    library_facades: Arc::new(self.facades),
                    plan_record_report: self.report.as_deref(),
                    previous_link_locator: predecessor.as_deref(),
                    captured: crate::spans::CapturedSourceInput {
                        directory: capture,
                        documentation: Arc::new(self.native_documentation),
                        published: Arc::new(self.published_sources),
                        ..Default::default()
                    },
                    project_root: &self.project_root,
                    // A handoff runs after the reach settled, so it selects no macros of its own.
                    toolchain_root: None,
                },
                records,
                placement,
            )?
            .is_some()
        {
            return Err("the governed compiler requested a second native handoff".into());
        }
        publish_companions(
            &output,
            self.tests,
            self.capabilities.as_ref().map(serde_json::to_vec).transpose()?,
        )?;
        if let Some(receipt) = self.archive_receipt {
            receipt.write(&output)?;
        }
        if let Some(publication) = self.publication {
            publication.publish(publication_directory)?;
        }
        if let Some((report, evaluations)) = self.body_count {
            let slot = body_count_slot.as_deref().unwrap_or(&report);
            if let Err(reason) =
                crate::checked_body_counts::publish_transferred_provider(slot, &report, &arguments[0], evaluations)
            {
                tracing::warn!(target: "incan::invocation", %reason, "provider body tally unavailable");
            }
        }
        Ok(())
    }

    /// Map the issued input and output members to the authenticated worker exchange before opening any payload.
    fn place_governed(
        &mut self,
        packet: &Path,
        sysroot: &Path,
        original_output: &Path,
        worker: &CheckedWorker<'_>,
    ) -> Result<PositionedPaths, Box<dyn std::error::Error>> {
        if packet != worker.exchange.join("in/request.rustc-handoff")
            || sysroot.canonicalize()? != worker.identity.sysroot
        {
            return Err("prepared native receipt differs from the worker's request slot or sysroot".into());
        }
        let inputs = worker.exchange.join("in");
        let outputs = worker.exchange.join("out");
        if let Some(records) = &mut self.products {
            records.root = inputs.join("records");
        }
        if self.report.is_some() {
            self.report = Some(outputs.join("report"));
        }
        let capture = self.capture.take().map(|_| inputs.join("sources"));
        let carriers = place_governed_link(
            &inputs,
            &outputs,
            &worker.identity.target,
            &mut self.shared_native,
            &mut self.installed,
            &mut self.rustc_args,
        )?;
        let objects = carriers.as_ref().map(|_| inputs.join("objects"));
        crate::rustc_process::apply_worker_link_options(&mut self.rustc_args, worker.link_options);
        let name = original_output
            .file_name()
            .ok_or("prepared native output has no file name")?;
        Ok(PositionedPaths {
            output: outputs.join("products").join(name),
            staging: inputs.join("checked"),
            carriers,
            objects,
            body_count_slot: Some(outputs.join("checked-body-counts.crumb")),
            capture,
            session: worker.session.map(Path::to_path_buf),
        })
    }

    /// Require the packet and ordinary staging directory to name the same unpublished output.
    fn matches_detached_stage(&self, packet: &Path, arguments: &[String]) -> bool {
        !self.governed
            && arguments
                .get(2)
                .is_some_and(|output| Path::new(output).with_extension("rustc-handoff") == packet)
            && self.staging.parent() == packet.parent()
            && self
                .staging
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("checked-unit-"))
            && self.staging.symlink_metadata().is_ok_and(|metadata| metadata.is_dir())
    }
}

/// Check the retained process's request slot before decoding its positioned packet.
pub(crate) fn compile_positioned_handoff(
    path: &Path,
    mut encoded: Vec<u8>,
    worker: Option<CheckedWorker<'_>>,
) -> Result<(), Box<dyn std::error::Error>> {
    if !encoded.starts_with(MAGIC) {
        return Err(
            "unsupported prepared native receipt format; prepare the request again with the matching toolchain".into(),
        );
    }
    let packet_size = encoded.len();
    let packet_digest = observes_packet().then(|| Sha256::digest(&encoded).into());
    // Remove only the fixed routing prefix in place; the existing owned buffer crosses into the typed reader.
    encoded.drain(..MAGIC.len());
    let receipt = wire::decode(encoded).map_err(|reason| {
        format!(
            "positioned native handoff {}: {reason}; prepare the request again with the matching toolchain",
            path.display()
        )
    })?;
    if let Some(packet_digest) = packet_digest {
        let issued = receipt
            .arguments
            .get(2)
            .map(|output| Path::new(output).with_extension("rustc-handoff"));
        receipt.record_packet("reader", issued.as_deref().unwrap_or(path), packet_size, packet_digest);
    }
    let staging =
        (worker.is_none() && receipt.matches_detached_stage(path, &receipt.arguments)).then(|| receipt.staging.clone());
    let result = receipt.compile(path, worker);
    if let Some(staging) = staging {
        // A scanner that reads a file here for a moment must not turn a finished compilation into a failure.
        let packet = remove_file_when_free(path);
        let stage = when_free(&[&staging], || std::fs::remove_dir_all(&staging));
        result?;
        packet?;
        stage?;
        return Ok(());
    }
    result
}

/// Report the issued bytes using the retained product selection after the writer transfers its owning model.
fn record_packet(role: &'static str, path: &Path, size: usize, digest: [u8; 32], selection: Option<[u8; 32]>) {
    let selection = selection.map(hex::encode);
    tracing::trace!(target: "incan::invocation", role,
        packet = %path.display(), packet_size = size, packet_sha256 = %hex::encode(digest),
        selection_sha256 = %selection.as_deref().unwrap_or_default(), "rustc handoff packet");
}

/// Honor the existing opt-in handoff proof mode.
fn observes_packet() -> bool {
    std::env::var_os("INCAN_NATIVE_TIMING").is_some_and(|mode| mode == "handoff")
}

/// Bind the staged descriptor to the exact bytes that the source checker received.
pub(super) fn stage_descriptor(staging: &Path, bytes: &[u8]) -> Result<[u8; 32], std::io::Error> {
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(staging.join("checked-description"))?;
    file.write_all(bytes)?;
    Ok(Sha256::digest(bytes).into())
}

/// Make the detached compiler's checked stage discoverable without reopening the packet or original descriptor.
pub(super) fn publish_detached_staging(
    packet: &Path,
    stage: &Path,
    digest: [u8; 32],
) -> Result<(), Box<dyn std::error::Error>> {
    let parent = packet
        .parent()
        .ok_or("prepared native packet has no staging directory")?;
    let mut issuer = tempfile::NamedTempFile::new_in(parent)?;
    let receipt = internal_models::NativeCheckedStage {
        packet_digest: hex::encode(digest),
        checked_stage: crate::native_shared::wire::path(stage)?,
    };
    issuer.write_all(&incan_semantics_core::incan_call!(
        internal_models::encode_native_checked_stage(&receipt)
    )?)?;
    crate::adapter::publish_new(issuer, &packet.with_extension("rustc-checked-stage"))?;
    Ok(())
}

/// Publish the same checked companion records after either process placement succeeds.
pub(super) fn publish_companions(
    output: &Path,
    tests: Option<Vec<u8>>,
    capabilities: Option<Vec<u8>>,
) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(tests) = tests {
        let mut path = output.as_os_str().to_os_string();
        path.push(".tests.crumb");
        std::fs::write(PathBuf::from(path), tests)?;
    }
    if let Some(capabilities) = capabilities {
        let mut catalog_path = output.as_os_str().to_os_string();
        catalog_path.push(AUTHORITY_CATALOG_SUFFIX);
        std::fs::write(PathBuf::from(catalog_path), capabilities)?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "native_positioned_handoff/tests.rs"]
mod tests;

/// Extend the existing retired-packet case with complete current declared packet controls.
#[cfg(test)]
pub(crate) fn qualify_positioned_packet() -> Result<(), Box<dyn std::error::Error>> {
    tests::qualify()
}
