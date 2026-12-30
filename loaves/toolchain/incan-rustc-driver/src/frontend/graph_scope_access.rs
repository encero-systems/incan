//! Open only the nominal scopes and executable items selected by executable restoration in one pinned request.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, mpsc};
use std::thread::{self, JoinHandle};

use incan_frontend::checker_records::{ExecutableScopeWitness, NamespacePlanningError};
use incan_frontend::package_paths::{AdoptedTables, PackagePathResolver};
use incan_frontend::typechecker::executable_frames::{
    ExecutableItemAddress, ExecutableItemDemand, ExecutableItemSupply, ItemBytes, open_mapped_graph_executable_scope,
};
use incan_semantics_core::body_ir::SharedIdentities;
use internal_models::{ExecutableSnapshot, PreparedWireReader};

use crate::byte_lengths::recorded_length;

/// Freeze the authored scope dictionary for all mapped reads in this compiler process.
static EXECUTABLE_SCOPES: LazyLock<Result<PreparedWireReader, String>> =
    LazyLock::new(internal_models::prepare_executable_scope_reader);

/// Request-owned scope authority and the immutable checked bindings already restored under it.
#[derive(Default)]
pub(super) struct GraphScopeAccess {
    request: PathBuf,
    bakery: Option<PathBuf>,
    state: Mutex<ScopeState>,
    /// The request's one resolver of package paths, bound with its Loaves before any value is read.
    resolver: std::sync::OnceLock<Arc<PackagePathResolver>>,
}

#[derive(Default)]
struct ScopeState {
    reader: Option<Result<ScopeReader, NamespacePlanningError>>,
    decoded: HashMap<String, HashMap<String, ScopeValue>>,
    /// Each module's items this request has read, by digest, kept as long as its scopes are. At most it holds the
    /// items of the modules read, which is what the namespace records held before they were split into items.
    items: HashMap<String, HashMap<String, ItemBytes>>,
}

struct ScopeAddress {
    module: String,
    digest: String,
}

struct RetainedScope {
    revision: Option<Vec<u8>>,
    bindings: SharedIdentities,
    tables: Option<AdoptedTables>,
}

/// The immutable bindings and the authenticated frame that supplied them in a pinned snapshot, with the package path
/// table they were read through.
#[derive(Clone)]
struct ScopeValue {
    revision: Vec<u8>,
    bindings: SharedIdentities,
    tables: Option<AdoptedTables>,
}

/// Keep the thread-bound Incan lease with its owner. Compiler workers share only the resulting immutable bindings.
struct ScopeReader {
    requests: Option<mpsc::SyncSender<ScopeRequest>>,
    owner: Option<JoinHandle<()>>,
}

/// What the compiler's only snapshot-owning thread opens for one demand of a module: a scope, items, or both,
/// answered together, with the reply channel of its reader.
struct ScopeRequest {
    /// Keep the asking consumer's diagnostic parent across the snapshot thread boundary.
    parent: tracing::Span,
    module: String,
    scope: Option<(String, Option<RetainedScope>)>,
    resolver: Option<Arc<PackagePathResolver>>,
    items: Vec<String>,
    reply: mpsc::Sender<Result<Opened, NamespacePlanningError>>,
}

/// One request's opened scope and the authenticated bytes of its items, in its order.
struct Opened {
    scope: Option<ScopeValue>,
    items: Vec<ItemBytes>,
}

impl ScopeReader {
    /// Start one lazy reader for the request's exact graph. Opening the snapshot here keeps its lease on this thread.
    fn start(request: PathBuf, bakery: Option<PathBuf>) -> Result<Self, NamespacePlanningError> {
        let (requests, queries) = mpsc::sync_channel(0);
        let parent = tracing::Span::current();
        let owner = thread::Builder::new()
            .name("incan-executable-scopes".to_owned())
            .spawn(move || {
                let snapshot = parent.in_scope(|| open_snapshot(&request, bakery.as_deref()));
                drop(parent);
                // Every read below is one store request for as long as the lease is held: a segment is mapped once
                // and a frame is authenticated once.
                internal_models::hold_executable_reads();
                for ScopeRequest {
                    parent,
                    module,
                    scope,
                    resolver,
                    items,
                    reply,
                } in queries
                {
                    let opened = parent.in_scope(|| {
                        snapshot
                            .as_ref()
                            .map_err(|detail| NamespacePlanningError::Admission(detail.clone()))
                            .and_then(|selected| Self::open(selected, module, scope, resolver.as_ref(), &items))
                    });
                    let _ = reply.send(opened);
                }
                internal_models::release_executable_reads();
            })
            .map_err(|error| {
                NamespacePlanningError::Admission(format!("cannot start executable scope reader: {error}"))
            })?;
        Ok(Self {
            requests: Some(requests),
            owner: Some(owner),
        })
    }

    /// Open one request's scope and items from the pinned snapshot.
    fn open(
        snapshot: &ExecutableSnapshot,
        module: String,
        scope: Option<(String, Option<RetainedScope>)>,
        resolver: Option<&Arc<PackagePathResolver>>,
        items: &[String],
    ) -> Result<Opened, NamespacePlanningError> {
        let items = items
            .iter()
            .map(|digest| Self::open_item(snapshot, &module, digest))
            .collect::<Result<_, _>>()?;
        let scope = scope
            .map(|(digest, retained)| Self::open_scope(snapshot, &ScopeAddress { module, digest }, retained, resolver))
            .transpose()?;
        Ok(Opened { scope, items })
    }

    /// Select one item by its digest and copy its authenticated bytes out of the snapshot.
    fn open_item(
        snapshot: &ExecutableSnapshot,
        module: &String,
        digest: &String,
    ) -> Result<ItemBytes, NamespacePlanningError> {
        let _open = tracing::trace_span!(
            target: "incan::invocation", "incan_rustc_driver::open_executable_item",
            module = module.as_str(), digest = digest.as_str(),
        )
        .entered();
        let selected =
            internal_models::select_executable_item(snapshot, module, digest).map_err(NamespacePlanningError::from)?;
        let view = selected
            .value
            .as_ref()
            .ok_or_else(|| NamespacePlanningError::Projection("item selection omitted its opened value".into()))?;
        if selected.value_digest != *digest {
            return Err(NamespacePlanningError::Admission(
                "checked executable item disagrees with its selected digest".into(),
            ));
        }
        tracing::trace!(target: "incan::invocation", bytes = view.0.len(), "executable item opened");
        Ok(internal_models_native::executable_item_bytes(view).into())
    }

    /// Bind retained data to the current index selection, opening scope bytes only when their proof is unavailable.
    fn open_scope(
        snapshot: &ExecutableSnapshot,
        address: &ScopeAddress,
        retained: Option<RetainedScope>,
        resolver: Option<&Arc<PackagePathResolver>>,
    ) -> Result<ScopeValue, NamespacePlanningError> {
        // Bindings held from an earlier read name the declarations their table resolved to then; when it resolves
        // otherwise now, or is not known, they are read again.
        let retained = retained.filter(|retained| match (&retained.tables, resolver) {
            (Some(tables), Some(resolver)) => resolver.current(tables),
            (Some(tables), None) => tables.paths.is_empty(),
            (None, _) => false,
        });
        let prior = retained.as_ref().map_or(&None, |scope| &scope.revision);
        let selected = internal_models::select_executable_scope(snapshot, &address.module, &address.digest, prior)
            .map_err(NamespacePlanningError::from)?;
        let (bindings, tables) = match (&selected.value, retained) {
            (None, Some(retained)) => (retained.bindings, retained.tables),
            (Some(_), Some(retained)) => (
                authenticate_retained_scope(&selected.value_digest, &address.digest, retained.bindings)
                    .map_err(NamespacePlanningError::Admission)?,
                retained.tables,
            ),
            (Some(_), None) => {
                let reader = EXECUTABLE_SCOPES
                    .as_ref()
                    .map_err(|detail| NamespacePlanningError::Admission(detail.clone()))?;
                let open = || open_mapped_graph_executable_scope(reader, &selected, &address.module, &address.digest);
                match resolver {
                    Some(resolver) => match resolver.read(open) {
                        Ok((bindings, tables)) => (bindings?, Some(tables)),
                        Err(incan_frontend::typechecker::CheckedNamespaceError::PackagePath(refusal)) => {
                            return Err(NamespacePlanningError::PackagePath(refusal));
                        }
                        Err(error) => return Err(NamespacePlanningError::Projection(error.to_string())),
                    },
                    None => (open()?, None),
                }
            }
            (None, None) => {
                return Err(NamespacePlanningError::Projection(
                    "scope selection omitted its opened value".into(),
                ));
            }
        };
        Ok(ScopeValue {
            revision: selected.revision,
            bindings,
            tables,
        })
    }

    /// Ask the snapshot owner to open a module's scope, items, or both, in one request.
    fn ask(
        &self,
        module: &str,
        scope: Option<(String, Option<RetainedScope>)>,
        resolver: Option<Arc<PackagePathResolver>>,
        items: Vec<String>,
    ) -> Result<Opened, NamespacePlanningError> {
        let (reply, result) = mpsc::channel();
        self.requests
            .as_ref()
            .ok_or_else(|| NamespacePlanningError::Admission("the executable scope reader is closed".into()))?
            .send(ScopeRequest {
                parent: tracing::Span::current(),
                module: module.to_owned(),
                scope,
                resolver,
                items,
                reply,
            })
            .map_err(|_| NamespacePlanningError::Admission("the executable scope reader stopped".into()))?;
        result
            .recv()
            .map_err(|_| NamespacePlanningError::Admission("the executable scope reader stopped".into()))?
    }
}

impl ScopeState {
    /// Answer a demand from this request's held items and scopes, calling `open` once for whatever is not held, and
    /// keep what it returns.
    fn supply(
        &mut self,
        source: &str,
        demand: ExecutableItemDemand<'_>,
        open: impl FnOnce(&mut Self, Option<String>, Vec<String>) -> Result<Opened, NamespacePlanningError>,
    ) -> Result<ExecutableItemSupply, NamespacePlanningError> {
        let held_scope = demand
            .scope
            .and_then(|digest| Some(Arc::clone(&self.decoded.get(source)?.get(digest)?.bindings)));
        let wanted_scope = demand.scope.filter(|_| held_scope.is_none()).map(str::to_owned);
        let held = self.items.get(source);
        let mut wanted: Vec<String> = Vec::new();
        for address in &demand.items {
            if !held.is_some_and(|items| items.contains_key(&address.digest)) && !wanted.contains(&address.digest) {
                wanted.push(address.digest.clone());
            }
        }
        let mut scope = held_scope;
        if wanted_scope.is_some() || !wanted.is_empty() {
            let opened = open(self, wanted_scope.clone(), wanted.clone())?;
            if opened.items.len() != wanted.len() || opened.scope.is_some() != wanted_scope.is_some() {
                return Err(NamespacePlanningError::Projection(
                    "executable item request does not match its demand".into(),
                ));
            }
            let module = self.items.entry(source.to_owned()).or_default();
            module.extend(wanted.into_iter().zip(opened.items));
            if let (Some(digest), Some(value)) = (wanted_scope, opened.scope) {
                scope = Some(Arc::clone(&value.bindings));
                self.decoded.entry(source.to_owned()).or_default().insert(digest, value);
            }
        }
        let held = self.items.get(source);
        let items = demand
            .items
            .iter()
            .map(|address| {
                held.and_then(|items| items.get(&address.digest))
                    .map(Arc::clone)
                    .ok_or_else(|| NamespacePlanningError::Projection("executable item request omitted an item".into()))
            })
            .collect::<Result<_, _>>()?;
        Ok(ExecutableItemSupply { items, scope })
    }
}

impl Drop for ScopeReader {
    /// Disconnect the request channel and release the lease on its owning thread before leaving the request.
    fn drop(&mut self) {
        drop(self.requests.take());
        if let Some(owner) = self.owner.take() {
            let _ = owner.join();
        }
    }
}

impl std::fmt::Debug for GraphScopeAccess {
    /// Describe the authority without opening the snapshot or formatting its cached bindings.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("GraphScopeAccess")
            .field("request", &self.request)
            .finish_non_exhaustive()
    }
}

impl GraphScopeAccess {
    /// Refuse an explicit request for another executable format before consulting resident records.
    pub(super) fn validate_format(request: &Path) -> Result<(), String> {
        const FORMAT: &[u8] = b"incan.graph.checked-executable/1";
        let path = request.join("executable-graph-format");
        let file = match std::fs::File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                return Err(format!(
                    "cannot open executable graph format {}: {error}",
                    path.display()
                ));
            }
        };
        let mut bytes = Vec::new();
        file.take(recorded_length(FORMAT.len()) + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| format!("cannot read executable graph format {}: {error}", path.display()))?;
        if bytes != FORMAT {
            return Err("unsupported selected executable graph format".into());
        }
        Ok(())
    }

    /// Bind the request's graph anchor lazily. A metadata-only route never opens a scope snapshot.
    pub(super) fn new(request: &Path, bakery: Option<&Path>) -> Self {
        Self {
            request: request.to_owned(),
            bakery: bakery.map(Path::to_owned),
            ..Self::default()
        }
    }

    /// Keep the request's one resolver of package paths, the one its graph body records made against its Loaves; the
    /// first one given stays for this access.
    pub(super) fn bind_resolver(&self, resolver: &Arc<PackagePathResolver>) {
        self.resolver.get_or_init(|| Arc::clone(resolver));
    }

    /// The request's resolver of package paths, once its Loaves are bound.
    pub(super) fn resolver(&self) -> Option<&Arc<PackagePathResolver>> {
        self.resolver.get()
    }

    /// Share one checked scope per module and complete digest for the lifetime of this request.
    pub(super) fn resolve(
        &self,
        source: &str,
        digest: &str,
        reason: &str,
    ) -> Result<SharedIdentities, NamespacePlanningError> {
        self.select(source, digest, None, reason).map(|scope| scope.bindings)
    }

    /// Keep the scope's checked bindings and exact selected frame for subsequent resident namespace admissions.
    pub(super) fn resolve_witness(&self, source: &str, digest: &str) -> Result<ExecutableScopeWitness, String> {
        let scope = self.select(source, digest, None, "namespace executable requested")?;
        Ok(ExecutableScopeWitness {
            digest: digest.to_owned(),
            revision: Some(scope.revision),
            bindings: scope.bindings,
            tables: scope.tables,
        })
    }

    /// Authenticate resident bindings under this request's snapshot and share them with any other selected owner.
    pub(super) fn reuse(&self, source: &str, witness: &mut ExecutableScopeWitness) -> Result<(), String> {
        let retained = RetainedScope {
            revision: witness.revision.take(),
            bindings: Arc::clone(&witness.bindings),
            tables: witness.tables.take(),
        };
        let scope = self.select(
            source,
            &witness.digest,
            Some(retained),
            "resident namespace executable requested",
        )?;
        witness.revision = Some(scope.revision);
        witness.bindings = scope.bindings;
        witness.tables = scope.tables;
        Ok(())
    }

    /// Open one selected read's items and its owner's scope in one request to the snapshot owner. An item or a scope
    /// this request already holds is not asked for again, so a read whose parts are all held makes no request.
    pub(super) fn fetch(
        &self,
        source: &str,
        demand: ExecutableItemDemand<'_>,
        reason: &str,
    ) -> Result<ExecutableItemSupply, NamespacePlanningError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| NamespacePlanningError::Admission("executable scope cache is poisoned".into()))?;
        state.supply(source, demand, |state, scope, items| {
            let _restore = tracing::trace_span!(
                target: "incan::invocation", "incan_rustc_driver::restore_executable_items",
                module = source, items = items.len(), scope = scope.is_some(), reason,
            )
            .entered();
            Self::reader(state, &self.request, &self.bakery)?.ask(
                source,
                scope.map(|digest| (digest, None)),
                self.resolver.get().cloned(),
                items,
            )
        })
    }

    /// Open every item a whole namespace restore names, in one request to the snapshot owner.
    pub(super) fn items(
        &self,
        source: &str,
        addresses: &[ExecutableItemAddress],
    ) -> Result<Vec<ItemBytes>, NamespacePlanningError> {
        let demand = ExecutableItemDemand {
            items: addresses.iter().collect(),
            scope: None,
        };
        Ok(self.fetch(source, demand, "namespace executable restored")?.items)
    }

    /// Start the request's one snapshot reader at its first use.
    fn reader<'a>(
        state: &'a mut ScopeState,
        request: &Path,
        bakery: &Option<PathBuf>,
    ) -> Result<&'a ScopeReader, NamespacePlanningError> {
        state
            .reader
            .get_or_insert_with(|| ScopeReader::start(request.to_owned(), bakery.clone()))
            .as_ref()
            .map_err(Clone::clone)
    }

    /// Open and authenticate an immutable scope only once per request. A resident value already has its typed bindings.
    fn select(
        &self,
        source: &str,
        digest: &str,
        retained: Option<RetainedScope>,
        reason: &str,
    ) -> Result<ScopeValue, NamespacePlanningError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| NamespacePlanningError::Admission("executable scope cache is poisoned".into()))?;
        if let Some(value) = state.decoded.get(source).and_then(|scopes| scopes.get(digest)) {
            join(&value.tables);
            return Ok(value.clone());
        }
        let _restore = tracing::trace_span!(
            target: "incan::invocation", "incan_rustc_driver::restore_executable_scope",
            module = source, digest, reason, resident = retained.is_some(),
        )
        .entered();
        let asked = Self::reader(&mut state, &self.request, &self.bakery)?.ask(
            source,
            Some((digest.to_owned(), retained)),
            self.resolver.get().cloned(),
            Vec::new(),
        );
        if let Err(NamespacePlanningError::PackagePath(refusal)) = &asked {
            // The scope was read on the snapshot's thread: its refusal refuses the read this one serves.
            incan_frontend::package_paths::join_read(Err(refusal));
        }
        let scope = asked?
            .scope
            .ok_or_else(|| NamespacePlanningError::Projection("scope request omitted its scope".into()))?;
        join(&scope.tables);
        state
            .decoded
            .entry(source.to_owned())
            .or_default()
            .insert(digest.to_owned(), scope.clone());
        Ok(scope)
    }
}

/// Count a scope's tables, read on the snapshot's thread, in the read open on this one.
fn join(tables: &Option<AdoptedTables>) {
    if let Some(tables) = tables {
        incan_frontend::package_paths::join_read(Ok(tables));
    }
}

/// Compare the complete value digest the store authenticated at this exact key with the resident binding owner.
fn authenticate_retained_scope(
    observed: &str,
    digest: &str,
    bindings: SharedIdentities,
) -> Result<SharedIdentities, String> {
    let _verify = tracing::trace_span!(
        target: "incan::invocation", "incan_rustc_driver::authenticate_resident_executable_scope",
    )
    .entered();
    if observed != digest {
        return Err("checked executable scope disagrees with its selected digest".into());
    }
    Ok(bindings)
}

/// Open the manifest and lease once on the scope reader thread, using the request's authenticated view.
fn open_snapshot(request: &Path, bakery: Option<&Path>) -> Result<ExecutableSnapshot, String> {
    let _open = tracing::trace_span!(
        target: "incan::invocation", "incan_rustc_driver::open_executable_graph_snapshot",
    )
    .entered();
    const MAX_DESCRIPTOR: u64 = 65_536;
    let bakery = bakery
        .and_then(Path::to_str)
        .ok_or("executable scopes require a UTF-8 Bakery anchor")?;
    let path = request.join(internal_models::reopen_selection_name());
    let input = std::fs::File::open(&path)
        .map_err(|error| format!("cannot open executable scope snapshot {}: {error}", path.display()))?;
    let described = input
        .metadata()
        .map_err(|error| format!("cannot inspect executable scope snapshot {}: {error}", path.display()))?;
    if !described.is_file() {
        return Err("executable scope snapshot is not a regular file".into());
    }
    let mut encoded = Vec::new();
    input
        .take(MAX_DESCRIPTOR + 1)
        .read_to_end(&mut encoded)
        .map_err(|error| format!("cannot read executable scope snapshot {}: {error}", path.display()))?;
    if recorded_length(encoded.len()) > MAX_DESCRIPTOR {
        return Err("executable scope snapshot exceeds its byte limit".into());
    }
    internal_models::reopen_executable_snapshot(&bakery.to_owned(), &encoded)
}

#[cfg(test)]
mod tests {
    use super::{Opened, ScopeState, ScopeValue, authenticate_retained_scope};
    use incan_frontend::typechecker::executable_frames::{ExecutableItemAddress, ExecutableItemDemand, ItemBytes};
    use incan_semantics_core::body_ir::SharedIdentities;
    use sha2::{Digest, Sha256};
    use std::sync::Arc;

    /// The resident route keeps the existing bindings only when the selected bytes match their record digest.
    #[test]
    fn resident_scope_authentication_reuses_the_original_map() -> Result<(), String> {
        let bytes = b"exact admitted scope";
        let digest = hex::encode(Sha256::digest(bytes));
        let bindings = SharedIdentities::default();
        let restored = authenticate_retained_scope(&digest, &digest, Arc::clone(&bindings))?;
        assert!(Arc::ptr_eq(&restored, &bindings));
        let replaced = hex::encode(Sha256::digest(b"replaced scope frame"));
        assert!(authenticate_retained_scope(&replaced, &digest, bindings).is_err());
        Ok(())
    }

    /// Reading every body of a module asks the snapshot owner at most once per item, the owner's scope traveling in
    /// the first request; reading them all again asks nothing.
    #[test]
    fn a_repeat_body_read_makes_no_request() -> Result<(), String> {
        let addresses: Vec<ExecutableItemAddress> = (0..4)
            .map(|index| ExecutableItemAddress {
                kind: b"ibody_".to_vec(),
                digest: hex::encode(Sha256::digest(format!("body {index}"))),
            })
            .collect();
        let scope = hex::encode(Sha256::digest(b"scope"));
        let mut state = ScopeState::default();
        let requests = std::cell::Cell::new(0);
        let read_all = |state: &mut ScopeState| -> Result<(), String> {
            for address in &addresses {
                let demand = ExecutableItemDemand {
                    items: vec![address],
                    scope: Some(&scope),
                };
                let supplied = state
                    .supply("src/main.incn", demand, |_, scope, items| {
                        requests.set(requests.get() + 1);
                        Ok(Opened {
                            scope: scope.map(|_| ScopeValue {
                                revision: Vec::new(),
                                bindings: SharedIdentities::default(),
                                tables: None,
                            }),
                            items: items.iter().map(|digest| ItemBytes::from(digest.as_bytes())).collect(),
                        })
                    })
                    .map_err(String::from)?;
                assert_eq!(supplied.items.len(), 1);
                assert_eq!(&*supplied.items[0], address.digest.as_bytes());
                assert!(supplied.scope.is_some());
            }
            Ok(())
        };
        read_all(&mut state)?;
        assert_eq!(requests.get(), addresses.len());
        read_all(&mut state)?;
        assert_eq!(
            requests.get(),
            addresses.len(),
            "a held item or scope was asked for again"
        );
        // A second module owns its own selection even when two consumers ask for identical item bytes together.
        let demand = ExecutableItemDemand {
            items: vec![&addresses[0], &addresses[0]],
            scope: Some(&scope),
        };
        let supplied = state
            .supply("src/second.incn", demand, |_, scope, items| {
                assert_eq!(items.len(), 1, "one demand opened a duplicated item twice");
                assert!(scope.is_some(), "another module reused the first module's scope");
                Ok(Opened {
                    scope: scope.map(|_| ScopeValue {
                        revision: Vec::new(),
                        bindings: SharedIdentities::default(),
                        tables: None,
                    }),
                    items: items.iter().map(|digest| ItemBytes::from(digest.as_bytes())).collect(),
                })
            })
            .map_err(String::from)?;
        assert_eq!(supplied.items.len(), 2);
        assert!(Arc::ptr_eq(&supplied.items[0], &supplied.items[1]));
        Ok(())
    }
}
