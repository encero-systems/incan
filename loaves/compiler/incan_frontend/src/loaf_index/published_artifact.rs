//! Compiled-library publication reads for direct paths and file-oriented inspection.

use std::{path::Path, sync::Arc};

use incan_loaf_names::artifact_stem;

#[cfg(test)]
use super::LoafIdentity;
use super::{LIBRARY_MANIFEST_EXTENSION, LoafArtifact, LoafIndexError, compiler_record_set, manifest_input};
use crate::library_manifest::{LibraryManifest, fact_set::FACT_SET_EXTENSION};
#[cfg(test)]
use std::collections::BTreeSet;

/// Open the compiler facts selected by a library publication marker for a file-oriented tool.
pub(crate) fn read_fact_manifest(
    path: &Path,
    include_docs: bool,
) -> Result<LibraryManifest, crate::library_manifest::LibraryManifestError> {
    use crate::library_manifest::{LibraryManifestError, fact_set::PublishedLibraryMarker};
    let (marker, digest) = manifest_input::read_bytes(path).map_err(|source| LibraryManifestError::Read {
        path: path.to_owned(),
        source,
    })?;
    let name = PublishedLibraryMarker::decode(&marker)?.name;
    let digest = digest.strip_prefix("sha256:").unwrap_or(&digest);
    compiler_record_set::read_published(path, &name, digest, include_docs)
        .map(|(manifest, _)| manifest)
        .map_err(|error| LibraryManifestError::Invalid(error.to_string()))
}

impl LoafArtifact {
    /// Read and validate an artifact's current filesystem generation on a path cache miss.
    pub(super) fn read_path_manifest(dir: &Path, name: &str) -> Result<Self, LoafIndexError> {
        if let Some(artifact) = Self::read_path_records(dir, name, false)? {
            return Ok(artifact);
        }
        #[cfg(test)]
        return Self::read_manifest_fixture(dir, name);
        #[cfg(not(test))]
        Err(LoafIndexError::Unreadable {
            path: dir.join(format!("{}.{FACT_SET_EXTENSION}", artifact_stem(name))),
            reason: "the compiled library has no published compiler records".into(),
        })
    }

    /// Admit a pre-record-set test fixture used to exercise the checked manifest semantic model.
    #[cfg(test)]
    fn read_manifest_fixture(dir: &Path, name: &str) -> Result<Self, LoafIndexError> {
        let _invocation =
            tracing::trace_span!(target: "incan::invocation", "incan_frontend::read_loaf_manifest", loaf = name)
                .entered();
        let path = dir.join(format!("{}.{LIBRARY_MANIFEST_EXTENSION}", artifact_stem(name)));
        let unreadable = |reason: String| LoafIndexError::Unreadable {
            path: path.clone(),
            reason,
        };
        let (manifest, digest) = super::decoded_manifest::read(&path).map_err(unreadable)?;
        if manifest.name != name {
            return Err(unreadable(format!("the manifest names the Loaf `{}`", manifest.name)));
        }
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

    /// Once the producer publishes records, read the selected compiler view directly from their authenticated set.
    pub(super) fn read_path_records(
        dir: &Path,
        name: &str,
        include_docs: bool,
    ) -> Result<Option<Self>, LoafIndexError> {
        let path = dir.join(format!("{}.{LIBRARY_MANIFEST_EXTENSION}", artifact_stem(name)));
        if !path.with_extension(FACT_SET_EXTENSION).is_file() {
            return Ok(None);
        }
        let (_, digest) = manifest_input::read_bytes(&path).map_err(|error| LoafIndexError::Unreadable {
            path: path.clone(),
            reason: error.to_string(),
        })?;
        let expected = digest.strip_prefix("sha256:").unwrap_or(&digest);
        let (manifest, _) = compiler_record_set::read_published(&path, name, expected, include_docs)?;
        Self::from_records(dir, name, Arc::new(manifest), digest).map(Some)
    }
}
