//! Admit an unchanged editable namespace by its header. A consumer installs the separately selected interface on
//! demand (DD-0015 §9).

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use incan_frontend::checker_records::{
    GraphNamespaceAdmission, GraphNamespaceHeader, GraphNamespaceInterface, NamespaceCallTargets, RecordAdapterFault,
};
use incan_frontend::diagnostics::{CompileError, ErrorKind};
use incan_frontend::typechecker::ModuleDependencyInterface;
use incan_semantics_core::{CanonicalSymbolId, CompilerNodeId, CompilerNodeKind, SymbolOrigin};
use internal_models::NamespaceReference;
use internal_models_native::MappedView;
use internal_models_native::records::RecordKey;

use super::namespace_crumb;

/// The identity of an authenticated namespace frame. Compaction can change its address without changing its bytes.
#[derive(Debug, PartialEq, Eq, Hash)]
struct FrameRevision {
    key: RecordKey,
    frame_digest: Vec<u8>,
    value_digest: String,
    proof: Arc<[u8]>,
}

const MAX_INSTALLED_INTERFACES: usize = 512;

/// Verified frame revisions in the existing resident program's scope. The decoded interface owns its tables.
#[derive(Debug, Default)]
pub(super) struct ResidentInterfaces {
    installed: Mutex<HashMap<FrameRevision, Weak<ModuleDependencyInterface>>>,
}

impl ResidentInterfaces {
    /// Borrow tables only from the exact authenticated revision currently selected in this program.
    fn get(&self, revision: &FrameRevision) -> Option<Arc<ModuleDependencyInterface>> {
        self.installed.lock().ok()?.get(revision)?.upgrade()
    }

    /// Retain the frame witness without extending the lifetime of the immutable tables it identifies.
    fn remember(&self, revision: FrameRevision, interface: &Arc<ModuleDependencyInterface>) {
        let Ok(mut interfaces) = self.installed.lock() else {
            return;
        };
        if interfaces.len() >= MAX_INSTALLED_INTERFACES {
            interfaces.retain(|_, interface| interface.strong_count() > 0);
        }
        if interfaces.len() < MAX_INSTALLED_INTERFACES {
            interfaces.insert(revision, Arc::downgrade(interface));
        }
    }
}

/// The request's Bakery frame reader and the frames it has verified, shared by the namespace pages and the interfaces
/// admitted from headers, so each frame a request reads is opened and verified once.
#[derive(Debug, Clone)]
pub(super) struct FrameAccess {
    reader: Arc<Mutex<incan_worker_host_native::NamespaceFrameReader>>,
    verified: Arc<Mutex<HashMap<String, MappedView>>>,
}

impl FrameAccess {
    /// Share the request's frame reader, with no frame verified yet.
    pub(super) fn new(reader: incan_worker_host_native::NamespaceFrameReader) -> Self {
        Self {
            reader: Arc::new(Mutex::new(reader)),
            verified: Arc::default(),
        }
    }

    /// Authenticate a selected executable frame once for this request.
    pub(super) fn frame(&self, source: &str, reference: &NamespaceReference) -> Result<MappedView, RecordAdapterFault> {
        let poisoned = |_| RecordAdapterFault::InvalidField("Bakery namespace frames are poisoned".into());
        let mut verified = self.verified.lock().map_err(poisoned)?;
        if let Some(view) = verified.get(source) {
            return Ok(view.clone());
        }
        let view = self.read(reference)?;
        verified.insert(source.to_owned(), view.clone());
        Ok(view)
    }

    /// Read and authenticate one frame through the request's segment mappings.
    pub(super) fn read(&self, reference: &NamespaceReference) -> Result<MappedView, RecordAdapterFault> {
        let mut reader = self
            .reader
            .lock()
            .map_err(|_| RecordAdapterFault::InvalidField("Bakery namespace reader is poisoned".into()))?;
        incan_worker_host_native::read_namespace_frame(&mut reader, &super::namespace_pages::frame_reference(reference))
            .map_err(RecordAdapterFault::InvalidField)
    }
}

/// Admit `source` by its header, deferring reads of the independently selected interface until it is consumed.
pub(super) fn admit_header(
    access: &FrameAccess,
    source: &str,
    header: &NamespaceReference,
    interface: &NamespaceReference,
    resident: Option<Arc<ResidentInterfaces>>,
    call_targets: Option<Arc<dyn NamespaceCallTargets>>,
) -> Result<GraphNamespaceAdmission, RecordAdapterFault> {
    let _span = tracing::trace_span!(
        target: "incan::invocation", "incan_rustc_driver::admit_namespace_header",
        module = source, bytes = header.length,
    )
    .entered();
    let view = access.read(header)?;
    let (value, warnings) =
        internal_models_native::namespace_headers::decode_namespace_header_with_warnings(view.0.as_bytes())
            .map_err(RecordAdapterFault::InvalidField)?;
    if value.module != source {
        return Err(RecordAdapterFault::InvalidField(
            "graph namespace header disagrees with its requested source".into(),
        ));
    }
    let identity = internal_models_native::namespace_proof_identity(&value.identity_proof)
        .map_err(RecordAdapterFault::InvalidField)?;
    let call_reads: Arc<[_]> = value
        .call_reads
        .into_iter()
        .map(|read| incan_frontend::body_ir::SettledCallRead {
            reader: read.reader,
            target: read.target,
            digest: read.digest,
        })
        .collect();
    let mut lowering_inputs = value
        .lowering_inputs
        .into_iter()
        .map(|pair| {
            let [owner, witness]: [String; 2] = pair
                .try_into()
                .map_err(|_| RecordAdapterFault::InvalidField("namespace witness has the wrong field count".into()))?;
            Ok((CompilerNodeId::new(CompilerNodeKind::Declaration, owner), witness))
        })
        .collect::<Result<Vec<_>, RecordAdapterFault>>()?;
    super::checked_program::settle_lowering_witnesses(&mut lowering_inputs, call_reads.iter())
        .map_err(RecordAdapterFault::InvalidField)?;
    Ok(Arc::new(GraphNamespaceHeader {
        source: value.module,
        call_reads,
        warnings: checked_warnings(&warnings)?,
        package_roots: checked_package_roots(value.package_roots)?,
        lowering_inputs: lowering_inputs.into(),
        call_targets,
        interface: Arc::new(FrameInterface {
            source: source.to_owned(),
            name: identity.name,
            path: identity.path,
            proof: value.identity_proof.into(),
            frame: interface.clone(),
            access: access.clone(),
            resident,
            admitted: OnceLock::new(),
            opened: OnceLock::new(),
        }),
    }))
}

/// Validate the exact dependency roots retained by a selected namespace.
pub(super) fn checked_package_roots(encoded: Vec<String>) -> Result<Arc<[CanonicalSymbolId]>, RecordAdapterFault> {
    encoded
        .into_iter()
        .map(|encoded| {
            incan_semantics_core::decode_incan_symbol_identity(&encoded)
                .ok()
                .flatten()
                .filter(|identity| matches!(identity.origin, SymbolOrigin::Package { .. }))
                .ok_or_else(|| {
                    RecordAdapterFault::InvalidField("graph namespace has an invalid package declaration root".into())
                })
        })
        .collect()
}

/// Admit the same positioned warnings whether the request selected the entire namespace or only its header.
pub(super) fn checked_warnings(encoded: &[u8]) -> Result<Arc<[CompileError]>, RecordAdapterFault> {
    if encoded.is_empty() {
        return Ok(Arc::default());
    }
    let warnings: Vec<CompileError> =
        serde_json::from_slice(encoded).map_err(|error| RecordAdapterFault::InvalidField(error.to_string()))?;
    if warnings
        .iter()
        .any(|warning| !matches!(warning.kind, ErrorKind::Warning | ErrorKind::Lint))
    {
        return Err(RecordAdapterFault::InvalidField(
            "checked namespace contains a fatal diagnostic".into(),
        ));
    }
    Ok(warnings.into())
}

/// A namespace's positioned declaration surface, selected by its header's identity proof.
#[derive(Debug)]
struct FrameInterface {
    source: String,
    name: String,
    path: Vec<String>,
    proof: Arc<[u8]>,
    frame: NamespaceReference,
    access: FrameAccess,
    resident: Option<Arc<ResidentInterfaces>>,
    admitted: OnceLock<Result<Arc<ModuleDependencyInterface>, String>>,
    opened: OnceLock<Result<Arc<dyn GraphNamespaceInterface>, String>>,
}

impl FrameInterface {
    /// Share the installed tables when the request selects their authenticated frame and matching header identity.
    fn install(&self) -> Result<Arc<ModuleDependencyInterface>, String> {
        let selection = self.resident.as_ref().map(|interfaces| {
            let frame = super::namespace_pages::frame_reference(&self.frame);
            let revision = FrameRevision {
                key: frame.key,
                frame_digest: frame.frame_digest,
                value_digest: frame.value_digest,
                proof: Arc::clone(&self.proof),
            };
            (interfaces, revision)
        });
        if let Some((interfaces, revision)) = &selection
            && let Some(interface) = interfaces.get(revision)
        {
            if interface.module_name != self.name || interface.module_path != self.path {
                return Err("checked namespace identity disagrees with its admitted header".into());
            }
            return Ok(interface);
        }
        let interface = self.open()?.installable()?;
        if let Some((interfaces, revision)) = selection {
            interfaces.remember(revision, &interface);
        }
        Ok(interface)
    }

    /// Authenticate the exact checked interface frame and bind it to the compiler's proof in the selected header.
    fn open(&self) -> Result<Arc<dyn GraphNamespaceInterface>, String> {
        self.opened.get_or_init(|| self.read()).clone()
    }

    /// Open the selected interface frame once for both signature installation and member lookup.
    fn read(&self) -> Result<Arc<dyn GraphNamespaceInterface>, String> {
        let _span = tracing::trace_span!(
            target: "incan::invocation", "incan_rustc_driver::open_installed_namespace_interface",
            module = self.source.as_str(),
            segment = self.frame.segment.as_str(), offset = self.frame.offset, bytes = self.frame.length,
        )
        .entered();
        let view = self.access.read(&self.frame).map_err(|fault| format!("{fault:?}"))?;
        let (interface, _) = namespace_crumb::admit(&self.source, &self.proof, view)?;
        if !interface.belongs_to(&self.name, &self.path) {
            return Err("checked namespace identity disagrees with its admitted header".into());
        }
        Ok(interface)
    }
}

impl GraphNamespaceInterface for FrameInterface {
    fn belongs_to(&self, name: &str, path: &[String]) -> bool {
        self.name == name && self.path == path
    }

    fn installable(&self) -> Result<Arc<ModuleDependencyInterface>, String> {
        self.admitted.get_or_init(|| self.install()).clone()
    }

    fn lowering_member_owners(&self) -> Result<BTreeMap<CanonicalSymbolId, String>, String> {
        self.open()?.lowering_member_owners()
    }
}
