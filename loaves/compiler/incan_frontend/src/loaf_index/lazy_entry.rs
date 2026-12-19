//! Demand loading behind an admitted, generation-bound inventory. Summaries contain only facts derived from the
//! ordinary manifest reader; an unavailable summary takes that reader again rather than guessing at absent facts.

use incan_loaf_names::artifact_stem;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use internal_models_native::library_declaration_rows::LibraryDeclarationKey;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::demand_journal::{DemandJournal, DemandKind};
use super::manifest_input::compiler_generation;
use super::manifest_input::{self, Generation, generation};
use super::namespace_members::{NamespaceDirectory, NamespaceMemberSelection, PublicNamespaceRecord};
use super::{LIBRARY_MANIFEST_EXTENSION, LoafArtifact, LoafEntry, LoafIdentity, LoafIndexError, LoafNamespace};
use crate::api_metadata::ApiDeclaration;
use crate::library_manifest::capabilities::Contributions;
use crate::library_manifest::compiler_records::RecordFamily;
use crate::library_manifest::executable_surface::{ExecutableSurface, runtime_bindings};
use crate::library_manifest::fact_set::FACT_SET_EXTENSION;
use crate::library_manifest::install_record::{
    INSTALL_RECORD_SCHEMA, LoafInstallRecord, PathExecutableValues, PathInstallFacts,
};
use crate::library_manifest::type_scope::ModuleTypeScope;
use crate::library_manifest::{
    CanonicalIdentityOriginExport, ExportIdentityKind, LIBRARY_MANIFEST_FORMAT, LibraryManifestError, VocabExports,
};
use crate::rust_abi_cache::RustAbiCache;
use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind, body_ir::RuntimeCallableBinding};

/// The extension of a Loaf's executable representation, `<name>.incnbody`.
pub const EXECUTABLE_REPRESENTATION_EXTENSION: &str = "incnbody";
/// The extension of a Loaf's archive of its checked callable bodies.
pub const CHECKED_BODY_ARCHIVE_EXTENSION: &str = "incnchecked";

/// Maximum encoded inventory proof size; larger optional records fall back to ordinary manifest admission.
const MAX_INVENTORY_RECORD_BYTES: u64 = 4 * 1024 * 1024;

/// Demand-independent inventory derived from an admitted manifest, including every global contributor.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Summary {
    pub identity: LoafIdentity,
    pub vocabulary: bool,
    pub provider_operations: bool,
    pub native_unions: bool,
    pub rust_paths: BTreeSet<String>,
    /// Whether the manifest names an external native ABI cache, independently of this compiler accepting its layout.
    #[serde(default)]
    pub rust_abi_cache_declared: bool,
    /// Whether admission validated an external indexed native ABI asset for this Loaf.
    pub rust_abi_cache: bool,
    /// The digest of the native ABI cache the manifest names, so the cache is read and authenticated without the
    /// manifest. A summary recorded before it carried the digest has none; the manifest then names the cache.
    #[serde(default)]
    pub rust_abi_cache_digest: Option<String>,
    /// The named install value authenticated by an ordinary artifact's manifest.
    pub install_record_digest: Option<String>,
}

impl Summary {
    /// Observe the admitted manifest itself, never source imports or an assumed negative lookup.
    fn from_artifact(artifact: &LoafArtifact) -> Self {
        let manifest = &artifact.manifest;
        Self {
            identity: artifact.identity.clone(),
            vocabulary: manifest.vocab.is_some(),
            provider_operations: !manifest.contract_metadata.provider.operation_descriptors.is_empty(),
            native_unions: !manifest.contract_metadata.native_unions.is_empty(),
            rust_paths: manifest
                .rust_abi
                .as_ref()
                .map(|abi| {
                    abi.items
                        .iter()
                        .map(|item| item.canonical_path.clone())
                        .chain(abi.binding_paths.iter().cloned())
                        .collect::<BTreeSet<_>>()
                })
                .unwrap_or_default()
                .into_iter()
                .chain(artifact.stale_rust_paths.iter().cloned())
                .collect(),
            rust_abi_cache_declared: manifest
                .rust_abi
                .as_ref()
                .and_then(|abi| abi.cache_digest.as_ref())
                .is_some(),
            rust_abi_cache: artifact.rust_abi_cache.is_some(),
            rust_abi_cache_digest: manifest.rust_abi.as_ref().and_then(|abi| abi.cache_digest.clone()),
            install_record_digest: manifest.contract_metadata.install_record_digest.clone(),
        }
    }
}

/// One indexed location whose full manifest is read at most once, with a retained failure as well as success.
#[derive(Debug, Clone)]
pub(super) struct IndexedLoaf {
    pub key: String,
    pub namespace: LoafNamespace,
    pub dir: PathBuf,
    pub name: String,
    pub globals: Contributions,
    initial_summary: Option<Summary>,
    /// File generation that authorized an inventory-only path selection.
    path_generation: Option<Observation>,
    selected_summary: Arc<OnceLock<Result<Summary, LoafIndexError>>>,
    entry: Arc<OnceLock<Result<LoafEntry, LoafIndexError>>>,
    execution: Arc<OnceLock<Result<Arc<crate::library_manifest::LibraryManifest>, LoafIndexError>>>,
    surface: Arc<OnceLock<Result<Arc<ExecutableSurface>, LoafIndexError>>>,
    vocabulary: Arc<OnceLock<Result<Option<Arc<VocabExports>>, LoafIndexError>>>,
    bindings: Arc<OnceLock<Result<Arc<Vec<RuntimeCallableBinding>>, LoafIndexError>>>,
    /// The shipped native ABI cache, read by the digest the summary names when the manifest is not demanded.
    rust_abi: Arc<OnceLock<Result<Option<Arc<RustAbiCache>>, LoafIndexError>>>,
    /// The records read by family and name, kept for the rest of the compilation so each is read once; `None` where
    /// the installed set holds no such record.
    named: Arc<Mutex<NamedRecords<serde_json::Value>>>,
    /// Shared namespace and type-scope rows, selected under their own fact models.
    namespaces: Arc<Mutex<SingletonRecords<PublicNamespaceRecord>>>,
    type_scopes: Arc<Mutex<SingletonRecords<ModuleTypeScope>>>,
    namespace_directories: Arc<Mutex<HashMap<Vec<String>, Arc<NamespaceDirectory>>>>,
    scoped: Arc<Mutex<ScopedRecords>>,
    demands: Option<DemandJournal>,
    /// The one admitted install record, including any authentication failure, for this indexed owner.
    install: Arc<OnceLock<Result<Option<Arc<LoafInstallRecord>>, LoafIndexError>>>,
    /// The admitted install and named API values of a path Loaf, including its refusal.
    path_install: Arc<OnceLock<Result<Option<Arc<PathInstallFacts>>, LoafIndexError>>>,
}

/// Records read by name, keyed by family and name.
type NamedRecords<T> = HashMap<(&'static str, String), Option<Arc<Vec<T>>>>;
type SingletonRecords<T> = HashMap<String, Option<Arc<T>>>;
type ScopedRecords = BTreeMap<LibraryDeclarationKey, Option<Arc<ApiDeclaration>>>;

impl IndexedLoaf {
    /// Each pending lazy read keeps its outcome in the prefetch until the caller selects that context.
    pub(super) fn isolate_pending_demands(&mut self, demands: &DemandJournal) {
        self.demands = Some(demands.clone());
        isolate_pending(&mut self.selected_summary);
        isolate_pending(&mut self.entry);
        isolate_pending(&mut self.execution);
        isolate_pending(&mut self.surface);
        isolate_pending(&mut self.vocabulary);
        isolate_pending(&mut self.bindings);
        isolate_pending(&mut self.rust_abi);
        isolate_pending(&mut self.install);
        isolate_pending(&mut self.path_install);
    }

    /// Start with the admitted owner and keep each later demand local to that exact indexed artifact.
    fn new(
        key: String,
        namespace: LoafNamespace,
        dir: PathBuf,
        name: String,
        globals: Contributions,
        initial_summary: Option<Summary>,
    ) -> Self {
        Self {
            key,
            namespace,
            dir,
            name,
            globals,
            initial_summary,
            path_generation: None,
            selected_summary: Arc::default(),
            entry: Arc::default(),
            execution: Arc::default(),
            surface: Arc::default(),
            bindings: Arc::default(),
            vocabulary: Arc::default(),
            rust_abi: Arc::default(),
            named: Arc::default(),
            namespaces: Arc::default(),
            type_scopes: Arc::default(),
            namespace_directories: Arc::default(),
            scoped: Arc::default(),
            demands: None,
            install: Arc::default(),
            path_install: Arc::default(),
        }
    }

    /// Start from a summary already read, taking the entry's name and global contributions from it.
    pub(super) fn known(key: String, namespace: LoafNamespace, dir: PathBuf, summary: Summary) -> Self {
        let globals = Contributions {
            vocabulary: summary.vocabulary,
            provider_operations: summary.provider_operations,
        };
        Self::new(
            key,
            namespace,
            dir,
            summary.identity.name.clone(),
            globals,
            Some(summary),
        )
    }

    /// Start a catalog contributor whose summary is read only on first demand and must agree with `globals`.
    pub fn contributor(
        key: String,
        namespace: LoafNamespace,
        dir: PathBuf,
        name: String,
        globals: Contributions,
    ) -> Self {
        Self::new(key, namespace, dir, name, globals, None)
    }

    /// Only an actual identity, Rust ABI or declaration request needs the package's individual metadata record.
    pub fn summary(&self) -> Result<&Summary, LoafIndexError> {
        if let Some(summary) = &self.initial_summary {
            return Ok(summary);
        }
        self.selected_summary
            .get_or_init(|| {
                let summary = super::compiler_record_set::summary(&self.dir, &self.name)?
                    .ok_or_else(|| self.inventory_mismatch("contributor package has no installed metadata"))?;
                if summary.vocabulary != self.globals.vocabulary
                    || summary.provider_operations != self.globals.provider_operations
                {
                    return Err(self.inventory_mismatch("package metadata disagrees with global contributors"));
                }
                Ok(summary)
            })
            .as_ref()
            .map_err(Clone::clone)
            .inspect_err(|error| self.note_demand_refusal(DemandKind::Summary, error))
    }

    /// An indexed installed package has an already verified ABI cache by construction. Only a legacy artifact
    /// admitted with a stale cache can contribute the paths its compiling unit must re-extract.
    pub fn stale_rust_paths(&self) -> impl Iterator<Item = &String> {
        self.initial_summary
            .iter()
            .filter(|s| s.rust_abi_cache_declared && !s.rust_abi_cache)
            .flat_map(|s| s.rust_paths.iter())
    }

    /// Index an already admitted entry: its summary comes from the artifact, and its entry demand is settled up front.
    pub fn admitted(entry: LoafEntry) -> Self {
        let indexed = Self::known(
            entry.key.clone(),
            entry.namespace.clone(),
            entry.artifact.dir.clone(),
            Summary::from_artifact(&entry.artifact),
        );
        let _ = indexed.entry.set(Ok(entry));
        indexed
    }

    /// Construct an identity-only fixture without a path artifact or install record.
    #[cfg(test)]
    pub(super) fn summary_only(key: String, namespace: LoafNamespace, identity: LoafIdentity) -> Self {
        Self::known(
            key,
            namespace,
            PathBuf::new(),
            Summary {
                identity,
                vocabulary: false,
                provider_operations: false,
                native_unions: false,
                rust_paths: BTreeSet::new(),
                rust_abi_cache_declared: false,
                rust_abi_cache: false,
                rust_abi_cache_digest: None,
                install_record_digest: None,
            },
        )
    }
    /// Whether a focused test caused this inventory-only entry to demand its complete manifest.
    #[cfg(test)]
    pub(super) fn was_demanded(&self) -> bool {
        self.entry.get().is_some()
    }

    /// Admit a small inventory, or use full admission when its private proof is missing or stale.
    ///
    /// In records mode a standard package is admitted only from the installed set. A dependency outside that set keeps
    /// its ordinary artifact contract, so its retained inventory admits it as it does outside records mode.
    pub fn open(key: String, namespace: LoafNamespace, dir: PathBuf, name: &str) -> Result<Self, LoafIndexError> {
        let path = dir.join(format!("{}.incnlib", artifact_stem(name)));
        let records = super::compiler_record_set::configured();
        if records && let Some(summary) = super::compiler_record_set::summary(&dir, name)? {
            return Ok(Self::known(key, namespace, dir, summary));
        }
        if (!records || matches!(namespace, LoafNamespace::Dependency { .. }))
            && let Some((summary, observed)) = retained(&path)
            && summary.identity.name == name
        {
            let mut selected = Self::known(key, namespace, dir, summary);
            selected.path_generation = Some(observed);
            return Ok(selected);
        }
        let before = observation(&path);
        let artifact = LoafArtifact::read(&dir, name)?;
        let mut indexed = Self::admitted(LoafEntry {
            key,
            namespace,
            artifact,
        });
        if let Some(before) = before
            && observation(&path).as_ref() == Some(&before)
        {
            let _ = retain(&path, &before, indexed.summary()?);
            indexed.path_generation = Some(before);
        }
        Ok(indexed)
    }

    /// Load the exact admitted owner on demand. A file changed since inventory admission refuses this compilation.
    #[track_caller]
    pub fn demand(&self) -> Result<&LoafEntry, LoafIndexError> {
        let caller = std::panic::Location::caller();
        self.entry
            .get_or_init(|| {
                let _invocation = tracing::trace_span!(
                    target: "incan::invocation", "incan_frontend::admit_demanded_loaf",
                    loaf = %self.name, caller_file = caller.file(), caller_line = caller.line(),
                )
                .entered();
                let artifact = LoafArtifact::read(&self.dir, &self.name)?;
                if artifact.identity != self.summary()?.identity {
                    return Err(LoafIndexError::Unreadable {
                        path: artifact.manifest_path(),
                        reason: "the manifest changed after its inventory was admitted".to_owned(),
                    });
                }
                Ok(LoafEntry {
                    key: self.key.clone(),
                    namespace: self.namespace.clone(),
                    artifact,
                })
            })
            .as_ref()
            .map_err(Clone::clone)
            .inspect_err(|error| self.note_demand_refusal(DemandKind::Manifest, error))
    }

    /// The Loaf's shipped native ABI cache. A demanded manifest already holds it; otherwise it is read and
    /// authenticated by the digest the summary names, without the manifest. A summary without that digest demands
    /// the manifest, which names the cache.
    pub fn rust_abi_cache(&self) -> Result<Option<Arc<RustAbiCache>>, LoafIndexError> {
        if let Some(entry) = self.entry.get() {
            return self.observe_demand(
                DemandKind::Manifest,
                entry
                    .as_ref()
                    .map(|entry| entry.artifact.rust_abi_cache.clone())
                    .map_err(Clone::clone),
            );
        }
        let Some(expected) = self.summary()?.rust_abi_cache_digest.as_deref() else {
            return Ok(self.demand()?.artifact.rust_abi_cache.clone());
        };
        self.rust_abi
            .get_or_init(|| {
                LoafArtifact::read_digested_rust_abi_cache(&self.dir, &self.name, expected).map(|(cache, _)| cache)
            })
            .clone()
    }

    /// Select the ABI index for explicit re-exports when the path producer's checked sidecar includes them.
    /// Older artifacts still publish the authoritative item inline in their manifest.
    pub(super) fn indexed_rust_reexports(&self) -> Result<Option<Arc<RustAbiCache>>, LoafIndexError> {
        if self.path_generation.is_some()
            && matches!(self.namespace, LoafNamespace::Dependency { .. })
            && self.summary()?.rust_abi_cache_digest.is_some()
            && self
                .path_install_facts()?
                .is_some_and(|facts| facts.indexed_rust_reexports)
        {
            return self.rust_abi_cache();
        }
        Ok(None)
    }

    /// Prove a direct package-root Rust re-export from the exact path install record and its complete namespace
    /// index. A competing namespace, another root identity or a legacy projection leaves the manifest in charge.
    /// A source ownership manifest likewise uses the ordinary import path to register its callable contracts.
    pub(super) fn root_rust_reexport_target(
        &self,
        name: &str,
    ) -> Result<Option<(Vec<String>, CanonicalSymbolId)>, LoafIndexError> {
        if self.path_generation.is_none() || !matches!(self.namespace, LoafNamespace::Dependency { .. }) {
            return Ok(None);
        }
        let Some(facts) = self.path_install_facts()? else {
            return Ok(None);
        };
        if !facts.indexed_rust_reexports
            || facts.rust_reexport_manifest_format != Some(LIBRARY_MANIFEST_FORMAT)
            || facts.names(&[RecordFamily::PublicNamespace.as_str()], Some(name)) != Some(false)
        {
            return Ok(None);
        }
        let Some(record) = facts.record.as_deref() else {
            return Ok(None);
        };
        let Some(alias) = record.aliases.iter().find(|alias| alias.name == name) else {
            return Ok(None);
        };
        let [root, rust_path @ ..] = alias.target_path.as_slice() else {
            return Ok(None);
        };
        if root != "rust" || alias.projected_function.is_some() || alias.projected_type.is_some() {
            return Ok(None);
        }
        let mut roots = record.identity_graph.exports.iter().filter(|entry| {
            matches!(entry.public_path.as_slice(), [package, member] if package == &self.name && member == name)
        });
        let (Some(identity), None) = (roots.next(), roots.next()) else {
            return Ok(None);
        };
        if identity.kind != ExportIdentityKind::Alias || identity.target_path() != Some(alias.target_path.as_slice()) {
            return Ok(None);
        }
        let Some(canonical) = identity.canonical.as_ref().filter(|canonical| {
            canonical.kind == SemanticSourceTargetKind::RustItem.as_str()
                && matches!(&canonical.origin, CanonicalIdentityOriginExport::RustCrate { path } if path == rust_path)
        }).and_then(|canonical| canonical.hydrate()) else {
            return Ok(None);
        };
        Ok(Some((alias.target_path.clone(), canonical)))
    }

    /// Read the record projection needed to admit executable declarations without demanding the complete manifest.
    pub fn execution_manifest(&self) -> Result<Arc<crate::library_manifest::LibraryManifest>, LoafIndexError> {
        self.execution
            .get_or_init(|| {
                if let Some(entry) = self.entry.get() {
                    return entry
                        .as_ref()
                        .map(|entry| Arc::clone(&entry.artifact.manifest))
                        .map_err(Clone::clone);
                }
                if super::compiler_record_set::configured()
                    && let Some((manifest, digest)) = super::compiler_record_set::read_execution(&self.dir, &self.name)?
                {
                    if digest != self.summary()?.identity.digest {
                        return Err(LoafIndexError::Unreadable {
                            path: self.dir.join(format!("{}.incnlib", artifact_stem(&self.name))),
                            reason: "executable record projection differs from its admitted inventory".to_owned(),
                        });
                    }
                    return Ok(manifest);
                }
                Ok(Arc::clone(&self.demand()?.artifact.manifest))
            })
            .as_ref()
            .map(Arc::clone)
            .map_err(Clone::clone)
    }

    /// What executable resolution reads of this Loaf, from its installed or authenticated path records.
    pub fn executable_surface(&self) -> Result<Arc<ExecutableSurface>, LoafIndexError> {
        self.surface
            .get_or_init(|| {
                if super::compiler_record_set::configured()
                    && let Some((surface, digest)) = super::compiler_record_set::read_surface(&self.dir, &self.name)?
                {
                    if digest != self.summary()?.identity.digest {
                        return Err(LoafIndexError::Unreadable {
                            path: self.dir.join(format!("{}.incnlib", artifact_stem(&self.name))),
                            reason: "executable surface records differ from their admitted inventory".to_owned(),
                        });
                    }
                    return Ok(surface);
                }
                let build = || {
                    if let Some(surface) =
                        self.read_path_executable(|values, identity| values.surface(&identity.name, &identity.version))?
                    {
                        return Ok(Arc::new(surface));
                    }
                    let manifest = self.execution_manifest()?;
                    Ok(Arc::new(ExecutableSurface::of(&manifest)))
                };
                if self.path_generation.is_none() || !matches!(self.namespace, LoafNamespace::Dependency { .. }) {
                    return build();
                }
                let path = self.dir.join(format!("{}.incnlib", artifact_stem(&self.name)));
                self.validate_path_generation(&path)?;
                let surface = super::retained::executable_surface(&path, &self.summary()?.identity, build)?;
                self.validate_path_generation(&path)?;
                Ok(surface)
            })
            .as_ref()
            .map(Arc::clone)
            .map_err(Clone::clone)
            .inspect_err(|error| self.note_demand_refusal(DemandKind::Surface, error))
    }

    /// The runtime callables native lowering binds in this Loaf, from its installed or authenticated path records.
    pub fn runtime_bindings(&self) -> Result<Arc<Vec<RuntimeCallableBinding>>, LoafIndexError> {
        self.bindings
            .get_or_init(|| {
                if super::compiler_record_set::configured()
                    && let Some((bindings, digest)) =
                        super::compiler_record_set::read_runtime_bindings(&self.dir, &self.name)?
                {
                    if digest != self.summary()?.identity.digest {
                        return Err(LoafIndexError::Unreadable {
                            path: self.dir.join(format!("{}.incnlib", artifact_stem(&self.name))),
                            reason: "runtime bindings records differ from their admitted inventory".to_owned(),
                        });
                    }
                    return Ok(bindings);
                }
                if let Some(bindings) = self.read_path_executable(|values, _| values.runtime_bindings())? {
                    return Ok(Arc::new(bindings));
                }
                Ok(Arc::new(runtime_bindings(&*self.execution_manifest()?)))
            })
            .as_ref()
            .map(Arc::clone)
            .map_err(Clone::clone)
    }

    /// Use the path projection bound to this selection. Only a preceding publisher can lack the projection.
    fn read_path_executable<T>(
        &self,
        read: impl FnOnce(PathExecutableValues<'_>, &LoafIdentity) -> Result<T, LibraryManifestError>,
    ) -> Result<Option<T>, LoafIndexError> {
        if self.path_generation.is_none() || !matches!(self.namespace, LoafNamespace::Dependency { .. }) {
            return Ok(None);
        }
        let path = self.dir.join(format!("{}.incnlib", artifact_stem(&self.name)));
        self.validate_path_generation(&path)?;
        let Some(facts) = self.path_install_facts()? else {
            return Ok(None);
        };
        let identity = &self.summary()?.identity;
        let value = facts
            .executable_values(&self.name)
            .and_then(|values| values.map(|selected| read(selected, identity)).transpose())
            .map_err(|error| self.inventory_mismatch(&error.to_string()))?;
        if value.is_some() {
            self.validate_path_generation(&path)?;
        }
        Ok(value)
    }

    /// Share the single typed public namespace admitted at this path.
    pub fn public_namespace(&self, path: &[String]) -> Result<Option<Arc<PublicNamespaceRecord>>, LoafIndexError> {
        self.singleton_named(
            &self.namespaces,
            RecordFamily::PublicNamespace,
            &path.join("::"),
            "a public namespace record differs from its admitted inventory",
        )
    }

    /// Choose membership and identities through one directory over the admitted row.
    pub(super) fn public_namespace_member(
        &self,
        path: &[String],
        member: &str,
    ) -> Result<NamespaceMemberSelection, LoafIndexError> {
        let mut directories = self
            .namespace_directories
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let directory = if let Some(directory) = directories.get(path) {
            Arc::clone(directory)
        } else {
            // A child row can prove absence without opening the wider parent namespace.
            let mut child = path.to_vec();
            child.push(member.to_owned());
            if let Ok(Some(record)) = self.public_namespace(&child)
                && record.parent_members.as_ref().is_some_and(Vec::is_empty)
            {
                return Ok(NamespaceMemberSelection::Absent);
            }
            let Some(record) = self.public_namespace(path)? else {
                return Ok(NamespaceMemberSelection::Unresolved);
            };
            let directory = Arc::new(NamespaceDirectory::new(record));
            directories.insert(path.to_vec(), Arc::clone(&directory));
            directory
        };
        drop(directories);
        Ok(directory.select(&self.name, path, member))
    }

    /// The authenticated type scope of a module. Only an absent row yields `None`.
    pub fn type_scope(&self, module: &[String]) -> Result<Option<Arc<ModuleTypeScope>>, LoafIndexError> {
        self.singleton_named(
            &self.type_scopes,
            RecordFamily::TypeScope,
            &module.join("::"),
            "a type scope must select exactly one record",
        )
    }

    /// Share the checked declaration under its attributed key, and retain an invalid publication's refusal.
    pub(super) fn scoped_declaration(
        &self,
        key: &LibraryDeclarationKey,
    ) -> Result<Option<Arc<ApiDeclaration>>, LoafIndexError> {
        let mut kept = self.scoped.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(selected) = kept.get(key) {
            return Ok(selected.clone());
        }
        let value = self
            .observe_demand(DemandKind::Scoped, self.read_scoped_declaration(key))?
            .map(Arc::new);
        kept.insert(key.clone(), value.clone());
        Ok(value)
    }

    /// Select the same declaration address in either published directory.
    fn read_scoped_declaration(&self, key: &LibraryDeclarationKey) -> Result<Option<ApiDeclaration>, LoafIndexError> {
        if let Some((declaration, digest)) = super::compiler_record_set::read_scoped(&self.dir, &self.name, key)? {
            if digest != self.summary()?.identity.digest {
                return Err(self.inventory_mismatch("scoped declaration differs from its admitted inventory"));
            }
            return Ok(Some(declaration));
        }
        if self.path_generation.is_some()
            && let Some(facts) = self.path_install_facts()?
        {
            return facts
                .scoped_declaration(key)
                .map_err(|error| self.inventory_mismatch(&error.to_string()));
        }
        Ok(None)
    }

    /// The `family` records named `name`, read from the installed set the first time they are asked for and kept for
    /// the rest of the compilation; `None` when the set holds no such record.
    pub(super) fn named_records(
        &self,
        family: &'static str,
        name: &str,
    ) -> Result<Option<Arc<Vec<serde_json::Value>>>, LoafIndexError> {
        let mut kept = self.named.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(found) = kept.get(&(family, name.to_owned())) {
            return Ok(found.clone());
        }
        let values = self.read_named(family, name)?.map(Arc::new);
        kept.insert((family, name.to_owned()), values.clone());
        Ok(values)
    }

    /// Retain the single decoded typed record so consumers borrow its fields from the same admission.
    fn singleton_named<T: serde::de::DeserializeOwned>(
        &self,
        cache: &Mutex<SingletonRecords<T>>,
        family: RecordFamily,
        name: &str,
        cardinality: &str,
    ) -> Result<Option<Arc<T>>, LoafIndexError> {
        let mut kept = cache.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(found) = kept.get(name) {
            return Ok(found.clone());
        }
        let value = match self.read_named(family.as_str(), name)? {
            Some(values) => {
                let [value] = <[T; 1]>::try_from(values).map_err(|_| self.inventory_mismatch(cardinality))?;
                Some(Arc::new(value))
            }
            None => None,
        };
        kept.insert(name.to_owned(), value.clone());
        Ok(value)
    }

    /// Read the exact installed or path address under the consumer's fact model.
    fn read_named<T: serde::de::DeserializeOwned>(
        &self,
        family: &'static str,
        name: &str,
    ) -> Result<Option<Vec<T>>, LoafIndexError> {
        let read = super::compiler_record_set::read_declaration(&self.dir, &self.name, family, name)?;
        let values = match read {
            Some((_, digest)) if digest != self.summary()?.identity.digest => {
                return Err(self.inventory_mismatch("records read by name differ from their admitted inventory"));
            }
            Some((values, _)) => Some(values),
            None if self.path_generation.is_some() && PathInstallFacts::supports(family) => self
                .path_install_facts()?
                .map(|facts| facts.lookup(family, name))
                .transpose()
                .map_err(|error| self.inventory_mismatch(&error.to_string()))?
                .flatten(),
            None => None,
        };
        Ok(values)
    }

    /// Admit just this Loaf's install value. Only an absent descriptor on a legacy dependency enables recomputation.
    pub(super) fn install_record(&self) -> Result<Option<Arc<LoafInstallRecord>>, LoafIndexError> {
        if matches!(self.namespace, LoafNamespace::Dependency { .. }) {
            return self
                .path_install_facts()
                .map(|facts| facts.and_then(|facts| facts.record.clone()));
        }
        self.install
            .get_or_init(|| {
                let Some(values) = self.named_records(RecordFamily::InstallRecord.as_str(), &self.name)? else {
                    return Ok(None);
                };
                let [value] = values.as_slice() else {
                    return Err(self.inventory_mismatch("ambiguous named install record"));
                };
                let record: LoafInstallRecord = serde::Deserialize::deserialize(value)
                    .map_err(|error| self.inventory_mismatch(&error.to_string()))?;
                if record.schema != INSTALL_RECORD_SCHEMA {
                    return Err(self.inventory_mismatch("unsupported install record schema"));
                }
                Ok(Some(Arc::new(record)))
            })
            .clone()
            .inspect_err(|error| self.note_demand_refusal(DemandKind::Install, error))
    }

    /// Retain the checked path directory across named reads in this compilation.
    fn path_install_facts(&self) -> Result<Option<Arc<PathInstallFacts>>, LoafIndexError> {
        self.path_install
            .get_or_init(|| self.read_path_install_facts())
            .clone()
            .inspect_err(|error| self.note_demand_refusal(DemandKind::PathInstall, error))
    }

    /// Fetch one checked anchor from the archive that belongs to this indexed path generation.
    pub(super) fn path_docstring(&self, anchor: &str) -> Result<Option<String>, LoafIndexError> {
        let path = self
            .dir
            .join(format!("{}.{LIBRARY_MANIFEST_EXTENSION}", artifact_stem(&self.name)));
        self.validate_path_generation(&path)?;
        let facts = self
            .path_install_facts()?
            .ok_or_else(|| self.inventory_mismatch("missing checked documentation archive"))?;
        let sections = facts
            .docstring(anchor)
            .map_err(|error| self.inventory_mismatch(&error.to_string()))?;
        self.validate_path_generation(&path)?;
        Ok(sections)
    }

    /// Reuse a guarded path inventory without materializing the manifest's other facts.
    fn read_path_install_facts(&self) -> Result<Option<Arc<PathInstallFacts>>, LoafIndexError> {
        let path = self.dir.join(format!("{}.incnlib", artifact_stem(&self.name)));
        let (identity, install_digest) = if self.path_generation.is_some() {
            self.validate_path_generation(&path)?;
            let summary = self.summary()?;
            (&summary.identity, summary.install_record_digest.as_deref())
        } else {
            let artifact = &self.demand()?.artifact;
            (
                &artifact.identity,
                artifact.manifest.contract_metadata.install_record_digest.as_deref(),
            )
        };
        if install_digest.is_none() && self.path_generation.is_none() && !path.is_file() {
            return Ok(None);
        }
        let read = || {
            let facts = PathInstallFacts::read(&path, &self.name, &identity.digest, install_digest)
                .map_err(|error| self.inventory_mismatch(&error.to_string()))?;
            Ok(Arc::new(facts))
        };
        let facts = if self.path_generation.is_some() {
            super::retained::path_install_facts(&path, identity, read)?
        } else {
            read()?
        };
        self.validate_path_generation(&path)?;
        Ok(Some(facts))
    }

    /// Refuse a path selection that changed after its inventory was admitted.
    fn validate_path_generation(&self, path: &Path) -> Result<(), LoafIndexError> {
        if let Some(expected) = self.path_generation.as_ref()
            && observation(path).as_ref() != Some(expected)
        {
            return Err(self.inventory_mismatch("the manifest changed after its inventory was admitted"));
        }
        Ok(())
    }

    /// Validate every record selected under this path, including aliases, before exposing its canonical identity.
    pub fn runtime_binding(&self, path: &str) -> Result<Option<RuntimeCallableBinding>, LoafIndexError> {
        let mut selected = None;
        if let Some(values) = self.named_records("runtime-binding", path)? {
            for value in values.iter() {
                let binding = serde_json::from_value(value.clone())
                    .map_err(|_| self.inventory_mismatch("invalid runtime-binding value"))?;
                self.admit_runtime_binding(path, binding, &mut selected)?;
            }
        } else if self.names_record(&["runtime-binding"], None)? != Some(true) {
            // An aggregate-only package has no individual member to select. Every matching legacy row still
            // has to agree with the path, owner, and any other declaration of this public facade.
            for binding in self.runtime_bindings()?.iter().filter(|binding| binding.path == path) {
                self.admit_runtime_binding(path, binding.clone(), &mut selected)?;
            }
        }
        Ok(selected)
    }

    /// Select `binding` for `path`. Refuses a binding for another path, one whose canonical target is not a function
    /// this Loaf owns, or one that differs from a binding already selected.
    fn admit_runtime_binding(
        &self,
        path: &str,
        binding: RuntimeCallableBinding,
        selected: &mut Option<RuntimeCallableBinding>,
    ) -> Result<(), LoafIndexError> {
        if binding.path != path
            || binding.canonical.kind != incan_semantics_core::SemanticSourceTargetKind::Function
            || !matches!(&binding.canonical.origin, incan_semantics_core::SymbolOrigin::Package { library, .. } if library == &self.name)
            || selected.as_ref().is_some_and(|previous| previous != &binding)
        {
            return Err(self.inventory_mismatch("runtime binding path, identity, or owner differs from its selection"));
        }
        *selected = Some(binding);
        Ok(())
    }

    /// The refusal of a record that does not belong to the inventory the index admitted this Loaf by.
    fn inventory_mismatch(&self, reason: &str) -> LoafIndexError {
        LoafIndexError::Unreadable {
            path: self.dir.join(format!("{}.incnlib", artifact_stem(&self.name))),
            reason: reason.to_owned(),
        }
    }

    /// Check the installed or path directory for a selected family and optional name, without opening a value.
    pub fn names_record(&self, families: &[&str], record: Option<&str>) -> Result<Option<bool>, LoafIndexError> {
        let installed = super::compiler_record_set::names_record(&self.dir, &self.name, families, record)?;
        if installed.is_some()
            || self.path_generation.is_none()
            || !families.iter().all(|family| PathInstallFacts::supports(family))
        {
            return Ok(installed);
        }
        Ok(self
            .path_install_facts()?
            .and_then(|facts| facts.names(families, record)))
    }

    /// The governed bodies sidecar can be located from admitted identity without demanding declaration records.
    pub fn bodies_path(&self) -> PathBuf {
        self.dir.join(format!(
            "{}.{EXECUTABLE_REPRESENTATION_EXTENSION}",
            artifact_stem(&self.name)
        ))
    }

    /// Return only this parser vocabulary; a non-indexed producer retains normal manifest validation.
    pub fn parser_vocabulary(&self) -> Result<Option<Arc<VocabExports>>, LoafIndexError> {
        self.vocabulary
            .get_or_init(|| {
                if super::compiler_record_set::configured()
                    && let Some((vocabulary, digest)) =
                        super::compiler_record_set::read_vocabulary(&self.dir, &self.name)?
                {
                    if digest != self.summary()?.identity.digest {
                        return Err(self.inventory_mismatch("vocabulary differs from its admitted inventory"));
                    }
                    return Ok(Some(vocabulary));
                }
                Ok(self.demand()?.artifact.manifest.vocab.clone().map(Arc::new))
            })
            .clone()
            .inspect_err(|error| self.note_demand_refusal(DemandKind::Vocabulary, error))
    }

    /// Bind this provider's observations to the catalog that issued its selection.
    pub(super) fn with_demands(mut self, demands: &DemandJournal) -> Self {
        self.demands = Some(demands.clone());
        self
    }

    /// Publish once the admitting catalog has attached this entry to its request journal.
    fn note_demand_refusal(&self, category: DemandKind, error: &LoafIndexError) {
        if let Some(demands) = &self.demands {
            demands.provider(&self.key, category, error);
        }
    }

    /// Pass a failed demand to its owner in stable provider and category order.
    fn observe_demand<T>(&self, category: DemandKind, result: Result<T, LoafIndexError>) -> Result<T, LoafIndexError> {
        result.inspect_err(|error| self.note_demand_refusal(category, error))
    }

    /// Resolve namespace ownership from the index's declared binding, before reading manifest contents.
    pub fn owns(&self, module: &[String]) -> bool {
        super::owns(&self.namespace, module)
    }
}

/// Reuse completed immutable reads while giving an unobserved slot its own outcome.
fn isolate_pending<T>(value: &mut Arc<OnceLock<T>>) {
    if value.get().is_none() {
        *value = Arc::default();
    }
}

/// Exact source and compiler generations bound to an optional private summary.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Observation {
    path: PathBuf,
    source: Generation,
    receipt: Option<Generation>,
    records: Option<Generation>,
    compiler: (PathBuf, Generation),
}

impl Observation {
    /// Keep a private inventory valid only for the marker and the two exact inputs that supply its checked facts.
    fn guard(&self) -> [u8; 32] {
        let mut hash = Sha256::new();
        hash.update(manifest_input::checked_guard(&self.path, self.source, &self.compiler));
        for (extension, generation) in [("incnfacts", self.receipt), (FACT_SET_EXTENSION, self.records)] {
            if let Some(generation) = generation {
                hash.update([1]);
                hash.update(generation.guard(extension.as_bytes()));
            } else {
                hash.update([0]);
            }
        }
        hash.finalize().into()
    }
}

/// Observe the exact file and running compiler; unsupported filesystems keep full admission.
fn observation(path: &Path) -> Option<Observation> {
    let compiler = compiler_generation()?;
    let optional = |extension| match fs::metadata(path.with_extension(extension)) {
        Ok(metadata) => generation(&metadata).map(Some),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(None),
        Err(_) => None,
    };
    Some(Observation {
        path: path.canonicalize().ok()?,
        source: generation(&fs::metadata(path).ok()?)?,
        receipt: optional("incnfacts")?,
        records: optional(FACT_SET_EXTENSION)?,
        compiler: compiler.clone(),
    })
}

/// Place the inventory beside existing optional identity proofs in the explicitly selected compiler home.
fn record_path(path: &Path) -> Option<PathBuf> {
    let canonical = path.canonicalize().ok()?;
    let key = format!("{:x}", Sha256::digest(canonical.as_os_str().as_encoded_bytes()));
    Some(manifest_input::cache_path(&key)?.with_file_name(format!("{key}.inventory.crumb")))
}

/// Refuse stale, malformed, oversized or corrupted records and fall back to full public admission.
fn retained(path: &Path) -> Option<(Summary, Observation)> {
    let observed = observation(path)?;
    let cache = record_path(path)?;
    let guard = observed.guard();
    let (digest, payload) = manifest_input::read_cache(&cache, "inventory", guard, MAX_INVENTORY_RECORD_BYTES)?;
    let row = internal_models::decode_manifest_inventory(&payload).ok()?;
    if observation(path).as_ref() != Some(&observed) {
        return None;
    }
    Some((
        Summary {
            identity: LoafIdentity {
                name: row.name,
                version: row.version,
                digest,
                feature_projection: row.features.into_iter().collect(),
            },
            vocabulary: row.vocabulary,
            provider_operations: row.operations,
            native_unions: row.native_unions,
            rust_paths: row.rust_paths.into_iter().collect(),
            rust_abi_cache_declared: row.declares_abi_cache,
            rust_abi_cache: row.has_abi_cache,
            rust_abi_cache_digest: row.abi_digest,
            install_record_digest: row.install_digest,
        },
        observed,
    ))
}

/// Atomically publish an optional inventory only after ordinary manifest admission has succeeded.
fn retain(path: &Path, observation: &Observation, summary: &Summary) -> std::io::Result<()> {
    let Some(cache) = record_path(path) else { return Ok(()) };
    let guard = observation.guard();
    let row = internal_models::ManifestInventory {
        name: summary.identity.name.clone(),
        version: summary.identity.version.clone(),
        features: summary.identity.feature_projection.iter().cloned().collect(),
        vocabulary: summary.vocabulary,
        operations: summary.provider_operations,
        native_unions: summary.native_unions,
        rust_paths: summary.rust_paths.iter().cloned().collect(),
        declares_abi_cache: summary.rust_abi_cache_declared,
        has_abi_cache: summary.rust_abi_cache,
        abi_digest: summary.rust_abi_cache_digest.clone(),
        install_digest: summary.install_record_digest.clone(),
    };
    let payload = internal_models::encode_manifest_inventory(&row).map_err(std::io::Error::other)?;
    manifest_input::write_cache(
        &cache,
        &observation.path,
        "inventory",
        guard,
        &summary.identity.digest,
        payload,
    )
}

#[cfg(all(test, unix))]
mod tests {
    use super::{
        ExecutableSurface, INSTALL_RECORD_SCHEMA, IndexedLoaf, LibraryManifestError, LoafIndexError, LoafInstallRecord,
        LoafNamespace, artifact_stem, fs, manifest_input,
    };
    use crate::library_manifest::LibraryManifest;

    /// A path executable projection reads a stable manifest, but a manifest replaced while the projection decodes it is
    /// refused as stale under the manifest's path.
    #[test]
    fn a_path_executable_projection_refuses_manifest_replacement_during_decode()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let _home = manifest_input::select_test_home(root.path());
        let name = "post_decode_generation_fixture";
        let manifest_path = root.path().join(format!("{}.incnlib", artifact_stem(name)));
        let mut manifest = LibraryManifest::new(name, "1.0.0");
        let install = LoafInstallRecord {
            schema: INSTALL_RECORD_SCHEMA,
            ..Default::default()
        };
        let install = manifest.prepare_install_record(&install, false)?;
        let encoded = manifest.publication_header()?;
        fs::write(&manifest_path, &encoded)?;
        manifest.write_test_loaf_facts(&manifest_path.with_extension("incnfacts"), &encoded, Some(install))?;
        let expected = ExecutableSurface::of(&manifest);
        let selected = IndexedLoaf::open(
            name.to_owned(),
            LoafNamespace::Dependency { key: name.to_owned() },
            root.path().to_owned(),
            name,
        )?;

        let stable =
            selected.read_path_executable(|values, identity| values.surface(&identity.name, &identity.version))?;
        assert_eq!(stable.as_ref(), Some(&expected));

        let replacement = manifest_path.with_extension("replacement");
        manifest.version = "1.0.1".to_owned();
        fs::write(&replacement, manifest.publication_header()?)?;
        let mut replaced = false;
        let result = selected.read_path_executable(|values, identity| {
            let surface = values.surface(&identity.name, &identity.version)?;
            assert_eq!(surface, expected);
            fs::rename(&replacement, &manifest_path).map_err(|source| LibraryManifestError::Read {
                path: manifest_path.clone(),
                source,
            })?;
            replaced = true;
            Ok(surface)
        });
        assert!(replaced, "the typed projection did not replace the selected manifest");
        let Err(LoafIndexError::Unreadable { path, reason }) = &result else {
            return Err(format!("expected a stale manifest refusal after decode, got {result:?}").into());
        };
        assert_eq!(path, &manifest_path);
        assert_eq!(reason, "the manifest changed after its inventory was admitted");
        Ok(())
    }
}
