//! Admit an unchanged editable namespace by its header. A consumer installs the separately selected interface on
//! demand (DD-0015 §9).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use incan_frontend::checker_records::{
    GraphNamespaceAdmission, GraphNamespaceHeader, GraphNamespaceInterface, NamespacePlanningSource, RecordAdapterFault,
};
use incan_frontend::diagnostics::{CompileError, ErrorKind};
use incan_frontend::loaf_index::LoafIndex;
use incan_frontend::package_paths::{PackageInterfaces, package_interfaces_current};
use incan_frontend::typechecker::{DependencyInterfaceRelease, ModuleDependencyInterface};
use incan_semantics_core::{CanonicalSymbolId, CompilerNodeId, CompilerNodeKind, SymbolOrigin};
use internal_models::NamespaceReference;
use internal_models_native::MappedView;
use internal_models_native::namespace_references::NamespaceReference as FrameReference;
use internal_models_native::records::RecordKey;

use super::namespace_crumb;
use crate::native_search::FileGeneration;

/// The identity of an authenticated namespace frame. Compaction can change its address without changing its bytes.
#[derive(Debug, PartialEq, Eq, Hash)]
struct FrameRevision {
    key: RecordKey,
    frame_digest: Vec<u8>,
    value_digest: String,
    proof: Arc<[u8]>,
}

const MAX_INSTALLED_INTERFACES: usize = 512;
const MAX_PLANNING_FRAMES: usize = 512;

/// One verified bounded view of a planning companion. The view holds no decoded bodies.
#[derive(Debug)]
struct PlanningFrame {
    reference: FrameReference,
    generation: FileGeneration,
    value: MappedView,
}

/// Only the exact planning frames the previous activation used in this same resident program.
#[derive(Debug, Default)]
pub(super) struct PlanningFrames(HashMap<String, PlanningFrame>);

impl PlanningFrames {
    /// Account for retained address metadata and the directory. The referenced segment bytes are mapped on disk.
    pub(super) fn inventory(&self) -> (usize, u64) {
        let directory = self.0.capacity() * (std::mem::size_of::<(String, PlanningFrame)>() + 1);
        let addresses = self
            .0
            .iter()
            .map(|(source, frame)| {
                let key = &frame.reference.key;
                source.capacity()
                    + frame.reference.segment.capacity()
                    + frame.reference.frame_digest.capacity()
                    + frame.reference.value_digest.capacity()
                    + [
                        &key.family,
                        &key.identity_profile,
                        &key.origin,
                        &key.identity,
                        &key.facet,
                        &key.context,
                    ]
                    .into_iter()
                    .map(String::capacity)
                    .sum::<usize>()
            })
            .sum::<usize>();
        (
            self.0.len(),
            crate::byte_lengths::recorded_length(directory.saturating_add(addresses)),
        )
    }
}

/// One leased filesystem observation per used segment, shared by the planning frame reader.
#[derive(Debug)]
struct PlanningReads {
    previous: PlanningFrames,
    current: PlanningFrames,
    segments: HashMap<String, Option<FileGeneration>>,
}

impl PlanningReads {
    /// Begin a lease with its predecessor's views and no carried filesystem observations.
    fn new(previous: PlanningFrames) -> Self {
        Self {
            previous,
            current: PlanningFrames::default(),
            segments: HashMap::new(),
        }
    }

    /// Observe the immutable segment once for this lease, including an unavailable observation.
    fn generation(&mut self, root: &Path, segment: &str) -> Option<FileGeneration> {
        *self.segments.entry(segment.to_owned()).or_insert_with(|| {
            if segment.len() != 64 || !segment.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')) {
                return None;
            }
            FileGeneration::of_path(&root.join("segments").join(format!("{segment}.seg")))
        })
    }

    /// Borrow the verified view only when the current address, digests and observed inode all agree.
    fn retained(&mut self, reference: &FrameReference, generation: FileGeneration) -> Option<MappedView> {
        let source = &reference.key.identity;
        if let Some(frame) = self.current.0.get(source)
            && frame.generation == generation
            && frame.reference == *reference
        {
            return Some(frame.value.clone());
        }
        let retained = self.previous.0.remove(source)?;
        if retained.generation != generation || retained.reference != *reference {
            return None;
        }
        let view = retained.value.clone();
        if self.current.0.len() < MAX_PLANNING_FRAMES {
            self.current.0.insert(source.clone(), retained);
        }
        Some(view)
    }

    /// Anchor a fresh proof under the exact selected address, with the heap bounded by module count.
    fn remember(&mut self, reference: FrameReference, generation: FileGeneration, value: &MappedView) {
        if self.current.0.len() < MAX_PLANNING_FRAMES {
            self.current.0.insert(
                reference.key.identity.clone(),
                PlanningFrame {
                    reference,
                    generation,
                    value: value.clone(),
                },
            );
        }
    }
}

/// Verified frame revisions in the existing resident program's scope. The decoded interface owns its tables.
#[derive(Debug, Default)]
pub(super) struct ResidentInterfaces {
    installed: Mutex<HashMap<Arc<FrameRevision>, InterfaceRegistration>>,
}

/// Index ownership of a callback remains live only while this interface is registered at the revision.
#[derive(Debug)]
struct InterfaceRegistration {
    interface: Weak<ModuleDependencyInterface>,
    /// The Loaf interfaces its package paths were resolved against; empty when it names none by path.
    package_interfaces: PackageInterfaces,
    _release: DependencyInterfaceRelease,
}

impl ResidentInterfaces {
    /// Borrow tables only from the exact authenticated revision currently selected in this program, and, for one that
    /// names package declarations by path, only while `loaves` still admit the Loaves it was resolved against.
    fn get(&self, revision: &FrameRevision, loaves: &LoafIndex) -> Option<Arc<ModuleDependencyInterface>> {
        let installed = self.installed.lock().ok()?;
        let registration = installed.get(revision)?;
        let current = registration.package_interfaces.is_empty()
            || package_interfaces_current(loaves, &registration.package_interfaces);
        current.then(|| registration.interface.upgrade())?
    }

    /// Keep a revision witness until its exact interface allocation releases this registration.
    fn remember(
        self: &Arc<Self>,
        revision: FrameRevision,
        interface: &Arc<ModuleDependencyInterface>,
        package_interfaces: PackageInterfaces,
    ) {
        use std::collections::hash_map::Entry;

        let Ok(mut interfaces) = self.installed.lock() else {
            return;
        };
        let has_capacity = interfaces.len() < MAX_INSTALLED_INTERFACES;
        let revision = Arc::new(revision);
        let installed = Arc::downgrade(interface);
        let entry = interfaces.entry(Arc::clone(&revision));
        match &entry {
            Entry::Occupied(entry)
                if entry.get().interface.ptr_eq(&installed) && entry.get().package_interfaces == package_interfaces =>
            {
                return;
            }
            Entry::Vacant(_) if !has_capacity => return,
            _ => {}
        }
        let index = Arc::downgrade(self);
        let allocation = installed.clone();
        let Some(release) = interface.on_release(move || {
            if let Some(index) = index.upgrade() {
                index.release(&revision, &allocation);
            }
        }) else {
            return;
        };
        let registration = InterfaceRegistration {
            interface: installed,
            package_interfaces,
            _release: release,
        };
        match entry {
            Entry::Occupied(mut entry) => {
                entry.insert(registration);
            }
            Entry::Vacant(entry) => {
                entry.insert(registration);
            }
        }
    }

    /// Remove only the registration for the releasing owner, even if its revision has been installed again.
    fn release(&self, revision: &FrameRevision, released: &Weak<ModuleDependencyInterface>) {
        let Ok(mut installed) = self.installed.lock() else {
            return;
        };
        if installed
            .get(revision)
            .is_some_and(|present| present.interface.ptr_eq(released))
        {
            installed.remove(revision);
        }
    }
}

/// The request's Bakery frame reader and the frames it has verified, shared by the namespace pages and the interfaces
/// admitted from headers, so each frame a request reads is opened and verified once.
#[derive(Debug, Clone)]
pub(super) struct FrameAccess {
    reader: Arc<Mutex<FrameReader>>,
    verified: Arc<Mutex<HashMap<String, MappedView>>>,
}

/// Share mapping and proof retention through the request's existing reader lock.
#[derive(Debug)]
struct FrameReader {
    store: incan_worker_host_native::NamespaceFrameReader,
    bakery: PathBuf,
    planning: Option<PlanningReads>,
}

impl FrameAccess {
    /// Share the request's frame reader, with no frame verified yet.
    pub(super) fn new(bakery: &str, previous: Option<PlanningFrames>) -> Self {
        Self {
            reader: Arc::new(Mutex::new(FrameReader {
                store: incan_worker_host_native::namespace_frame_reader(bakery),
                bakery: PathBuf::from(bakery),
                planning: previous.map(PlanningReads::new),
            })),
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
        incan_worker_host_native::read_namespace_frame(
            &mut reader.store,
            &super::namespace_pages::frame_reference(reference),
        )
        .map_err(RecordAdapterFault::InvalidField)
    }

    /// Open a planning companion through the same authority, or lend the current exact verified mapped range.
    pub(super) fn read_planning(&self, reference: &NamespaceReference) -> Result<MappedView, String> {
        let mut reader = self.reader.lock().map_err(|_| "Bakery namespace reader is poisoned")?;
        let FrameReader {
            store,
            bakery,
            planning,
        } = &mut *reader;
        let reference = super::namespace_pages::frame_reference(reference);
        let generation = planning
            .as_mut()
            .and_then(|reads| reads.generation(bakery, &reference.segment));
        if let (Some(reads), Some(generation)) = (planning.as_mut(), generation)
            && let Some(view) = reads.retained(&reference, generation)
        {
            tracing::trace!(target: "incan::invocation", module = reference.key.identity.as_str(), "resident namespace planning frame");
            return Ok(view);
        }
        let view = incan_worker_host_native::read_namespace_frame(store, &reference)?;
        if let (Some(reads), Some(generation)) = (planning.as_mut(), generation) {
            reads.remember(reference, generation, &view);
        }
        Ok(view)
    }

    /// Return the exact frames used on this lease. The next lease establishes its own segment observations.
    pub(super) fn take_planning(&self) -> Option<PlanningFrames> {
        self.reader.lock().ok()?.planning.take().map(|reads| reads.current)
    }
}

/// Admit `source` by its header, deferring reads of the independently selected interface until it is consumed.
pub(super) fn admit_header(
    access: &FrameAccess,
    source: &str,
    header: &NamespaceReference,
    interface: &NamespaceReference,
    resident: Option<Arc<ResidentInterfaces>>,
    planning: Option<Arc<dyn NamespacePlanningSource>>,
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
    if !value.entry_exit_status_known {
        return Err(RecordAdapterFault::InvalidField(
            "namespace header lacks checked entry literal evidence".into(),
        ));
    }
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
        invalid_exit_status: value.invalid_exit_status,
        source: value.module,
        call_reads,
        warnings: checked_warnings(&warnings)?,
        package_roots: checked_package_roots(value.package_roots)?,
        package_paths: checked_package_paths(&value.package_paths)?,
        resolved_rows: Default::default(),
        lowering_inputs: lowering_inputs.into(),
        planning,
        stored_callable_evidence: checked_stored_callables(&value.stored_callable_evidence)?,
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
            incan_semantics_core::decode_checked_declaration_identity(&encoded)
                .ok()
                .flatten()
                .filter(|identity| matches!(identity.origin, SymbolOrigin::Package { .. }))
                .ok_or_else(|| {
                    RecordAdapterFault::InvalidField("graph namespace has an invalid package declaration root".into())
                })
        })
        .collect()
}

/// Decode a namespace's package path table. Its rows are resolved against the Loaves when the namespace is admitted.
pub(super) fn checked_package_paths(
    encoded: &[Vec<u8>],
) -> Result<Arc<[incan_semantics_core::stable_identity::package_path::PackageDeclarationPath]>, RecordAdapterFault> {
    encoded
        .iter()
        .map(|path| {
            incan_semantics_core::emitted_symbol::decode_package_path_bytes(path)
                .map_err(|error| RecordAdapterFault::InvalidField(format!("graph namespace package path: {error}")))
        })
        .collect()
}

/// Decode the evidence witnessed by this exact positioned namespace, leaving old empty records empty.
pub(super) fn checked_stored_callables(
    encoded: &[u8],
) -> Result<Arc<incan_frontend::typechecker::StoredCallableEvidence>, RecordAdapterFault> {
    if encoded.is_empty() {
        return Ok(Arc::default());
    }
    let evidence = super::namespace_auxiliary::read_callable(encoded)
        .map_err(|error| RecordAdapterFault::InvalidField(error.to_string()))?;
    Ok(Arc::new(evidence))
}

/// Admit the same positioned warnings whether the request selected the entire namespace or only its header.
pub(super) fn checked_warnings(encoded: &[u8]) -> Result<Arc<[CompileError]>, RecordAdapterFault> {
    if encoded.is_empty() {
        return Ok(Arc::default());
    }
    let warnings: Vec<CompileError> = super::namespace_auxiliary::read_warnings(encoded)
        .map_err(|error| RecordAdapterFault::InvalidField(error.to_string()))?;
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
    fn install(&self, loaves: &Arc<LoafIndex>) -> Result<Arc<ModuleDependencyInterface>, String> {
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
            && let Some(interface) = interfaces.get(revision, loaves)
        {
            if interface.module_name != self.name || interface.module_path != self.path {
                return Err("checked namespace identity disagrees with its admitted header".into());
            }
            return Ok(interface);
        }
        let opened = self.open()?;
        let interface = opened.installable(loaves)?;
        if let Some((interfaces, revision)) = selection {
            interfaces.remember(revision, &interface, opened.package_interfaces());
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

    /// Open the selected frame and restore its declarations, as lowering and publication will read them.
    fn restore(&self, loaves: &Arc<LoafIndex>) -> Result<(), String> {
        self.open()?.restore(loaves)
    }

    /// One unit's checkers load the same Loaves, so the first install serves every later one.
    fn installable(&self, loaves: &Arc<LoafIndex>) -> Result<Arc<ModuleDependencyInterface>, String> {
        self.admitted.get_or_init(|| self.install(loaves)).clone()
    }

    fn package_interfaces(&self) -> PackageInterfaces {
        self.open()
            .map(|opened| opened.package_interfaces())
            .unwrap_or_default()
    }

    /// Read publication from the same authenticated interface frame that supplies its declarations.
    fn publication(
        &self,
        loaves: &Arc<LoafIndex>,
    ) -> Result<Option<Arc<incan_frontend::library_publication::ModulePublication>>, String> {
        self.open()?.publication(loaves)
    }

    /// Derive through the same authenticated frame and its single retained decode.
    fn derive_publication(
        &self,
        loaves: &Arc<LoafIndex>,
        program: &incan_frontend::ast::Program,
        package: &str,
        registry_path: Vec<String>,
        published_path: &[String],
    ) -> Result<Option<incan_frontend::typechecker::CheckedNamespaceInterface>, String> {
        self.open()?
            .derive_publication(loaves, program, package, registry_path, published_path)
    }

    /// Keep library documentation under the selected frame's declaring nominal scope.
    fn publication_type_info(
        &self,
        loaves: &Arc<LoafIndex>,
    ) -> Result<Option<Arc<incan_frontend::typechecker::TypeCheckInfo>>, String> {
        self.open()?.publication_type_info(loaves)
    }

    fn lowering_member_owners(&self, loaves: &Arc<LoafIndex>) -> Result<BTreeMap<CanonicalSymbolId, String>, String> {
        self.open()?.lowering_member_owners(loaves)
    }
}

#[cfg(test)]
mod interface_tests {
    use super::{Arc, FrameAccess, FrameInterface, FrameRevision, RecordKey, ResidentInterfaces};
    use incan_frontend::checker_records::GraphNamespaceInterface;
    use incan_frontend::typechecker::TypeChecker;
    use std::sync::OnceLock;

    /// Wrap an already admitted checked value in the same frame indirection ordinary graph restoration uses.
    fn admitted_frame(
        rows: incan_frontend::typechecker::CheckedNamespaceInterface,
        bakery: &std::path::Path,
    ) -> FrameInterface {
        let opened: Arc<dyn GraphNamespaceInterface> = Arc::new(rows);
        FrameInterface {
            source: "value.incn".into(),
            name: "value".into(),
            path: vec!["value".into()],
            proof: Arc::default(),
            resident: None,
            admitted: OnceLock::new(),
            opened: OnceLock::from(Ok(opened)),
            access: FrameAccess::new(&bakery.to_string_lossy(), None),
            frame: internal_models::NamespaceReference {
                key: internal_models::RecordKey {
                    family: String::new(),
                    identity: "value.incn".into(),
                    identity_profile: String::new(),
                    origin: String::new(),
                    facet: String::new(),
                    context: String::new(),
                },
                segment: String::new(),
                offset: 0,
                length: 0,
                frame_digest: Vec::new(),
                value_digest: String::new(),
                inline_value: false,
            },
        }
    }

    /// A replaced entry survives the old interface's release, and leaves the index after its last reader drops.
    #[test]
    fn resident_interface_index_releases_the_exact_registration() -> Result<(), String> {
        let tokens = incan_frontend::lexer::lex("pub def value() -> int:\n    return 1\n")
            .map_err(|errors| format!("{errors:?}"))?;
        let program = incan_frontend::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let mut checker = TypeChecker::new();
        checker.set_current_module_path(Some(vec!["value".into()]));
        checker
            .check_program(&program)
            .map_err(|errors| format!("{errors:?}"))?;
        let checked = incan_frontend::typechecker::CheckedNamespaceInterface::from_checked(
            "value",
            &["value".into()],
            &program,
            &checker,
        )?
        .ok_or("missing source namespace")?;
        let temporary = tempfile::tempdir().map_err(|why| why.to_string())?;
        let frame = admitted_frame(checked, temporary.path());
        let declaring = Arc::new(incan_frontend::loaf_index::LoafIndex::default());
        assert!(frame.publication(&declaring)?.is_none());
        assert!(
            frame
                .derive_publication(&declaring, &program, "shelf", vec!["value".into()], &["value".into()])?
                .is_some()
        );
        let revision = || FrameRevision {
            key: RecordKey {
                family: String::new(),
                identity: "value.incn".into(),
                identity_profile: String::new(),
                origin: String::new(),
                facet: String::new(),
                context: String::new(),
            },
            frame_digest: vec![1],
            value_digest: "value".into(),
            proof: Arc::default(),
        };
        let loaves = incan_frontend::loaf_index::LoafIndex::new([]).map_err(|error| error.to_string())?;
        let resident = Arc::new(ResidentInterfaces::default());
        let original = checker.seal_current_module_dependency_interface("value", &program, Arc::default(), true);
        let replacement = checker.seal_current_module_dependency_interface("value", &program, Arc::default(), true);
        resident.remember(revision(), &original, Vec::new());
        resident.remember(revision(), &replacement, Vec::new());
        resident.release(&revision(), &Arc::downgrade(&original));
        drop(original);
        let reader = resident
            .get(&revision(), &loaves)
            .ok_or("replacement registration was removed")?;
        assert!(Arc::ptr_eq(&reader, &replacement));
        drop(replacement);
        assert!(resident.get(&revision(), &loaves).is_some());
        drop(reader);
        assert!(resident.installed.lock().map_err(|error| error.to_string())?.is_empty());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{PlanningFrames, PlanningReads};

    /// Each lease observes the current immutable file, even when a replacement keeps the same name and length.
    #[test]
    fn namespace_planning_observes_replacement_between_leases() -> Result<(), Box<dyn std::error::Error>> {
        let store = tempfile::tempdir()?;
        let segments = store.path().join("segments");
        std::fs::create_dir(&segments)?;
        let name = "a".repeat(64);
        let path = segments.join(format!("{name}.seg"));
        std::fs::write(&path, "original")?;
        let mut first = PlanningReads::new(PlanningFrames::default());
        let old = first
            .generation(store.path(), &name)
            .ok_or("no original segment generation")?;
        let replacement = segments.join("replacement");
        std::fs::write(&replacement, "replaced")?;
        std::fs::rename(replacement, path)?;
        assert_eq!(first.generation(store.path(), &name), Some(old));
        let mut next = PlanningReads::new(first.current);
        let new = next
            .generation(store.path(), &name)
            .ok_or("no replacement segment generation")?;
        assert_ne!(old, new);
        Ok(())
    }
}
