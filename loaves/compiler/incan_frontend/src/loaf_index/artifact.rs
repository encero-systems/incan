//! Identity and authenticated artifact reads for one compiled Loaf.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use incan_loaf_names::artifact_stem;
use serde::{Deserialize, Serialize};

use super::{
    EXECUTABLE_REPRESENTATION_EXTENSION, LoafIndexError, LoafNativeClosure, NativeAnchors, compiler_record_set,
    manifest_input, retained,
};
use crate::library_manifest::{LibraryManifest, NATIVE_RECORD_REVISION};
use crate::rust_abi_cache::{RustAbiCache, ShippedRustAbiCache};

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
    /// Manifest-authenticated native facts decoded lazily from the Loaf's indexed ABI asset.
    pub(super) rust_abi_cache: Option<Arc<RustAbiCache>>,
    /// Paths from a version-10 cache index that the candidate must re-extract without decoding old records.
    pub(super) stale_rust_paths: BTreeSet<String>,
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
        let (rust_abi_cache, stale_rust_paths) = Self::read_rust_abi_cache(dir, name, &manifest)?;
        Ok(Self {
            identity,
            name: name.to_owned(),
            dir: dir.to_path_buf(),
            manifest,
            rust_abi_cache,
            stale_rust_paths,
        })
    }

    /// Verify the declared cache's exact bytes before exposing its indexed facts; absent declarations retain legacy
    /// embedded metadata, while missing, altered, or incompatible declared assets refuse the Loaf. Content identities
    /// share manifests' generation-guarded reader; current ABI bytes are still decoded and checked on every load.
    fn read_rust_abi_cache(
        dir: &Path,
        name: &str,
        manifest: &LibraryManifest,
    ) -> Result<(Option<Arc<RustAbiCache>>, BTreeSet<String>), LoafIndexError> {
        let Some(expected) = manifest.rust_abi.as_ref().and_then(|abi| abi.cache_digest.as_ref()) else {
            return Ok((None, BTreeSet::new()));
        };
        Self::read_digested_rust_abi_cache(dir, name, expected)
    }

    /// Read the native ABI cache of the Loaf `name` in `dir`, refusing bytes whose digest is not `expected`, the
    /// digest its manifest names: the manifest itself or the summary that carries it.
    pub(super) fn read_digested_rust_abi_cache(
        dir: &Path,
        name: &str,
        expected: &str,
    ) -> Result<(Option<Arc<RustAbiCache>>, BTreeSet<String>), LoafIndexError> {
        if expected.starts_with(NATIVE_RECORD_REVISION) {
            let path = dir.join(format!("{}.incnlib", artifact_stem(name)));
            return RustAbiCache::open_mixed(&path, expected)
                .map(|index| (Some(Arc::new(index)), BTreeSet::new()))
                .map_err(|error| LoafIndexError::Unreadable {
                    path,
                    reason: error.to_string(),
                });
        }
        let path = dir.join(format!("{}.rustabi", artifact_stem(name)));
        let unreadable = |reason: String| LoafIndexError::Unreadable {
            path: path.clone(),
            reason,
        };
        let _invocation =
            tracing::trace_span!(target: "incan::invocation", "incan_frontend::read_loaf_rust_facts", loaf = name)
                .entered();
        let (bytes, digest) = manifest_input::read_bytes(&path).map_err(|error| unreadable(error.to_string()))?;
        if digest != *expected {
            return Err(unreadable("native ABI cache digest differs from the manifest".into()));
        }
        match RustAbiCache::decode_shipped(bytes).map_err(|error| unreadable(error.to_string()))? {
            ShippedRustAbiCache::Current(cache) => Ok((Some(Arc::new(cache)), BTreeSet::new())),
            ShippedRustAbiCache::Previous(paths) => Ok((None, paths)),
        }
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
