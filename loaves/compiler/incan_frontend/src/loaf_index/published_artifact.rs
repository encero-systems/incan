//! Compiled-library publication reads for direct paths and file-oriented inspection.

use std::{path::Path, sync::Arc};

use incan_loaf_names::artifact_stem;

use super::{
    LIBRARY_MANIFEST_EXTENSION, LoafArtifact, LoafIndex, LoafIndexError, LoafNamespace, compiler_record_set,
    manifest_input,
};
use crate::library_manifest::{LibraryManifest, fact_set::FACT_SET_EXTENSION};

impl LoafIndex {
    /// Open only the documentation fact named by a checked declaration's anchor.
    pub(crate) fn reflected_docstring(
        &self,
        key: &str,
        anchor: &str,
    ) -> Result<Option<crate::api_metadata::ApiDocstring>, LoafIndexError> {
        let Some(entry) = self.demand(key)? else {
            return Ok(None);
        };
        let artifact = &entry.artifact;
        if matches!(entry.namespace, LoafNamespace::Standard { .. }) && compiler_record_set::configured() {
            compiler_record_set::installed_docstring(&artifact.dir, &artifact.name, anchor)
        } else {
            let digest = artifact
                .identity
                .digest
                .strip_prefix("sha256:")
                .unwrap_or(&artifact.identity.digest);
            compiler_record_set::published_docstring(&artifact.manifest_path(), &artifact.name, digest, anchor)
        }
    }
}

/// Open the compiler facts selected by a library publication marker for a file-oriented tool.
pub(crate) fn read_fact_manifest(
    path: &Path,
    include_docs: bool,
) -> Result<LibraryManifest, crate::library_manifest::LibraryManifestError> {
    use crate::library_manifest::{LibraryManifestError, fact_set::LibraryPublicationHeader};
    let (marker, digest) = manifest_input::read_bytes(path).map_err(|source| LibraryManifestError::Read {
        path: path.to_owned(),
        source,
    })?;
    let name = LibraryPublicationHeader::decode(&marker)?.name;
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
        Err(LoafIndexError::Unreadable {
            path: dir.join(format!("{}.{FACT_SET_EXTENSION}", artifact_stem(name))),
            reason: "the compiled library has no published compiler records".into(),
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
