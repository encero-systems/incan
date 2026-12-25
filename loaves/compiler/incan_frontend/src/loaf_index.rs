//! The compiled Loaves a compilation reaches, and the one index every consumer reads them through (DD-0007).
//!
//! A compiled Loaf is one artifact directory per profile: its library manifest (`<name>.incnlib`), its governed bodies
//! (`<name>.incnbody`), its library unit (`lib<crate>.rlib`), the unit's native closure (`<name>.native.json`), and,
//! when it has one, a manifest-authenticated Rust facet: Rust records in the same publication, read at the index
//! revision its manifest names. An ordinary dependency owns `pub::<key>`; a standard package owns the `std.*` roots the
//! compiler-pinned [`STANDARD_PACKAGE_NAMESPACE_POLICIES`] assign to it. A module path resolves to exactly one entry.

//! Here `<name>` is the shared artifact stem: unchanged for bare packages and reversibly encoded for scoped ones.

use incan_loaf_names::native_crate_name;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use incan_lang::interop::RustItemMetadata;
use incan_lang::lang::standard_packages::{STANDARD_PACKAGE_NAMESPACE_POLICIES, StandardPackageNamespacePolicy};
use incan_vocab::{KeywordActivation, KeywordRegistration};

use crate::rust_abi_cache::RustAbiCache;

mod artifact;
pub use artifact::{LIBRARY_MANIFEST_EXTENSION, LoafArtifact, LoafIdentity};
mod compiler_record_set;
pub use compiler_record_set::InstalledRecordReads;
pub use compiler_record_set::install_directory_reader;
mod demand_journal;
use demand_journal::DemandJournal;
pub(crate) use demand_journal::{DemandTrial, TrialDemands};
mod lazy_entry;
mod manifest_input;
mod namespace_members;
pub(crate) use namespace_members::NamespaceMemberSelection;
pub use namespace_members::PublicNamespaceRecord;
mod native_reference;
mod private_record;
mod published_artifact;
pub(crate) use published_artifact::read_fact_manifest;
mod retained;
mod rust_fact_lookup;
mod rust_facts;
mod rust_witnesses;
pub use rust_witnesses::{RustLookupCapture, RustLookupError, RustLookupWitness, RustWitnessError};

use lazy_entry::IndexedLoaf;
pub use lazy_entry::{CHECKED_BODY_ARCHIVE_EXTENSION, EXECUTABLE_REPRESENTATION_EXTENSION};
pub use native_reference::{NATIVE_CLOSURE_SCHEMA, NativeAnchors, PublishedNativeClosure, UnpublishableNativePath};

/// What this process keeps of the Loaves it read: each store, how many readings it holds and their files' bytes.
pub fn retained_inventory() -> [(&'static str, usize, u64); 4] {
    retained::inventory()
}

/// Release the decoded Loaf artifacts, their executable surfaces, and installed record groups held by this process.
pub fn release_retained_loaves() {
    settle_retained_loaves(false);
}

/// Release every Loaf reading this process keeps, Rust ABI indexes included, and its installed record groups: an idle
/// worker holds nothing between requests.
pub fn release_every_loaf_reading() {
    retained::release_all();
    compiler_record_set::release_admitted_groups();
}

/// Release request-owned installed record groups. A continuing worker can keep bounded, generation-guarded path
/// manifest and executable surface views for its next request.
pub fn settle_retained_loaves(keep_path_artifacts: bool) {
    if !keep_path_artifacts {
        retained::release_artifacts();
    }
    compiler_record_set::release_admitted_groups();
}

/// Publish one private cache record atomically: write `bytes` to a new owner-only file beside `path`, named with this
/// process and `suffix`, and rename it over `path`. The file is owner-only on every host ([`private_record`]). A failed
/// write removes the temporary file; concurrent readers see either the old record or the complete new one. The file is
/// closed before it gets its name, because on Windows its creating handle shares it with nobody. A program that holds
/// either file for a moment is waited for there.
pub(crate) fn publish_private_record(path: &Path, bytes: &[u8], suffix: &str) -> std::io::Result<()> {
    use std::io::Write;
    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::other("the private record has no parent directory"))?;
    std::fs::create_dir_all(parent)?;
    let temporary = path.with_extension(format!("{}.{suffix}", std::process::id()));
    let mut file = private_record::create_owner_only(&temporary)?;
    let written = file.write_all(bytes);
    drop(file);
    let result = written.and_then(|()| incan_std_primitives::held_files::replace_file_when_free(&temporary, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

use incan_semantics_core::{CanonicalSymbolId, SymbolOrigin};

use crate::library_manifest::executable_ranges::{RangeHead, RangeRecord};
use crate::library_manifest::executable_surface::ExecutableSurface;
use crate::library_manifest::{ExportIdentity, LibraryManifest};

impl LoafNativeClosure {
    /// Read the native closure of the Loaf `name` in `dir` without reading its manifest: linking needs only the
    /// closure file, and a Loaf the program never imports must not be decoded to link it. Anchored references resolve
    /// against the current home's `anchors`; a legacy closure's relative paths name their targets from `dir`.
    pub fn read(dir: &Path, name: &str, anchors: &NativeAnchors) -> Result<Self, LoafIndexError> {
        Self::read_anchored(dir, name, anchors)
    }
}

/// `path` as a usable one: as written when absolute, otherwise joined onto `directory` with `.` and `..` components
/// collapsed lexically, so equal artifacts reached from different Loaves compare equal.
fn located(directory: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        return path.to_path_buf();
    }
    let mut result = directory.to_path_buf();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                result.pop();
            }
            other => result.push(other.as_os_str()),
        }
    }
    result
}

/// A library unit's native closure (`<name>.native.json`) as a consumer links it: the crates it links by name and the
/// directories their own dependencies are found in, at their locations in the current home. The published file holds
/// anchored references instead ([`PublishedNativeClosure`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LoafNativeClosure {
    /// The crates the unit links, by crate name and rlib.
    pub externs: Vec<(String, PathBuf)>,
    /// The directories the linked crates' own dependencies are found in.
    pub search: Vec<PathBuf>,
    /// The crates a consumer must name directly because the unit exports attribute macros: rustc expands such a macro
    /// in the applying crate, where its output names the unit's own Rust crates. Empty unless the unit exports one.
    #[serde(default)]
    pub macro_externs: Vec<(String, PathBuf)>,
}

/// The namespace one Loaf owns in a compilation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoafNamespace {
    /// An ordinary dependency, imported as `pub::<key>`.
    Dependency {
        /// The dependency key the consumer's manifest declares.
        key: String,
    },
    /// A standard package, owning the `std.*` roots its compiler-pinned policy assigns.
    Standard {
        /// The package's policy.
        policy: &'static StandardPackageNamespacePolicy,
    },
}

/// One Loaf of a compilation and the namespace it owns.
#[derive(Debug, Clone)]
pub struct LoafEntry {
    /// The key the entry is indexed by: the dependency key, or the standard package's name.
    pub key: String,
    /// The namespace the Loaf owns.
    pub namespace: LoafNamespace,
    /// The compiled Loaf.
    pub artifact: LoafArtifact,
}

impl LoafEntry {
    /// Whether this Loaf owns `module` (`["pub", key, ..]` for a dependency, `["std", root, ..]` for a standard
    /// package).
    pub fn owns(&self, module: &[String]) -> bool {
        owns(&self.namespace, module)
    }

    /// The path this Loaf's public modules are bound under: `["pub", key]` for a dependency, `["std"]` for a standard
    /// package, whose manifest spells its modules without the `std` root.
    pub fn binding_root(&self) -> Vec<String> {
        binding_root(&self.namespace)
    }
}

/// The path a Loaf owning `namespace` binds its public modules under (see [`LoafEntry::binding_root`]).
fn binding_root(namespace: &LoafNamespace) -> Vec<String> {
    match namespace {
        LoafNamespace::Dependency { key } => vec!["pub".to_owned(), key.clone()],
        LoafNamespace::Standard { .. } => vec!["std".to_owned()],
    }
}

/// What the index admitted of one Loaf before anything demands its manifest: its key, binding root and package name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedLoaf {
    /// The key the entry is indexed by.
    pub key: String,
    /// The path its public modules are bound under (see [`LoafEntry::binding_root`]).
    pub binding_root: Vec<String>,
    /// Its package name, which names its artifacts and its records.
    pub name: String,
}

/// A Loaf the index cannot hold.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LoafIndexError {
    /// An artifact or native fact cache is missing, unreadable, malformed, or names another Loaf.
    #[error("cannot read the Loaf artifact {}: {reason}", path.display())]
    Unreadable {
        /// The artifact path.
        path: PathBuf,
        /// What failed.
        reason: String,
    },
    /// Two entries share one key.
    #[error("two Loaves are indexed as `{key}`")]
    DuplicateKey {
        /// The repeated key.
        key: String,
    },
    /// No standard package policy names this package.
    #[error("`{package}` is not a standard package")]
    UnknownStandardPackage {
        /// The package name.
        package: String,
    },
}

/// Every Loaf a compilation reaches, each owning its namespace.
#[derive(Debug, Clone, Default)]
pub struct LoafIndex {
    entries: BTreeMap<String, IndexedLoaf>,
    /// Catalog keys by declaring package, shared by clones of the same immutable inventory.
    package_keys: Arc<OnceLock<BTreeMap<String, Vec<String>>>>,
    /// The dependency Loaves' published Rust paths, built at the first ask and shared by every unit's clone of this
    /// immutable inventory.
    published_rust_paths: Arc<OnceLock<Arc<BTreeSet<String>>>>,
    /// Indexed providers whose own native archive the unit selected.
    native_links: BTreeSet<String>,
    /// Keys of the Loaves whose source is a copy Oven admitted from a local directory.
    admitted_copies: BTreeSet<String>,
    /// The project library a program unit links its entry `main` from, when that library holds its entry module.
    program_entry_library: Option<String>,
    /// The ABI caches of the Rust crates the compilation links: the toolchain's standard crates and each compiled
    /// unit's.
    rust_abi_caches: Vec<rust_facts::BoundRustAbi>,
    /// The Rust crates the unit declares itself, read in the unit's session rather than from a standard Loaf's
    /// closure.
    declared_rust_crates: BTreeSet<String>,
    bound_rust_crates: BTreeSet<String>,
    /// Bounded Rust-fact extractions for paths no complete cache holds, retained as a publication read on demand, as a
    /// Loaf's Rust facet is, instead of expanding every trait implementation into the session heap.
    rust_fact_cache: Option<Arc<RustAbiCache>>,
    /// Direct facts used by focused frontend tests that write no publication.
    #[cfg(test)]
    rust_facts: BTreeMap<String, RustItemMetadata>,
    /// Paths the compiler asked rustc to describe that it described nothing at: no public item of the crate the unit
    /// selects has the path.
    absent_rust_paths: BTreeSet<String>,
    /// Local Rust crates whose facts checked metadata may not read, by crate name.
    unadmitted_rust: BTreeMap<String, crate::unadmitted_rust::UnadmittedRustCrate>,
    /// Items already resolved through the lookup order, decoded once and shared: the checker asks for the same
    /// items many times, and a trait's metadata carries every implementation it has.
    resolved_rust_items: Arc<Mutex<rust_facts::ResolvedRustItems>>,
    /// Witnesses belong to one explicitly requested checking or validation activation.
    rust_witnesses: Option<RustLookupCapture>,
    /// Ordered provider and ABI refusals observed by this activation.
    demands: DemandJournal,
}

impl LoafIndex {
    /// Share settled readings while isolating failures from unused runtime prefetches in this request.
    pub fn runtime_prefetch(&self) -> Self {
        let mut index = self.clone();
        index.demands = self.demands.prefetch();
        for entry in index.entries.values_mut() {
            entry.isolate_pending_demands(&index.demands);
        }
        index
    }

    /// Read an immutable Rust ABI index under current file-generation guards, opening an unchanged file once per
    /// process: records mode included, since the index is one file whose generation is observed around every
    /// request, whatever names the Loaves beside it. The returned index owns no session or
    /// resolved source state; each compilation installs it into its own fresh lookup environment.
    pub fn read_rust_abi_cache(path: &Path) -> Result<Arc<RustAbiCache>, LoafIndexError> {
        retained::abi(path).map_err(|reason| LoafIndexError::Unreadable {
            path: path.to_owned(),
            reason,
        })
    }

    /// Index `entries`, refusing two entries under one key.
    pub fn new(entries: impl IntoIterator<Item = LoafEntry>) -> Result<Self, LoafIndexError> {
        let mut indexed = BTreeMap::new();
        let demands = DemandJournal::default();
        for entry in entries {
            let key = entry.key.clone();
            if indexed
                .insert(key.clone(), IndexedLoaf::admitted(entry).with_demands(&demands))
                .is_some()
            {
                return Err(LoafIndexError::DuplicateKey { key });
            }
        }
        Ok(Self {
            entries: indexed,
            package_keys: Arc::default(),
            published_rust_paths: Arc::default(),
            native_links: BTreeSet::new(),
            admitted_copies: BTreeSet::new(),
            program_entry_library: None,
            rust_abi_caches: Vec::new(),
            declared_rust_crates: BTreeSet::new(),
            bound_rust_crates: BTreeSet::new(),
            rust_fact_cache: None,
            #[cfg(test)]
            rust_facts: BTreeMap::new(),
            absent_rust_paths: BTreeSet::new(),
            unadmitted_rust: BTreeMap::new(),
            resolved_rust_items: Arc::default(),
            rust_witnesses: None,
            demands,
        })
    }

    /// Record which indexed providers the unit links from their exact native artifact paths. A source interface
    /// can have the same manifest name and shape as a compiled Loaf, so only the unit's native inputs settle this.
    pub fn bind_native_loaves<'a>(&mut self, externs: impl IntoIterator<Item = (&'a str, &'a Path)>) {
        let externs: BTreeMap<_, _> = externs.into_iter().collect();
        self.native_links = self
            .entries
            .iter()
            .filter_map(|(key, indexed)| {
                let alias = native_crate_name(&indexed.name);
                let artifact = externs.get(alias.as_str())?;
                (*artifact == indexed.dir.join(format!("lib{alias}.rlib")).as_path()).then(|| key.clone())
            })
            .collect();
    }

    /// Record which indexed Loaves the unit reads from a copy Oven admitted from a local directory.
    pub fn bind_admitted_copies<'a>(&mut self, keys: impl IntoIterator<Item = &'a str>) {
        self.admitted_copies = keys
            .into_iter()
            .filter(|key| self.entries.contains_key(*key))
            .map(str::to_owned)
            .collect();
    }

    /// Record the project library this program unit links its entry `main` from. Set only for a program whose entry
    /// module that library holds; executable resolution reads the listed entry from it and from no other library.
    pub fn bind_program_entry_library(&mut self, library: Option<&str>) {
        self.program_entry_library = library.map(str::to_owned);
    }

    /// The project library the unit links its entry `main` from, if any.
    pub fn program_entry_library(&self) -> Option<&str> {
        self.program_entry_library.as_deref()
    }

    /// The package name of the Loaf under `key` when the unit reads it from an admitted copy, which `oven update`
    /// with that name admits again.
    pub fn admitted_copy_name(&self, key: &str) -> Option<&str> {
        if !self.admitted_copies.contains(key) {
            return None;
        }
        self.entries.get(key).map(|indexed| indexed.name.as_str())
    }

    /// Whether this exact inventory entry supplies a native archive to the current unit.
    pub(crate) fn links_native_loaf(&self, key: &str) -> bool {
        self.native_links.contains(key)
    }

    /// Admit every location's inventory while deferring full manifests to canonical demand. Each inventory records
    /// all global contributors and shipped Rust paths; missing or stale private proofs require full admission.
    pub fn deferred(
        locations: impl IntoIterator<Item = (String, String, PathBuf, bool)>,
    ) -> Result<Self, LoafIndexError> {
        let locations: Vec<_> = locations.into_iter().collect();
        let mut contributors = BTreeMap::new();
        if compiler_record_set::configured() {
            let mut profiles = BTreeMap::<&str, (&Path, BTreeSet<String>)>::new();
            for (_, name, dir, standard) in &locations {
                if *standard && let Some(profile @ ("debug" | "release")) = dir.file_name().and_then(|n| n.to_str()) {
                    profiles
                        .entry(profile)
                        .or_insert_with(|| (dir.as_path(), BTreeSet::new()))
                        .1
                        .insert(name.clone());
                }
            }
            for (profile, (dir, names)) in profiles {
                contributors.insert(
                    profile.to_owned(),
                    compiler_record_set::admit_capabilities(dir, &names)?,
                );
            }
        }
        let mut index = Self::default();
        for (key, name, dir, standard) in locations {
            let namespace = if standard {
                let policy = STANDARD_PACKAGE_NAMESPACE_POLICIES
                    .iter()
                    .find(|policy| policy.package_name == name)
                    .ok_or_else(|| LoafIndexError::UnknownStandardPackage { package: name.clone() })?;
                LoafNamespace::Standard { policy }
            } else {
                LoafNamespace::Dependency { key: key.clone() }
            };
            let flags = standard
                .then(|| {
                    dir.file_name()
                        .and_then(|v| v.to_str())
                        .and_then(|profile| contributors.get(profile))
                        .and_then(|flags| flags.get(&name).copied())
                })
                .flatten();
            let entry = match flags {
                Some(flags) => IndexedLoaf::contributor(key.clone(), namespace, dir, name, flags),
                None => IndexedLoaf::open(key.clone(), namespace, dir, &name)?,
            };
            if index
                .entries
                .insert(key.clone(), entry.with_demands(&index.demands))
                .is_some()
            {
                return Err(LoafIndexError::DuplicateKey { key });
            }
        }
        Ok(index)
    }

    /// Canonical demand with explicit artifact failure, distinct from an absent namespace. Nullable checker lookup
    /// adapters retain failures in the entry; `validate_demands` must gate successful analysis and closure publication.
    #[track_caller]
    pub fn demand(&self, key: &str) -> Result<Option<&LoafEntry>, LoafIndexError> {
        let Some(indexed) = self.entries.get(key) else {
            return Ok(None);
        };
        let entry = indexed.demand()?;
        Ok(Some(entry))
    }

    /// Select the installed range head bound to this inventory or the original whole-surface reader for older
    /// publications.
    pub(crate) fn executable_surface_artifact(
        &self,
        key: &str,
    ) -> Result<Option<(Arc<ExecutableSurface>, PathBuf, Option<Arc<RangeHead>>)>, LoafIndexError> {
        let Some(indexed) = self.entries.get(key) else {
            return Ok(None);
        };
        let identity = &indexed.summary()?.identity;
        if compiler_record_set::configured()
            && let Some(head) = compiler_record_set::range_head(&indexed.dir, &identity.name)?
        {
            if head.package != identity.name
                || head.version != identity.version
                || head.manifest_digest != identity.digest
                || head.payload_offset > head.file_bytes
                || !incan_semantics_core::executable_representation::supports_version(
                    head.descriptor.representation_version,
                )
            {
                return Err(LoafIndexError::Unreadable {
                    path: indexed.bodies_path(),
                    reason: "sealed executable range head differs from admitted package".into(),
                });
            }
            let surface = ExecutableSurface {
                name: head.package.clone(),
                version: head.version.clone(),
                descriptor: Some(head.descriptor.clone()),
                public_identities: BTreeSet::new(),
            };
            return Ok(Some((Arc::new(surface), indexed.bodies_path(), Some(head))));
        }
        Ok(Some((indexed.executable_surface()?, indexed.bodies_path(), None)))
    }

    /// Resolve one qualified membership under a selected range head. An absent row in this pin is an absent
    /// declaration.
    pub(crate) fn executable_range(
        &self,
        key: &str,
        identity: &CanonicalSymbolId,
    ) -> Result<Option<Arc<RangeRecord>>, LoafIndexError> {
        let Some(indexed) = self.entries.get(key) else {
            return Ok(None);
        };
        compiler_record_set::range_record(
            &indexed.dir,
            &indexed.name,
            &incan_semantics_core::encode_checked_declaration_identity(identity),
        )
    }

    /// Read the authenticated manifest projection needed to resolve executable declarations.
    pub fn execution_manifest(&self, key: &str) -> Result<Option<Arc<LibraryManifest>>, LoafIndexError> {
        let Some(indexed) = self.entries.get(key) else {
            return Ok(None);
        };
        Ok(Some(indexed.execution_manifest()?))
    }

    /// Read the runtime callables native lowering binds in one Loaf, without its contract metadata.
    pub fn runtime_bindings(
        &self,
        key: &str,
    ) -> Result<Option<Arc<Vec<incan_semantics_core::body_ir::RuntimeCallableBinding>>>, LoafIndexError> {
        let Some(indexed) = self.entries.get(key) else {
            return Ok(None);
        };
        Ok(Some(indexed.runtime_bindings()?))
    }

    /// Whether this unit can address a runtime Loaf against its selected record set.
    /// Older installed inventories are consulted on the first requested path that has no individual record.
    pub fn can_query_runtime_bindings(&self, key: &str) -> bool {
        compiler_record_set::configured() && self.entries.contains_key(key)
    }

    /// Resolve the one public runtime path requested by lowering and authenticate the stored binding's ownership.
    pub fn runtime_binding(
        &self,
        key: &str,
        path: &str,
    ) -> Result<Option<incan_semantics_core::body_ir::RuntimeCallableBinding>, LoafIndexError> {
        let Some(indexed) = self.entries.get(key) else {
            return Ok(None);
        };
        tracing::trace!(target: "incan::invocation", phase = "dependency_fact", loaf = %indexed.name,
            family = "runtime-binding", name = path);
        indexed.runtime_binding(path)
    }

    /// Resolve an authored spelling to the published declaration rows it names.
    pub(crate) fn declaration_sources(
        &self,
        library: &str,
        name: &str,
    ) -> Result<Option<Vec<crate::library_manifest::declaration_records::DeclarationSource>>, LoafIndexError> {
        use crate::library_manifest::compiler_records::RecordFamily;
        let Some(indexed) = self.entries.get(library) else {
            return Ok(None);
        };
        let Some(values) = indexed.named_records(RecordFamily::DeclarationSource.as_str(), name)? else {
            return Ok(None);
        };
        let [value] = values.as_slice() else {
            return Err(LoafIndexError::Unreadable {
                path: indexed.dir.clone(),
                reason: format!("ambiguous declaration source `{name}`"),
            });
        };
        serde::Deserialize::deserialize(value)
            .map(Some)
            .map_err(|error| LoafIndexError::Unreadable {
                path: indexed.dir.clone(),
                reason: format!("invalid declaration source `{name}`: {error}"),
            })
    }

    /// Borrow the authored declaration selected by its stable kind and identity.
    pub(crate) fn scoped_declaration(
        &self,
        library: &str,
        key: &internal_models_native::library_declaration_rows::LibraryDeclarationKey,
    ) -> Result<Option<Arc<crate::api_metadata::ApiDeclaration>>, LoafIndexError> {
        let Some(indexed) = self.entries.get(library) else {
            return Ok(None);
        };
        indexed.scoped_declaration(key)
    }

    /// One public namespace of the Loaf indexed as `key`, by its path, from its own record without demanding the
    /// Loaf's manifest. `None` when the installed set holds no such record; the caller then reads the manifest.
    pub fn public_namespace(
        &self,
        key: &str,
        path: &[String],
    ) -> Result<Option<Arc<PublicNamespaceRecord>>, LoafIndexError> {
        let Some(indexed) = self.entries.get(key) else {
            return Ok(None);
        };
        tracing::trace!(
            target: "incan::invocation", phase = "dependency_fact", loaf = %indexed.name,
            family = "public-namespace", name = %path.join("::"),
        );
        indexed.public_namespace(path)
    }

    /// Select a member and its identities from the same authenticated namespace row.
    pub(crate) fn public_namespace_member(
        &self,
        key: &str,
        path: &[String],
        member: &str,
    ) -> Result<NamespaceMemberSelection, LoafIndexError> {
        let Some(indexed) = self.entries.get(key) else {
            return Ok(NamespaceMemberSelection::Unresolved);
        };
        tracing::trace!(target: "incan::invocation", phase = "dependency_fact", loaf = %indexed.name,
            family = "public-namespace", name = %path.join("::"));
        indexed.public_namespace_member(path, member)
    }

    /// Check the child row's parent-membership proof without opening its enclosing namespace.
    pub(crate) fn public_namespace_parent_membership(
        &self,
        key: &str,
        path: &[String],
    ) -> Result<Option<Option<bool>>, LoafIndexError> {
        let Some(indexed) = self.entries.get(key) else {
            return Ok(None);
        };
        Ok(indexed
            .public_namespace(path)?
            .map(|namespace| namespace.parent_members.as_ref().map(|members| !members.is_empty())))
    }

    /// The type scope of the module `module` of the Loaf indexed as `key`, from its own record; `None` when only its
    /// manifest can tell (see [`IndexedLoaf::type_scope`]).
    pub fn type_scope(
        &self,
        key: &str,
        module: &[String],
    ) -> Result<Option<Arc<crate::library_manifest::type_scope::ModuleTypeScope>>, LoafIndexError> {
        let Some(indexed) = self.entries.get(key) else {
            return Ok(None);
        };
        tracing::trace!(
            target: "incan::invocation", phase = "dependency_fact", loaf = %indexed.name,
            family = "type-scope", name = %module.join("::"),
        );
        indexed.type_scope(module)
    }

    /// Whether the Loaf indexed as `key` may export `name` at its package root: `Some(false)` only when its installed
    /// set proves it does not, from record names alone. An exported enum also publishes its variants and variant
    /// aliases there; a set that holds an enum without naming them, as one converted before they were record names
    /// does, is never proven. `None` when only its manifest can tell.
    pub fn may_export_at_root(&self, key: &str, name: &str) -> Result<Option<bool>, LoafIndexError> {
        use crate::library_manifest::compiler_records::RecordFamily;
        const EXPORTS: [RecordFamily; 12] = [
            RecordFamily::Alias,
            RecordFamily::Partial,
            RecordFamily::Model,
            RecordFamily::Class,
            RecordFamily::Function,
            RecordFamily::Trait,
            RecordFamily::Enum,
            RecordFamily::EnumVariant,
            RecordFamily::TypeAlias,
            RecordFamily::Newtype,
            RecordFamily::Const,
            RecordFamily::Static,
        ];
        let Some(indexed) = self.entries.get(key) else {
            return Ok(None);
        };
        let Some(enums) = indexed.names_record(&[RecordFamily::Enum.as_str()], None)? else {
            return Ok(None);
        };
        if enums && indexed.names_record(&[RecordFamily::EnumVariant.as_str()], None)? != Some(true) {
            return Ok(Some(true));
        }
        let exports = EXPORTS.map(RecordFamily::as_str);
        indexed.names_record(&exports, Some(name))
    }

    /// The typed declaration records selected by a root export's family and spelling.
    pub(crate) fn root_declaration_records(
        &self,
        key: &str,
        family: crate::library_manifest::compiler_records::RecordFamily,
        name: &str,
    ) -> Result<Option<Arc<Vec<serde_json::Value>>>, LoafIndexError> {
        let Some(indexed) = self.entries.get(key) else {
            return Ok(None);
        };
        indexed.named_records(family.as_str(), name)
    }

    /// The install record selected for one compiled owner, or absence for a legacy publication.
    pub(crate) fn install_record(
        &self,
        key: &str,
    ) -> Result<Option<Arc<crate::library_manifest::install_record::LoafInstallRecord>>, LoafIndexError> {
        let Some(indexed) = self.entries.get(key) else {
            return Ok(None);
        };
        indexed.install_record()
    }

    /// What the index admitted of the entry indexed as `key`, without demanding its manifest.
    pub fn admitted(&self, key: &str) -> Option<AdmittedLoaf> {
        let indexed = self.entries.get(key)?;
        Some(AdmittedLoaf {
            key: indexed.key.clone(),
            binding_root: binding_root(&indexed.namespace),
            name: indexed.name.clone(),
        })
    }

    /// What the index admitted of the one entry owning `module`, without demanding its manifest.
    pub fn admitted_owner_of(&self, module: &[String]) -> Option<AdmittedLoaf> {
        let indexed = self.entries.values().find(|entry| entry.owns(module))?;
        self.admitted(&indexed.key)
    }

    /// Refuse any failed demand, or a Rust ABI cache read that failed, before an analysis or executable closure can be
    /// accepted. Untouched entries stay lazy.
    pub fn validate_demands(&self) -> Result<(), LoafIndexError> {
        self.demands.check()
    }

    /// Give an overload trial private demand and Rust witness publication.
    pub(crate) fn begin_candidate_demands(&self) -> DemandTrial {
        self.demands.trial(self.rust_witnesses.is_some())
    }

    /// Attach only the selected overload's proof to the containing check.
    pub(crate) fn publish_candidate_demands(&self, demands: TrialDemands) {
        demands.publish(self.rust_witnesses.as_ref());
    }

    /// Declared keys without reading manifests or recording a semantic lookup.
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.entries.keys().map(String::as_str)
    }

    /// Package names come from the unit. Only duplicate names require identity materialization for disambiguation.
    pub fn package_names(&self) -> impl Iterator<Item = (&str, &str)> {
        self.entries
            .iter()
            .map(|(key, entry)| (key.as_str(), entry.name.as_str()))
    }
    /// The identity of the indexed entry under `key`, read from its metadata record on first demand. `None` when no
    /// entry has that key; an error when the record is unreadable, missing or disagrees with the global contributors.
    pub fn package_identity(&self, key: &str) -> Result<Option<&LoafIdentity>, LoafIndexError> {
        self.entries
            .get(key)
            .map(|entry| entry.summary().map(|s| &s.identity))
            .transpose()
    }

    /// Admitted identities without decoding complete manifests; package ambiguity is checked before loading bodies.
    pub fn identities(&self) -> impl Iterator<Item = (&str, &LoafIdentity)> {
        self.entries
            .iter()
            .filter_map(|(key, entry)| entry.summary().ok().map(|s| (key.as_str(), &s.identity)))
    }

    /// Admitted identities and their namespace ownership without decoding complete manifests. Consumers that need
    /// only graph or report headers must use this inventory view instead of demanding semantic declarations.
    pub fn admitted_identities(&self) -> impl Iterator<Item = (&str, &LoafIdentity, &LoafNamespace)> {
        self.entries.iter().filter_map(|(key, entry)| {
            entry
                .summary()
                .ok()
                .map(|s| (key.as_str(), &s.identity, &entry.namespace))
        })
    }

    /// Whether a compiler-pinned standard package owns a canonical package identity.
    pub fn is_standard_package(&self, package: &str) -> bool {
        self.entries
            .values()
            .any(|entry| matches!(entry.namespace, LoafNamespace::Standard { .. }) && entry.name == package)
    }

    /// Add the ABI cache of linked Rust crates; it answers after the Loaves' own shipped ABI.
    pub fn add_rust_abi_cache(&mut self, cache: Arc<RustAbiCache>) {
        self.rust_abi_caches.push(rust_facts::BoundRustAbi {
            cache,
            library: None,
            receipt: None,
            aliases: Vec::new(),
        });
        self.forget_resolved_rust_items();
    }

    /// The paths of Loaves whose declared Rust facet this compiler does not read; their units extract them.
    pub fn stale_shipped_rust_paths(&self) -> BTreeSet<String> {
        self.entries
            .values()
            .flat_map(|entry| entry.stale_rust_paths().cloned())
            .collect()
    }

    /// Name the Rust crates the unit declares. Private indexed snapshots do not answer for them, so their facts come
    /// from the unit's own caches and extraction. Explicit dependency reexports retain their declared ABI.
    pub fn declare_rust_crates(&mut self, crates: impl IntoIterator<Item = String>) {
        self.declared_rust_crates = crates.into_iter().collect();
        self.forget_resolved_rust_items();
    }

    /// Add one encoded bounded Rust-fact extraction for `requested`; it answers after complete ABI caches. A requested
    /// path the extraction does not contain is absent from the selected crate's public API.
    pub fn add_rust_fact_cache(&mut self, requested: &BTreeSet<String>, facts: Arc<RustAbiCache>) {
        self.absent_rust_paths
            .extend(requested.iter().filter(|path| !facts.contains(path)).cloned());
        self.rust_fact_cache = Some(facts);
        self.forget_resolved_rust_items();
    }

    /// Add direct facts for a focused frontend test without introducing cache-format setup into that test.
    #[cfg(test)]
    pub fn add_rust_facts(&mut self, requested: &BTreeSet<String>, facts: BTreeMap<String, RustItemMetadata>) {
        self.absent_rust_paths
            .extend(requested.iter().filter(|path| !facts.contains_key(*path)).cloned());
        self.rust_facts.extend(facts);
        self.forget_resolved_rust_items();
    }

    /// Whether rustc, asked to describe `canonical_path`, described nothing there. A path rustc was never asked about
    /// is not absent: it has no facts either way.
    pub fn rust_path_is_absent(&self, canonical_path: &str) -> bool {
        self.absent_rust_paths.contains(canonical_path)
    }

    /// Mark a local Rust crate whose facts checked metadata may not read; a reason already recorded stays.
    pub fn mark_unadmitted_rust(&mut self, unadmitted: crate::unadmitted_rust::UnadmittedRustCrate) {
        self.unadmitted_rust
            .entry(unadmitted.crate_name.clone())
            .or_insert(unadmitted);
    }

    /// Why checked metadata may not read `crate_name`'s facts, when it may not.
    pub fn unadmitted_rust(&self, crate_name: &str) -> Option<&crate::unadmitted_rust::UnadmittedRustCrate> {
        self.unadmitted_rust.get(crate_name)
    }

    /// Drop resolved items after a source is added, so the lookup order decides again; this index gets its own
    /// store instead of clearing one that a clone shares.
    fn forget_resolved_rust_items(&mut self) {
        self.resolved_rust_items = Arc::default();
    }

    /// The entry for one dependency, read from its artifact directory.
    pub fn dependency(key: &str, name: &str, dir: &Path) -> Result<LoafEntry, LoafIndexError> {
        Ok(LoafEntry {
            key: key.to_owned(),
            namespace: LoafNamespace::Dependency { key: key.to_owned() },
            artifact: LoafArtifact::read(dir, name)?,
        })
    }

    /// The entry for one standard package, read from its artifact directory.
    pub fn standard(package: &str, dir: &Path) -> Result<LoafEntry, LoafIndexError> {
        let policy = STANDARD_PACKAGE_NAMESPACE_POLICIES
            .iter()
            .find(|policy| policy.package_name == package)
            .ok_or_else(|| LoafIndexError::UnknownStandardPackage {
                package: package.to_owned(),
            })?;
        Ok(LoafEntry {
            key: policy.package_name.to_owned(),
            namespace: LoafNamespace::Standard { policy },
            artifact: LoafArtifact::read(dir, policy.package_name)?,
        })
    }

    /// Every entry, in key order.
    pub fn entries(&self) -> impl Iterator<Item = &LoafEntry> {
        self.entries.values().filter_map(|entry| entry.demand().ok())
    }

    /// Read the provider-operation environment as a manifest contract, retaining every nonempty contributor. Empty
    /// inventories contribute no facts; deciding which operations execute remains with checked Body IR.
    pub fn provider_operation_entries(&self) -> impl Iterator<Item = &LoafEntry> {
        self.entries
            .values()
            .filter(|entry| entry.globals.provider_operations)
            .filter_map(|entry| entry.demand().ok())
    }

    /// Read the native-union catalog without silently dropping an unimported producer's layout contract. Lowering
    /// selects from this existing environment; reachability reuse must retain every nonempty contributor.
    pub fn native_union_entries(&self) -> impl Iterator<Item = &LoafEntry> {
        self.entries
            .values()
            .filter(|entry| entry.summary().is_ok_and(|summary| summary.native_unions))
            .filter_map(|entry| entry.demand().ok())
    }

    /// The entry indexed as `key`.
    #[track_caller]
    pub fn entry(&self, key: &str) -> Option<&LoafEntry> {
        self.demand(key).ok().flatten()
    }

    /// Reopen fixture inventories without their already decoded manifests.
    #[cfg(test)]
    pub(crate) fn with_deferred_fixture_manifests(mut self) -> Result<Self, LoafIndexError> {
        for entry in self.entries.values_mut() {
            *entry = IndexedLoaf::known(
                entry.key.clone(),
                entry.namespace.clone(),
                entry.dir.clone(),
                entry.summary()?.clone(),
            )
            .with_demands(&self.demands);
        }
        Ok(self)
    }

    /// Fixture manifests whose contents were demanded, including failed reads.
    #[cfg(test)]
    pub(crate) fn demanded_fixture_manifests(&self) -> Vec<&str> {
        self.entries
            .values()
            .filter(|entry| entry.was_demanded())
            .map(|entry| entry.key.as_str())
            .collect()
    }

    /// The one entry owning `module`, if any.
    pub fn owner_of(&self, module: &[String]) -> Option<&LoafEntry> {
        let entry = self.entries.values().find(|entry| entry.owns(module))?;
        self.entry(&entry.key)
    }

    /// The keys of the indexed Loaves whose package is `library`, in catalog order, from a name map built once per
    /// index at the first ask.
    pub fn package_keys(&self, library: &str) -> &[String] {
        let keys = self.package_keys.get_or_init(|| {
            let mut keys = BTreeMap::<String, Vec<String>>::new();
            for (key, entry) in &self.entries {
                keys.entry(entry.name.clone()).or_default().push(key.clone());
            }
            keys
        });
        keys.get(library).map_or(&[], Vec::as_slice)
    }

    /// Look up the catalog candidates that name a package, in the same order as the admitted catalog.
    fn entries_for_package(&self, library: &str) -> impl Iterator<Item = &IndexedLoaf> {
        self.package_keys(library)
            .iter()
            .filter_map(|key| self.entries.get(key))
    }

    /// One package generation can supply a declaration. Multiple import keys for that same admitted generation
    /// retain their first catalog key; distinct generations that supply the same query are ambiguous.
    fn select_package_fact<'a, T>(&'a self, library: &str, fact: impl Fn(&'a LoafEntry) -> Option<T>) -> Option<T> {
        let mut candidates = self.entries_for_package(library);
        let (owner, selected) = candidates.find_map(|candidate| {
            let entry = candidate.demand().ok()?;
            fact(entry).map(|selected| (&entry.artifact.identity, selected))
        })?;
        for candidate in candidates {
            if candidate.summary().is_ok_and(|summary| &summary.identity == owner) {
                continue;
            }
            if candidate.demand().ok().and_then(&fact).is_some() {
                return None;
            }
        }
        Some(selected)
    }

    /// The Loaf that declares `canonical` (a package identity) among its public exports.
    ///
    /// Every Loaf a compilation reaches is indexed, transitive ones included, so the declaring Loaf is found by the
    /// identity's package and its identity graph rather than by walking import routes.
    pub fn declaring_loaf(&self, canonical: &CanonicalSymbolId) -> Option<&LoafEntry> {
        let SymbolOrigin::Package { library, .. } = &canonical.origin else {
            return None;
        };
        self.select_package_fact(library, |entry| {
            entry
                .artifact
                .manifest
                .contract_metadata
                .identity_graph
                .publishes(canonical)
                .then_some(entry)
        })
    }

    /// Find the exact published witness of a callable result or member field.
    pub fn stored_callable_witness(
        &self,
        canonical: &CanonicalSymbolId,
    ) -> Option<&crate::library_manifest::StoredCallableWitnessExport> {
        let SymbolOrigin::Package { library, .. } = &canonical.origin else {
            return None;
        };
        self.select_package_fact(library, |entry| {
            entry
                .artifact
                .manifest
                .contract_metadata
                .stored_callable_witnesses
                .iter()
                .find(|witness| witness.slot.represents(canonical))
        })
    }

    /// The public nominal export of `canonical` in its declaring Loaf: its shortest public path.
    pub fn public_nominal(&self, canonical: &CanonicalSymbolId) -> Option<(&LoafEntry, &ExportIdentity)> {
        let entry = self.declaring_loaf(canonical)?;
        let export = entry
            .artifact
            .manifest
            .contract_metadata
            .identity_graph
            .public_nominal(canonical)?;
        Some((entry, export))
    }

    /// Read the checked policy declaration from its selected package, including dependencies indexed under an alias.
    pub fn capability_declaration(
        &self,
        capability: &CanonicalSymbolId,
    ) -> Option<&incan_semantics_core::authority::CapabilityGrantDeclaration> {
        let SymbolOrigin::Package { library, .. } = &capability.origin else {
            return None;
        };
        self.select_package_fact(library, |entry| {
            entry
                .artifact
                .manifest
                .contract_metadata
                .provider
                .capability_declarations
                .iter()
                .find(|declaration| &declaration.identity == capability)
        })
    }

    /// The manifest of the Loaf indexed as `key`.
    #[track_caller]
    pub fn manifest(&self, key: &str) -> Option<&LibraryManifest> {
        self.entry(key).map(|entry| entry.artifact.manifest.as_ref())
    }

    /// Select the exact unambiguous package-root Rust re-export and its published identity from the path Loaf.
    pub(crate) fn root_rust_reexport_target(
        &self,
        key: &str,
        name: &str,
    ) -> Result<Option<(Vec<String>, CanonicalSymbolId)>, LoafIndexError> {
        let Some(entry) = self.entries.get(key) else {
            return Ok(None);
        };
        entry.root_rust_reexport_target(name)
    }

    /// Release every Rust item decoded so far, for this index and the clones that share its store, when checking is
    /// done. A standard type's metadata carries every implementation it has, so the items a checker decoded can
    /// outweigh the checked program; a later lookup decodes its item again through the same lookup order.
    pub fn release_resolved_rust_items(&self) {
        if let Ok(mut items) = self.resolved_rust_items.lock() {
            *items = rust_facts::ResolvedRustItems::default();
        }
    }

    /// Keyword registrations the indexed Loaves export, keyed by Loaf, for the consumer's parser.
    pub fn imported_vocab(&self) -> crate::parser::ImportedLibraryVocab {
        let mut map = std::collections::HashMap::new();
        for (key, entry) in &self.entries {
            if !entry.globals.vocabulary {
                continue;
            }
            tracing::trace!(target: "incan::invocation", phase = "dependency_family", loaf = %entry.name, family = "vocabulary");
            let Some(vocab) = entry.parser_vocabulary().ok().flatten() else {
                continue;
            };
            let registrations = vocab
                .keyword_registrations
                .iter()
                .filter_map(|registration| normalize_keyword_registration(key, registration))
                .collect::<Vec<_>>();
            if !registrations.is_empty() {
                map.insert(key.clone(), registrations);
            }
        }
        map
    }

    /// DSL surfaces the indexed Loaves export, keyed by Loaf.
    pub fn imported_dsl_surfaces(&self) -> crate::parser::ImportedLibraryDslSurfaces {
        let mut map = std::collections::HashMap::new();
        for (key, entry) in &self.entries {
            if !entry.globals.vocabulary {
                continue;
            }
            if let Ok(Some(vocab)) = entry.parser_vocabulary()
                && !vocab.dsl_surfaces.is_empty()
            {
                map.insert(key.clone(), vocab.dsl_surfaces.clone());
            }
        }
        map
    }
}

/// Namespace ownership depends only on the unit's declared binding and compiler-pinned standard-package policy.
fn owns(namespace: &LoafNamespace, module: &[String]) -> bool {
    match (namespace, module) {
        (LoafNamespace::Dependency { key }, [root, name, ..]) => root == "pub" && name == key,
        (LoafNamespace::Standard { policy }, [root, name, ..]) => {
            root == "std" && policy.namespace_roots.contains(&name.as_str())
        }
        _ => false,
    }
}

/// Normalize a Loaf's parser registration, keeping distinct placements and compound spellings.
///
/// Import activation defaults to the Loaf's own key. Preserve the order of registrations with the same leading name.
fn normalize_keyword_registration(key: &str, registration: &KeywordRegistration) -> Option<KeywordRegistration> {
    let mut seen = std::collections::HashSet::new();
    let mut keywords = registration
        .keywords
        .iter()
        .filter(|keyword| !keyword.name.trim().is_empty())
        .filter(|keyword| seen.insert(*keyword))
        .cloned()
        .collect::<Vec<_>>();
    if keywords.is_empty() {
        return None;
    }
    keywords.sort_by(|left, right| left.name.cmp(&right.name));
    let activation = match &registration.activation {
        KeywordActivation::Always => KeywordActivation::Always,
        KeywordActivation::OnImport { namespace } => KeywordActivation::OnImport {
            namespace: if namespace.trim().is_empty() {
                key.to_owned()
            } else {
                namespace.trim().to_owned()
            },
        },
        _ => return None,
    };
    Some(KeywordRegistration {
        activation,
        keywords,
        valid_decorators: registration.valid_decorators.clone(),
    })
}

#[cfg(test)]
mod scoped_name_tests;

#[cfg(test)]
mod resolved_item_tests;

#[cfg(test)]
mod forward_tests;
