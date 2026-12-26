//! Identity and authenticated artifact reads for one compiled Loaf.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use incan_loaf_names::artifact_stem;
use serde::{Deserialize, Serialize};

use super::{
    EXECUTABLE_REPRESENTATION_EXTENSION, LoafIndexError, LoafNativeClosure, NativeAnchors, compiler_record_set,
    retained,
};
use crate::library_manifest::{LibraryManifest, NATIVE_RECORD_REVISION};
use crate::rust_abi_cache::RustAbiCache;

/// The extension of a Loaf's library manifest, `<name>.incnlib`.
pub const LIBRARY_MANIFEST_EXTENSION: &str = "incnlib";

/// The identity of one compiled Loaf: its package, version, manifest digest and public feature projection.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct LoafIdentity {
    /// The Loaf's package name.
    pub name: String,
    /// The Loaf's exact version.
    pub version: String,
    /// The digest of the Loaf's library manifest.
    pub digest: String,
    /// The public features the artifact was compiled with.
    pub feature_projection: BTreeSet<String>,
}

impl LoafIdentity {
    /// A deterministic key for maps, reports and lock records: `name@version#digest[features]`.
    pub fn stable_key(&self) -> String {
        let features = self.feature_projection.iter().cloned().collect::<Vec<_>>().join(",");
        format!("{}@{}#{}[{}]", self.name, self.version, self.digest, features)
    }

    /// The key of the selection itself: `name@version[features]`, without the manifest digest. A compilation selects
    /// one artifact per package and version, so it names that artifact, and it stays the same across an edit of the
    /// package that changes its manifest.
    pub fn selection_key(&self) -> String {
        let features = self.feature_projection.iter().cloned().collect::<Vec<_>>().join(",");
        format!("{}@{}[{}]", self.name, self.version, features)
    }
}

/// One compiled Loaf: its identity, artifact directory and the library manifest read from it.
#[derive(Debug, Clone)]
pub struct LoafArtifact {
    /// The Loaf's identity.
    pub identity: LoafIdentity,
    /// The Loaf's package name, which names every file in its directory.
    pub name: String,
    /// The artifact directory for the compilation's profile.
    pub dir: PathBuf,
    /// The library manifest: public exports, vocabulary, soft keywords, contract metadata and Rust ABI.
    pub manifest: Arc<LibraryManifest>,
    /// The Loaf's Rust facet: its publication, read at the revision its manifest names.
    pub(super) rust_abi_cache: Option<Arc<RustAbiCache>>,
}

impl LoafArtifact {
    /// Read and validate the Loaf `name`, deriving its identity from the exact bytes decoded into the manifest.
    pub fn read(dir: &Path, name: &str) -> Result<Self, LoafIndexError> {
        if compiler_record_set::configured()
            && let Some((manifest, digest)) = compiler_record_set::read(dir, name)?
        {
            return Self::from_records(dir, name, manifest, digest);
        }
        retained::artifact(dir, name)
    }

    /// Read the Loaf `name` with its checked API documentation, for readers that show documentation. Compiles use
    /// [`Self::read`], which never opens an installed Loaf's documentation records.
    pub fn read_documented(dir: &Path, name: &str) -> Result<Self, LoafIndexError> {
        if compiler_record_set::configured()
            && let Some((manifest, digest)) = compiler_record_set::read_documented(dir, name)?
        {
            return Self::from_records(dir, name, manifest, digest);
        }
        if let Some(artifact) = Self::read_path_records(dir, name, true)? {
            return Ok(artifact);
        }
        Self::read(dir, name)
    }

    /// An installed Loaf whose manifest came from its authenticated compiler records.
    pub(super) fn from_records(
        dir: &Path,
        name: &str,
        manifest: Arc<LibraryManifest>,
        digest: String,
    ) -> Result<Self, LoafIndexError> {
        let identity = LoafIdentity {
            name: manifest.name.clone(),
            version: manifest.version.clone(),
            digest,
            feature_projection: BTreeSet::new(),
        };
        let rust_abi_cache = Self::read_rust_abi_cache(dir, name, &manifest)?;
        Ok(Self {
            identity,
            name: name.to_owned(),
            dir: dir.to_path_buf(),
            manifest,
            rust_abi_cache,
        })
    }

    /// Read the Rust facet the manifest declares. A manifest that declares none keeps its embedded metadata; a facet at
    /// a revision this compiler does not read gives none, and the paths the manifest names are extracted where a unit
    /// uses them; a missing or altered facet refuses the Loaf.
    fn read_rust_abi_cache(
        dir: &Path,
        name: &str,
        manifest: &LibraryManifest,
    ) -> Result<Option<Arc<RustAbiCache>>, LoafIndexError> {
        let Some(expected) = manifest.rust_abi.as_ref().and_then(|abi| abi.cache_digest.as_ref()) else {
            return Ok(None);
        };
        Self::read_digested_rust_abi_cache(dir, name, expected)
    }

    /// Read the Rust facet of the Loaf `name` in `dir` at the native index revision `expected`, the revision its
    /// manifest names: the manifest itself or the summary that carries it. A Loaf published before its Rust facts were
    /// a facet of its own record set names no revision this compiler reads; its paths are extracted. The seed's Loaves
    /// take this route while their seed predates the publication form; it goes on the first line whose seed writes
    /// that form.
    pub(super) fn read_digested_rust_abi_cache(
        dir: &Path,
        name: &str,
        expected: &str,
    ) -> Result<Option<Arc<RustAbiCache>>, LoafIndexError> {
        if !expected.starts_with(NATIVE_RECORD_REVISION) {
            return Ok(None);
        }
        let path = dir.join(format!("{}.incnlib", artifact_stem(name)));
        RustAbiCache::open_mixed(&path, expected)
            .map(|index| Some(Arc::new(index)))
            .map_err(|error| LoafIndexError::Unreadable {
                path,
                reason: error.to_string(),
            })
    }

    /// The library manifest file.
    pub fn manifest_path(&self) -> PathBuf {
        self.dir
            .join(format!("{}.{LIBRARY_MANIFEST_EXTENSION}", artifact_stem(&self.name)))
    }

    /// The governed bodies file: the executable representation callers instantiate.
    pub fn bodies_path(&self) -> PathBuf {
        self.dir.join(format!(
            "{}.{EXECUTABLE_REPRESENTATION_EXTENSION}",
            artifact_stem(&self.name)
        ))
    }

    /// The library unit's native closure: the rlibs and search paths it links.
    pub fn native_closure_path(&self) -> PathBuf {
        self.dir.join(format!("{}.native.json", artifact_stem(&self.name)))
    }

    /// Read the library unit's native closure, resolving its anchored references against the current home's
    /// `anchors`, so the closure returned holds only locatable paths.
    pub fn native_closure(&self, anchors: &NativeAnchors) -> Result<LoafNativeClosure, LoafIndexError> {
        LoafNativeClosure::read(&self.dir, &self.name, anchors)
    }
}
