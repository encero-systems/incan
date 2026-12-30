//! Bind frontend declaration values to the Incan Crumb codec at the existing compiler graph boundary.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use incan_frontend::checker_records::GraphNamespaceInterface;
use incan_frontend::loaf_index::LoafIndex;
use incan_frontend::package_paths::{PackageInterfaces, package_interfaces, package_interfaces_current};
use incan_frontend::typechecker::{
    CheckedNamespaceError, CheckedNamespaceInterface, ModuleDependencyInterface, NamespaceCell, TypeChecker,
};
#[cfg(test)]
use incan_frontend::typechecker::{NamespaceCell as Cell, NamespaceCrumb};
pub(super) use incan_frontend::typechecker::{to_atom, to_cell};
use incan_semantics_core::CanonicalSymbolId;
use internal_models_native::MappedView;
use sha2::{Digest, Sha256};

#[cfg(test)]
pub(super) struct CheckedNamespaceCrumb;

/// The schema is compiler-owned and immutable for this binary. Each record read still has a fresh codec budget.
static NAMESPACE_READER: LazyLock<Result<internal_models::PreparedNamespaceReader, String>> =
    LazyLock::new(internal_models::prepare_namespace_reader);

/// The process-wide prepared namespace reader, or the error its schema preparation failed with.
fn namespace_reader() -> Result<&'static internal_models::PreparedNamespaceReader, String> {
    NAMESPACE_READER.as_ref().map_err(Clone::clone)
}

/// Encode a checked namespace interface as its full Crumb interface and its semantic projection.
pub(super) fn publish(
    interface: &incan_frontend::typechecker::CheckedNamespaceInterface,
) -> Result<internal_models::NamespacePublication, String> {
    internal_models::publish_namespace_interface(&to_atom(interface.wire_value()?))
}

/// Store the checked namespace with dependency declarations named by their paths and the Loaf interfaces those paths
/// read. `source_package` keeps its own admitted declarations and spans without querying a dependency. A dependency
/// declaration without a path leaves the namespace positioned and is counted by its reason; a move in that dependency
/// then checks the module again.
pub(super) fn publish_stored(
    interface: &CheckedNamespaceInterface,
    checker: &TypeChecker,
    writer: &incan_frontend::package_paths::PackagePathWriter<'_>,
    source_package: Option<&str>,
) -> Result<(internal_models::NamespacePublication, PackageInterfaces), String> {
    let (root, libraries) = match interface.stored_wire_value(|identity| writer.path(identity), source_package) {
        Ok(stored) => stored,
        Err(CheckedNamespaceError::PackagePath(refusal)) => {
            refused_package_path(interface.module_name(), refusal.reason());
            (interface.wire_value()?, Default::default())
        }
        Err(error) => return Err(error.into()),
    };
    let publication = internal_models::publish_namespace_interface(&to_atom(root))?;
    let interfaces = package_interfaces(&checker.loaves, libraries.iter().map(String::as_str));
    Ok((publication, interfaces))
}

/// Trace a namespace stored or restored without its package paths, by the reason one was refused.
pub(super) fn refused_package_path(module: &str, reason: &'static str) {
    #[cfg(test)]
    REFUSED_PACKAGE_PATHS.with(|refused| refused.borrow_mut().push(reason));
    tracing::debug!(target: "incan::invocation", module, reason, "incan_rustc_driver::package_path_refused");
}

/// One resident declaration's immutable checked product and its installed dependency lookup tables.
#[derive(Debug)]
struct RetainedInterface {
    checked: CheckedNamespaceInterface,
    installed: OnceLock<Result<Arc<ModuleDependencyInterface>, String>>,
    /// The Loaf interfaces its package paths were resolved against; empty when it names no package declaration by
    /// path.
    package_interfaces: PackageInterfaces,
}

impl RetainedInterface {
    /// Keep the wire-level declaration and prepare the lookup tables only when a consumer needs them.
    fn new(checked: CheckedNamespaceInterface, package_interfaces: PackageInterfaces) -> Self {
        Self {
            checked,
            installed: OnceLock::new(),
            package_interfaces,
        }
    }

    /// Whether `loaves`, when known, still admit every Loaf this interface was resolved against.
    fn current_in(&self, loaves: Option<&LoafIndex>) -> bool {
        self.package_interfaces.is_empty()
            || loaves.is_some_and(|loaves| package_interfaces_current(loaves, &self.package_interfaces))
    }
}

impl GraphNamespaceInterface for RetainedInterface {
    /// Recognize the logical module before letting a checker observe its declarations.
    fn belongs_to(&self, name: &str, path: &[String]) -> bool {
        self.checked.belongs_to(name, path)
    }

    /// Share the same completed immutable tables for each consumer of the exact same checked namespace.
    fn installable(&self, _: &Arc<LoafIndex>) -> Result<Arc<ModuleDependencyInterface>, String> {
        self.installed
            .get_or_init(|| {
                let _trace =
                    tracing::trace_span!(target: "incan::invocation", "incan_rustc_driver::prepare_retained_interface",
                module = self.checked.module_name())
                    .entered();
                self.checked.installable().map_err(String::from)
            })
            .clone()
    }

    fn package_interfaces(&self) -> PackageInterfaces {
        self.package_interfaces.clone()
    }

    /// Return the immutable module facts under this interface's admitted identity.
    fn publication(
        &self,
        _: &Arc<LoafIndex>,
    ) -> Result<Option<Arc<incan_frontend::library_publication::ModulePublication>>, String> {
        Ok(self.checked.publication())
    }

    /// Derive only on library demand, sharing this namespace's one authenticated decode.
    fn derive_publication(
        &self,
        loaves: &Arc<LoafIndex>,
        program: &incan_frontend::ast::Program,
        package: &str,
        registry_path: Vec<String>,
        published_path: &[String],
    ) -> Result<Option<CheckedNamespaceInterface>, String> {
        self.checked
            .with_derived_publication(loaves, program, package, registry_path, published_path)
    }

    /// Lend the same checked nominal names used by ordinary library documentation validation.
    fn publication_type_info(
        &self,
        _: &Arc<LoafIndex>,
    ) -> Result<Option<Arc<incan_frontend::typechecker::TypeCheckInfo>>, String> {
        Ok(self.checked.publication_type_info())
    }

    fn lowering_member_owners(&self, _: &Arc<LoafIndex>) -> Result<BTreeMap<CanonicalSymbolId, String>, String> {
        Ok(self.checked.lowering_member_owners())
    }
}

/// Resident builds can consume the same physical namespace the compiler just published. Its full Crumb
/// digest includes documentation and positions as well as the semantic projection. A namespace that names package
/// declarations by path is served only while the Loaves it was resolved against are still the ones admitted, so an
/// entry is keyed by what its decode read: its bytes' digest and the interfaces of those Loaves. The same bytes
/// restored against two Loaf sets are two entries, so a process that alternates between them decodes each once; an
/// entry for a superseded Loaf is never served again, and the count and byte bounds below remove it, oldest first.
#[derive(Default)]
struct PublishedInterfaces {
    /// The entries of each digest, one per Loaf set its bytes were resolved against.
    entries: HashMap<[u8; 32], Vec<PublishedInterface>>,
    order: VecDeque<([u8; 32], PackageInterfaces)>,
    count: usize,
    wire_bytes: usize,
}

/// The immutable checked interface and its charge against the resident wire-byte budget.
struct PublishedInterface {
    interface: Arc<RetainedInterface>,
    wire_bytes: usize,
}

const MAX_WIRE_BYTES: usize = 96 * 1024 * 1024;
const MAX_INTERFACES: usize = 512;
static PUBLISHED: LazyLock<Mutex<PublishedInterfaces>> = LazyLock::new(Mutex::default);

impl PublishedInterfaces {
    /// Retain the checked interface under the digest and size of its complete encoded declaration and the Loaf
    /// interfaces it was resolved against.
    fn keep(&mut self, digest: [u8; 32], size: usize, interface: Arc<RetainedInterface>) {
        if size > MAX_WIRE_BYTES {
            return;
        }
        let resolved = &interface.package_interfaces;
        if self
            .entries
            .get(&digest)
            .is_some_and(|kept| kept.iter().any(|entry| entry.interface.package_interfaces == *resolved))
        {
            return;
        }
        while self.count >= MAX_INTERFACES || self.wire_bytes > MAX_WIRE_BYTES - size {
            let Some((oldest, resolved)) = self.order.pop_front() else {
                return;
            };
            self.remove(&oldest, &resolved);
        }
        self.order.push_back((digest, resolved.clone()));
        self.entries.entry(digest).or_default().push(PublishedInterface {
            interface,
            wire_bytes: size,
        });
        self.count += 1;
        self.wire_bytes += size;
    }

    /// Drop the entry of `digest` resolved against `resolved`.
    fn remove(&mut self, digest: &[u8; 32], resolved: &PackageInterfaces) {
        let Some(kept) = self.entries.get_mut(digest) else {
            return;
        };
        if let Some(position) = kept
            .iter()
            .position(|entry| entry.interface.package_interfaces == *resolved)
        {
            let entry = kept.swap_remove(position);
            self.count -= 1;
            self.wire_bytes -= entry.wire_bytes;
        }
        if kept.is_empty() {
            self.entries.remove(digest);
        }
    }

    /// The entry of `digest` that `loaves`, when known, still admit.
    fn current(&self, digest: &[u8; 32], loaves: Option<&LoafIndex>) -> Option<Arc<RetainedInterface>> {
        self.entries
            .get(digest)?
            .iter()
            .find(|entry| entry.interface.current_in(loaves))
            .map(|entry| Arc::clone(&entry.interface))
    }
}

/// Retain an interface in the process-wide cache.
fn insert(digest: [u8; 32], size: usize, interface: Arc<RetainedInterface>) {
    if let Ok(mut cache) = PUBLISHED.lock() {
        cache.keep(digest, size, interface);
    }
}

/// The successful publication consumed this validated interface and produced these exact bytes.
pub(super) fn remember_published(
    source: &str,
    bytes: &[u8],
    interface: CheckedNamespaceInterface,
    package_interfaces: PackageInterfaces,
    request_proof: bool,
) -> Result<(Vec<u8>, Arc<dyn GraphNamespaceInterface>), String> {
    let digest: [u8; 32] = Sha256::digest(bytes).into();
    let proof = if request_proof {
        internal_models::encode_namespace_proof(
            &source.to_owned(),
            CheckedNamespaceInterface::SCHEMA,
            interface.module_name(),
            interface.module_path(),
            &digest.to_vec(),
        )?
    } else {
        Vec::new()
    };
    let owned = Arc::new(RetainedInterface::new(interface, package_interfaces));
    insert(digest, bytes.len(), Arc::clone(&owned));
    Ok((proof, owned))
}

/// The owned decoded interface of a namespace already admitted in this process. One that names package declarations by
/// path is not served here, where no Loaves tell whether it is current; a checker restores it with its own.
pub(super) fn resident_interface(digest: &[u8; 32]) -> Option<Arc<dyn GraphNamespaceInterface>> {
    published(digest, None).map(|interface| interface as Arc<dyn GraphNamespaceInterface>)
}

/// The retained interface under `digest`, while the process-wide cache still holds it and, for one that names package
/// declarations by path, while `loaves` still admit the Loaves it was resolved against.
fn published(digest: &[u8; 32], loaves: Option<&LoafIndex>) -> Option<Arc<RetainedInterface>> {
    PUBLISHED.lock().ok()?.current(digest, loaves)
}

/// An admitted interface's bytes inside their authenticated namespace frame, with the identity the compiler's proof
/// records. The bytes are hashed, and the proof bound to them, only when a checker installs the interface or the worker
/// keeps it: an edit installs the few interfaces its checked modules import, not every unchanged namespace's.
#[derive(Debug)]
pub(super) struct EncodedInterface {
    name: String,
    path: Vec<String>,
    bytes: MappedView,
    source: String,
    proof: Vec<u8>,
    digest: OnceLock<[u8; 32]>,
    /// The declarations as the first consumer restored them against the session's Loaves, for every consumer that
    /// follows it: the checker, library publication and lowering read one decode.
    restored: OnceLock<Arc<RetainedInterface>>,
}

impl EncodedInterface {
    /// The bytes' digest, computed once.
    fn digest(&self) -> [u8; 32] {
        *self.digest.get_or_init(|| {
            #[cfg(test)]
            count_interface_digest();
            Sha256::digest(self.bytes.0.as_bytes()).into()
        })
    }

    /// The bytes' digest once the compiler's proof is bound to them: the proof's source, schema and identity are the
    /// ones admission read, and the object it names is these bytes.
    pub(super) fn verified_digest(&self) -> Result<[u8; 32], String> {
        let digest = self.digest();
        if !self.proof.is_empty() {
            let root = internal_models::read_namespace_proof(
                &self.proof,
                &self.source,
                CheckedNamespaceInterface::SCHEMA,
                &digest.to_vec(),
            )?;
            if root.name != self.name || root.path != self.path {
                return Err("checked namespace identity disagrees with the admitted root".into());
            }
        }
        Ok(digest)
    }
}

impl EncodedInterface {
    /// Authenticate the checked declaration revision once, resolving the package paths it names against the session's
    /// `loaves`, and share it with every later consumer. One unit's consumers load the same Loaves.
    fn checked_interface(&self, loaves: &Arc<LoafIndex>) -> Result<Arc<RetainedInterface>, String> {
        if let Some(restored) = self.restored.get() {
            return Ok(Arc::clone(restored));
        }
        let loaves = Some(loaves);
        let byte_count = self.bytes.0.as_bytes().len();
        let checked = restore_digest(byte_count, self.verified_digest()?, loaves, || {
            if byte_count > 64 * 1024 * 1024 {
                return Err("checked namespace exceeds its byte limit".into());
            }
            let root = internal_models::decode_prepared_namespace_view(namespace_reader()?, &self.bytes)?;
            restore_stored(to_cell(root)?, loaves)
        })?;
        if !checked.belongs_to(&self.name, &self.path) {
            return Err("checked namespace identity disagrees with the admitted root".into());
        }
        Ok(Arc::clone(self.restored.get_or_init(|| checked)))
    }
}

/// Restore a stored namespace, resolving each package path it names against `loaves`, with the Loaf interfaces it was
/// resolved against. A namespace that names package declarations by path is not restored without Loaves; one whose
/// path no longer resolves is counted by its reason, and its module is checked.
fn restore_stored(
    root: NamespaceCell,
    loaves: Option<&Arc<LoafIndex>>,
) -> Result<(CheckedNamespaceInterface, PackageInterfaces), String> {
    let resolver = std::cell::OnceCell::new();
    let libraries = std::cell::RefCell::new(std::collections::BTreeSet::new());
    let restored = CheckedNamespaceInterface::from_stored_wire_value(root, |path| {
        let loaves = loaves.ok_or(incan_frontend::package_paths::PackagePathRefusal::Unreadable(
            "a namespace naming package declarations is restored only with Loaves".into(),
        ))?;
        if let Some((library, _)) = path.package() {
            libraries.borrow_mut().insert(library.to_owned());
        }
        resolver
            .get_or_init(|| {
                let mut checker = TypeChecker::new();
                checker.set_loaves(Arc::clone(loaves));
                checker
            })
            .resolve_package_path(path)
    });
    let restored = match restored {
        Ok(restored) => restored,
        Err(CheckedNamespaceError::PackagePath(refusal)) => {
            refused_package_path("restored", refusal.reason());
            return Err(refusal.to_string());
        }
        Err(error) => return Err(error.into()),
    };
    let interfaces = match loaves {
        Some(loaves) => package_interfaces(loaves, libraries.borrow().iter().map(String::as_str)),
        None => Vec::new(),
    };
    Ok((restored, interfaces))
}

impl GraphNamespaceInterface for EncodedInterface {
    fn belongs_to(&self, name: &str, path: &[String]) -> bool {
        self.name == name && self.path == path
    }

    fn restore(&self, loaves: &Arc<LoafIndex>) -> Result<(), String> {
        self.checked_interface(loaves).map(drop)
    }

    fn installable(&self, loaves: &Arc<LoafIndex>) -> Result<Arc<ModuleDependencyInterface>, String> {
        self.checked_interface(loaves)?.installable(loaves)
    }

    fn package_interfaces(&self) -> PackageInterfaces {
        self.restored
            .get()
            .map(|restored| restored.package_interfaces.clone())
            .unwrap_or_default()
    }

    /// Decode the same admitted namespace once when the library publisher consumes its contribution.
    fn publication(
        &self,
        loaves: &Arc<LoafIndex>,
    ) -> Result<Option<Arc<incan_frontend::library_publication::ModulePublication>>, String> {
        self.checked_interface(loaves)?.publication(loaves)
    }

    /// Derive only on library demand, sharing this namespace's one authenticated decode.
    fn derive_publication(
        &self,
        loaves: &Arc<LoafIndex>,
        program: &incan_frontend::ast::Program,
        package: &str,
        registry_path: Vec<String>,
        published_path: &[String],
    ) -> Result<Option<CheckedNamespaceInterface>, String> {
        self.checked_interface(loaves)?
            .derive_publication(loaves, program, package, registry_path, published_path)
    }

    /// Lend the same checked nominal names used by ordinary library documentation validation.
    fn publication_type_info(
        &self,
        loaves: &Arc<LoafIndex>,
    ) -> Result<Option<Arc<incan_frontend::typechecker::TypeCheckInfo>>, String> {
        self.checked_interface(loaves)?.publication_type_info(loaves)
    }

    fn lowering_member_owners(&self, loaves: &Arc<LoafIndex>) -> Result<BTreeMap<CanonicalSymbolId, String>, String> {
        self.checked_interface(loaves)?.lowering_member_owners(loaves)
    }
}

/// The digest of an admitted interface's bytes: known when admission had to hash them, otherwise taken from the
/// interface when the worker keeps it.
#[derive(Debug)]
pub(super) enum InterfaceDigest {
    Known([u8; 32]),
    Deferred(Arc<EncodedInterface>),
}

impl InterfaceDigest {
    /// The digest, with the deferred interface's proof bound to its bytes first.
    pub(super) fn resolve(&self) -> Result<[u8; 32], String> {
        match self {
            Self::Known(digest) => Ok(*digest),
            Self::Deferred(interface) => interface.verified_digest(),
        }
    }
}

/// Graph selection supplies the compiler's physical identity proof, which names the module the interface belongs to;
/// the frame holding both was authenticated when it was read. Older rows without a proof recover the identity from
/// the full envelope. Installation independently verifies the declaration's own root.
pub(super) fn admit(
    source: &str,
    proof: &[u8],
    bytes: MappedView,
) -> Result<(Arc<dyn GraphNamespaceInterface>, InterfaceDigest), String> {
    if !proof.is_empty() {
        let root = internal_models_native::namespace_proof_identity(proof)?;
        let interface = Arc::new(EncodedInterface {
            name: root.name,
            path: root.path,
            bytes,
            source: source.to_owned(),
            proof: proof.to_vec(),
            digest: OnceLock::new(),
            restored: OnceLock::new(),
        });
        return Ok((
            Arc::clone(&interface) as Arc<dyn GraphNamespaceInterface>,
            InterfaceDigest::Deferred(interface),
        ));
    }
    #[cfg(test)]
    count_interface_digest();
    let digest = Sha256::digest(bytes.0.as_bytes()).into();
    if let Some(hit) = published(&digest, None) {
        return Ok((hit, InterfaceDigest::Known(digest)));
    }
    let root = internal_models::identify_prepared_namespace_view(
        namespace_reader()?,
        &bytes,
        CheckedNamespaceInterface::SCHEMA,
    )?;
    let interface = EncodedInterface {
        name: root.name,
        path: root.path,
        bytes,
        source: source.to_owned(),
        proof: Vec::new(),
        digest: OnceLock::from(digest),
        restored: OnceLock::new(),
    };
    Ok((Arc::new(interface), InterfaceDigest::Known(digest)))
}

#[cfg(test)]
thread_local! {
    static INTERFACE_DIGESTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Count one digest of an admitted interface's bytes on this thread.
#[cfg(test)]
fn count_interface_digest() {
    INTERFACE_DIGESTS.with(|count| count.set(count.get() + 1));
}

/// The admitted interfaces this thread has hashed.
#[cfg(test)]
fn interface_digests() -> usize {
    INTERFACE_DIGESTS.with(std::cell::Cell::get)
}

#[cfg(test)]
thread_local! {
    static RESIDENT_HITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static REFUSED_PACKAGE_PATHS: std::cell::RefCell<Vec<&'static str>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Count one restore this thread served from the resident set.
#[cfg(test)]
fn count_resident_hit() {
    RESIDENT_HITS.with(|count| count.set(count.get() + 1));
}

/// The restores this thread served from the resident set.
#[cfg(test)]
fn resident_hits() -> usize {
    RESIDENT_HITS.with(std::cell::Cell::get)
}

/// The resident interface published or restored under `digest` and still current in `loaves`, decoded and retained
/// only on a cache miss.
fn restore_digest(
    size: usize,
    digest: [u8; 32],
    loaves: Option<&Arc<LoafIndex>>,
    decode: impl FnOnce() -> Result<(CheckedNamespaceInterface, PackageInterfaces), String>,
) -> Result<Arc<RetainedInterface>, String> {
    if let Some(hit) = published(&digest, loaves.map(Arc::as_ref)) {
        #[cfg(test)]
        count_resident_hit();
        return Ok(hit);
    }
    let (checked, package_interfaces) = decode()?;
    let interface = Arc::new(RetainedInterface::new(checked, package_interfaces));
    insert(digest, size, Arc::clone(&interface));
    Ok(interface)
}

#[cfg(test)]
impl NamespaceCrumb for CheckedNamespaceCrumb {
    fn write(&self, root: Cell) -> Result<Vec<u8>, String> {
        internal_models::encode_namespace_interface(&to_atom(root))
    }

    fn read(&self, encoded: &[u8]) -> Result<Cell, String> {
        if encoded.len() > 64 * 1024 * 1024 {
            return Err("checked namespace exceeds its byte limit".into());
        }
        Ok(to_cell(internal_models::decode_prepared_namespace(
            namespace_reader()?,
            &encoded.to_vec(),
        )?)?)
    }
}

/// Restore an interface from its complete bytes, keyed by their SHA-256 digest, as an admitted page would.
#[cfg(test)]
fn restore(bytes: &[u8]) -> Result<Arc<RetainedInterface>, String> {
    restore_in(bytes, None)
}

/// Restore an interface from its complete bytes for a checker that loads `loaves`.
#[cfg(test)]
fn restore_in(bytes: &[u8], loaves: Option<&Arc<LoafIndex>>) -> Result<Arc<RetainedInterface>, String> {
    restore_digest(bytes.len(), Sha256::digest(bytes).into(), loaves, || {
        restore_stored(CheckedNamespaceCrumb.read(bytes)?, loaves)
    })
}

#[cfg(test)]
mod package_path_tests;

#[cfg(test)]
mod tests {
    use super::{CheckedNamespaceCrumb, GraphNamespaceInterface};
    use incan_frontend::typechecker::{CheckedNamespaceInterface, TypeChecker};

    /// The Loaves of a session that loads none, enough for a namespace that names no package declaration by path.
    pub(super) fn no_loaves() -> Result<std::sync::Arc<incan_frontend::loaf_index::LoafIndex>, String> {
        Ok(std::sync::Arc::new(
            incan_frontend::loaf_index::LoafIndex::new([]).map_err(|error| error.to_string())?,
        ))
    }

    /// Parse one namespace fixture through the ordinary frontend.
    fn program(source: &str) -> Result<incan_frontend::ast::Program, String> {
        let tokens = incan_frontend::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        incan_frontend::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))
    }

    /// Carry interface bytes through a graph namespace record, as a selected page does, and return the anchored view
    /// that admission reads in place.
    pub(super) fn view(bytes: &[u8]) -> Result<super::MappedView, String> {
        let value = internal_models::GraphNamespaceValue {
            entry_exit_status_known: true,
            invalid_exit_status: None,
            package_paths: Vec::new(),
            module: "domain".into(),
            interface: bytes.to_vec(),
            identity_proof: Vec::new(),
            stored_callable_evidence: Vec::new(),
            body_ir: vec![0],
            lowering_inputs: Vec::new(),
            package_roots: Vec::new(),
            call_reads: Vec::new(),
            call_reads_known: true,
        };
        let encoded = internal_models::encode_graph_namespace_value(&value).map_err(|error| format!("{error:?}"))?;
        internal_models::decode_owned_namespace_view(&encoded)
            .map(|record| record.interface)
            .map_err(|error| format!("{error:?}"))
    }

    /// Callable and nominal docs refresh their positioned products without changing imported checked meaning.
    #[test]
    fn documentation_changes_the_hover_product_and_preserves_checked_meaning() -> Result<(), String> {
        let loaves = no_loaves()?;
        /// Publish the same checked callable surface with independently edited prose or return type.
        fn publication(
            doc: &str,
            ty: &str,
            literal: &str,
        ) -> Result<(internal_models::NamespacePublication, Vec<String>), String> {
            let provider = program(&format!(
                "pub model Page:\n    \"\"\"{doc}\"\"\"\n    pub value: {ty}\n\n    pub def read(self) -> {ty}:\n        return self.value\n\npub def sample() -> {ty}:\n    \"\"\"{doc}\"\"\"\n    return {literal}\n"
            ))?;
            let path = vec!["domain".into()];
            let mut checker = TypeChecker::new();
            checker.set_current_module_path(Some(path.clone()));
            checker
                .check_program(&provider)
                .map_err(|errors| format!("{errors:?}"))?;
            let value = CheckedNamespaceInterface::from_checked("domain", &path, &provider, &checker)?
                .ok_or("missing checked namespace")?;
            let owners = value.lowering_member_owners().into_values().collect();
            let publication = super::publish(&value)?;
            super::remember_published("domain.incn", &publication.interface, value, Vec::new(), true)?;
            Ok((publication, owners))
        }
        let (before, before_owners) = publication("Blue doc.", "int", "24")?;
        let (moved, moved_owners) = publication("A longer documentation string for hover.", "int", "24")?;
        let (changed, _) = publication("Blue doc.", "str", "\"24\"")?;
        assert_ne!(before.interface, moved.interface);
        assert_eq!(before.semantic_interface, moved.semantic_interface);
        assert_ne!(before.semantic_interface, changed.semantic_interface);
        assert_eq!(before.semantic_interface.len(), 32);
        assert_eq!(before_owners.len(), 1);
        assert_eq!(before_owners, moved_owners);
        let original = super::restore(&before.interface)?;
        let moved_value = super::restore(&moved.interface)?;
        assert!(!std::sync::Arc::ptr_eq(&original, &moved_value));
        assert_eq!(original.checked.to_bytes(&CheckedNamespaceCrumb)?, before.interface);
        assert_eq!(moved_value.checked.to_bytes(&CheckedNamespaceCrumb)?, moved.interface);
        assert!(std::sync::Arc::ptr_eq(&moved_value, &super::restore(&moved.interface)?));
        let installed = moved_value.installable(&loaves)?;
        let second = super::restore(&moved.interface)?.installable(&loaves)?;
        assert!(std::sync::Arc::ptr_eq(&installed, &second));
        assert!(super::restore(&moved.interface[..moved.interface.len() - 1]).is_err());
        let mut warm = super::PublishedInterfaces::default();
        let size = super::MAX_WIRE_BYTES / super::MAX_INTERFACES;
        let key = |number: usize| {
            let mut digest = [0; 32];
            digest[..std::mem::size_of::<usize>()].copy_from_slice(&number.to_le_bytes());
            digest
        };
        for number in 0..super::MAX_INTERFACES {
            warm.keep(key(number), size, std::sync::Arc::clone(&original));
        }
        warm.keep(key(super::MAX_INTERFACES), size, std::sync::Arc::clone(&moved_value));
        assert_eq!(warm.entries.len(), super::MAX_INTERFACES);
        assert!(warm.wire_bytes <= super::MAX_WIRE_BYTES);
        assert!(!warm.entries.contains_key(&key(0)));
        assert_eq!(warm.count, super::MAX_INTERFACES);
        let kept = warm.current(&key(1), None).ok_or("warm declaration was evicted")?;
        assert!(std::sync::Arc::ptr_eq(&kept, &original));
        let edited = warm
            .current(&key(super::MAX_INTERFACES), None)
            .ok_or("edited declaration was not retained")?;
        assert!(std::sync::Arc::ptr_eq(&edited, &moved_value));
        Ok(())
    }

    /// An unchanged namespace is admitted by its frame and its compiler's identity proof without hashing its
    /// interface: the interface is hashed, and the proof checked against it, only when a checker installs it. An
    /// interface whose proof names another source, or whose bytes differ from the ones the proof names, is still
    /// refused there.
    #[test]
    fn an_interface_is_hashed_and_its_proof_checked_only_when_installed() -> Result<(), String> {
        let loaves = no_loaves()?;
        let provider = program(
            "pub model Line:\n    pub width: int\n\npub def width(line: Line) -> int:\n    return line.width\n",
        )?;
        let path = vec!["shapes".to_string()];
        let mut checker = TypeChecker::new();
        checker.set_current_module_path(Some(path.clone()));
        checker
            .check_program(&provider)
            .map_err(|errors| format!("{errors:?}"))?;
        let interface = CheckedNamespaceInterface::from_checked("shapes", &path, &provider, &checker)?
            .ok_or("missing provider interface")?;
        let bytes = interface.to_bytes(&CheckedNamespaceCrumb)?;
        let (proof, _) = super::remember_published("shapes.incn", &bytes, interface, Vec::new(), true)?;

        let before = super::interface_digests();
        let (admitted, _) = super::admit("shapes.incn", &proof, view(&bytes)?)?;
        assert!(admitted.belongs_to("shapes", &path));
        assert_eq!(
            super::interface_digests(),
            before,
            "admission hashed an interface no checker installed"
        );
        admitted.installable(&loaves)?;
        assert_eq!(super::interface_digests(), before + 1);

        let (renamed, _) = super::admit("renamed.incn", &proof, view(&bytes)?)?;
        assert!(
            renamed.installable(&loaves).is_err(),
            "a proof for another source was installed"
        );
        let (truncated, _) = super::admit("shapes.incn", &proof, view(&bytes[..bytes.len() - 1])?)?;
        assert!(
            truncated.installable(&loaves).is_err(),
            "bytes the proof does not name were installed"
        );
        Ok(())
    }

    /// Source declarations that the existing namespace ownership boundary admits, with public model members,
    /// borrowed parameter results, a public alias and inherited members for an independent library-mode comparison.
    fn publication_provider() -> Result<incan_frontend::ast::Program, String> {
        program(
            r#"
pub model Order:
    pub quantity: int
    pub labels: list[str] = []

    def tags(self, values: Borrowed[list[str]], marker: Owned[int] = 0) -> Borrowed[list[str]] from values:
        return values

pub def quantity(order: Order) -> int:
    return order.quantity

pub def labels(values: Borrowed[list[str]], marker: Owned[int] = 0) -> Borrowed[list[str]] from values:
    return values

pub read_labels = alias labels
measure = alias quantity

pub class Base:
    pub amount: int

    def score(self) -> int:
        return self.amount

pub class Child extends Base:
    pub label: str

def main() -> None:
    println("entry")
"#,
        )
    }

    /// Compare fresh library facts while retaining the callable identities of the checker that produced the stored
    /// bodies. A later package-mode check has different source identities and must not rename those producers.
    fn expected_publication_api(
        provider: &incan_frontend::ast::Program,
        source_checker: &TypeChecker,
        library_checker: &TypeChecker,
        path: Vec<String>,
    ) -> incan_frontend::api_metadata::CheckedApiMetadata {
        use incan_frontend::api_metadata::{ApiDeclaration, collect_checked_api_metadata};

        let source = collect_checked_api_metadata(provider, source_checker, path.clone());
        let mut expected = collect_checked_api_metadata(provider, library_checker, path);
        assert_eq!(expected.declarations.len(), source.declarations.len());
        for (published, producer) in expected.declarations.iter_mut().zip(source.declarations) {
            if let (ApiDeclaration::Function(published), ApiDeclaration::Function(producer)) = (published, producer) {
                assert_eq!(published.name, producer.name);
                assert!(producer.source_identity.is_some());
                assert_ne!(published.source_identity, producer.source_identity);
                published.source_identity = producer.source_identity;
            }
        }
        expected
    }

    /// Compare the independent library entry while retaining the source identity of the private entry's producer.
    ///
    /// The package-facing entry identity and every other field still come from the fresh library check. The stored
    /// producer identity must exist and differ from that fresh identity before it is retained for publication and
    /// reopening comparisons.
    fn expected_program_entry(
        provider: &incan_frontend::ast::Program,
        source_checker: &TypeChecker,
        library_checker: &TypeChecker,
        path: Vec<String>,
    ) -> Result<incan_frontend::library_manifest::ProgramEntryExport, String> {
        let producer_entry = incan_frontend::api_metadata::checked_program_entry(
            provider,
            source_checker,
            "some-scope/some-tool",
            path.clone(),
        )
        .ok_or("producer entry was absent")?;
        let mut expected_entry = incan_frontend::api_metadata::checked_program_entry(
            provider,
            library_checker,
            "some-scope/some-tool",
            path,
        )
        .ok_or("independent library entry was absent")?;
        assert!(producer_entry.function.source_identity.is_some());
        assert_ne!(
            expected_entry.function.source_identity,
            producer_entry.function.source_identity
        );
        expected_entry.function.source_identity = producer_entry.function.source_identity;
        Ok(expected_entry)
    }

    /// Downstream uses the restored namespace with an empty provider AST. Only the value the real compiler
    /// published can supply the callable, its model, the field type and the initializer's ownership proof. Library
    /// projection and reopening retain the private entry's original producer identity too.
    #[test]
    fn checked_namespace_crumb_installs_for_an_ordinary_consumer() -> Result<(), String> {
        let loaves = no_loaves()?;
        let provider = publication_provider()?;
        let path = vec!["domain".to_string()];
        let mut checker = TypeChecker::new();
        checker.set_current_module_path(Some(path.clone()));
        checker
            .check_program(&provider)
            .map_err(|errors| format!("{errors:?}"))?;
        // A fresh library request checks with a package, unlike the program that produced the stored row.
        let mut library_checker = TypeChecker::new();
        library_checker.set_current_module_path(Some(path.clone()));
        library_checker.set_current_package_identity(Some("some-scope/some-tool".into()));
        library_checker
            .check_program(&provider)
            .map_err(|errors| format!("{errors:?}"))?;
        let original = CheckedNamespaceInterface::from_checked("domain", &path, &provider, &checker)?
            .ok_or("missing provider interface")?;
        let codec = CheckedNamespaceCrumb;
        let bytes = original.to_bytes(&codec)?;
        let (without_proof, _) = super::remember_published("domain.incn", &bytes, original.clone(), Vec::new(), false)?;
        assert!(without_proof.is_empty());
        let (proof, _) = super::remember_published("domain.incn", &bytes, original, Vec::new(), true)?;
        let truncated = &bytes[..bytes.len() - 1];
        let (selected, _) = super::admit("domain.incn", &proof, view(&bytes)?)?;
        // A proof for another source, or bytes the proof does not name, are refused where the interface is installed.
        assert!(
            super::admit("renamed.incn", &proof, view(&bytes)?)?
                .0
                .installable(&loaves)
                .is_err()
        );
        assert!(
            super::admit("domain.incn", &proof, view(truncated)?)?
                .0
                .installable(&loaves)
                .is_err()
        );
        assert!(super::admit("domain.incn", &proof[..proof.len() - 1], view(&bytes)?).is_err());
        let (unproved, _) = super::admit("domain.incn", &[], view(&bytes)?)?;
        assert!(unproved.belongs_to("domain", &path));
        assert!(selected.belongs_to("domain", &path));
        assert!(!selected.belongs_to("domain", &["other".into()]));
        assert!(!selected.belongs_to("other", &path));
        assert!(super::admit("domain.incn", &[], view(truncated)?).is_err());
        let restored = CheckedNamespaceInterface::from_bytes(&bytes, &codec)?;
        assert_eq!(restored.to_bytes(&codec)?, bytes);
        assert!(CheckedNamespaceInterface::from_bytes(&bytes[..bytes.len() - 1], &codec).is_err());
        assert!(CheckedNamespaceInterface::from_bytes(br#"{"schema":6,"module_name":"domain"}"#, &codec).is_err());
        // A program publishes only source facts. A later library request derives its contribution from the
        // admitted row; completing and reopening that row serves the next request without another projection.
        assert!(selected.publication(&loaves)?.is_none());
        let derived = restored
            .derive_publication(
                &loaves,
                &provider,
                "some-scope/some-tool",
                vec!["domain".into()],
                &["domain".into()],
            )?
            .ok_or("source facts did not yield a contribution")?;
        let contribution = derived.publication().ok_or("derived contribution was absent")?;
        assert_eq!(contribution.package, "some-scope/some-tool");
        let expected_api = expected_publication_api(&provider, &checker, &library_checker, path.clone());
        assert_eq!(contribution.api, expected_api);
        let expected_entry = expected_program_entry(&provider, &checker, &library_checker, path.clone())?;
        assert_eq!(contribution.program_entry.as_ref(), Some(&expected_entry));
        // Source signatures name the checker that produced the bodies. A different package-mode check can have a
        // different nominal signature; projection must preserve the admitted producer rather than rename it.
        let expected = incan_frontend::library_exports::collect_checked_public_exports(&provider, &checker);
        assert_eq!(contribution.exports.len(), expected.len());
        for (export, source) in contribution.exports.iter().zip(&expected) {
            assert_eq!(export.identity.canonical, source.identity.canonical);
            assert_eq!(export.identity.source_signature, source.identity.source_signature);
        }
        assert_eq!(
            incan_frontend::library_manifest::LibraryManifest::from_checked_exports(
                "some-scope/some-tool",
                "0.1.0",
                &contribution.exports
            ),
            incan_frontend::library_manifest::LibraryManifest::from_checked_exports(
                "some-scope/some-tool",
                "0.1.0",
                &expected
            ),
        );
        drop(contribution);
        let derived_bytes = derived.to_bytes(&codec)?;
        let reopened = CheckedNamespaceInterface::from_bytes(&derived_bytes, &codec)?;
        let reopened_contribution = reopened.publication().ok_or("reopened contribution was absent")?;
        assert_eq!(reopened_contribution.api, expected_api);
        assert_eq!(reopened_contribution.program_entry.as_ref(), Some(&expected_entry));
        assert_eq!(reopened.to_bytes(&codec)?, derived_bytes);
        assert!(
            reopened
                .with_derived_publication(&loaves, &provider, "some-scope/some-tool", vec![], &[])?
                .is_none()
        );
        let mut consumer = TypeChecker::new();
        consumer.set_current_module_path(Some(vec!["app".into()]));
        consumer.register_dependency_module_path_segments("domain", path);
        consumer.select_dependency_interfaces(vec![selected.installable(&loaves)?]);
        let source = program(
            "from domain import Order, quantity\n\npub def total(seed: Borrowed[int]) -> int:\n    order = Order(quantity=seed)\n    return quantity(order)\n",
        )?;
        consumer
            .check_with_imports(&source, &[("domain", &program("")?)])
            .map_err(|errors| format!("{errors:?}"))
    }
}
