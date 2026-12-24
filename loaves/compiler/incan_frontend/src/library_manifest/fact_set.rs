//! Indexed transport for compiler records prepared during a Loaf bake (RFC 179).

use std::ops::{Deref, DerefMut};
use std::path::Path;

use internal_models_native::library_fact_archive as archive;
use sha2::{Digest, Sha256};

use super::LibraryManifestError;
use super::compiler_records::CompilerRecord;

pub use super::publication_marker::LibraryPublicationHeader;
pub use archive::{FACT_SET_EXTENSION, FactSetReceipt, PathLookup, named_records_digest};

/// The archive selected by the compiler's library publication authorities.
#[derive(Debug)]
pub struct PublishedFactSet(archive::PublishedFactSet);

impl PublishedFactSet {
    /// Open an inspection's named publication, using its small marker to identify the baked record set.
    pub fn from_publication(manifest: &Path) -> Result<(Self, LibraryPublicationHeader), LibraryManifestError> {
        let content = std::fs::read(manifest).map_err(|source| LibraryManifestError::Read {
            path: manifest.to_owned(),
            source,
        })?;
        let marker = LibraryPublicationHeader::decode(&content)?;
        let manifest_digest = format!("{:x}", Sha256::digest(content));
        let (set, _) = Self::open_for_read(manifest, &manifest_digest)?;
        Ok((set, marker))
    }

    /// Admit a publication prepared in memory, verified as its published files would be. `label` names it in errors.
    pub(crate) fn from_prepared(
        label: &Path,
        marker: &[u8],
        facts: super::compiler_records::PreparedLoafFacts,
    ) -> Result<(Self, LibraryPublicationHeader), LibraryManifestError> {
        let header = LibraryPublicationHeader::decode(marker)?;
        let receipt = FactSetReceipt::decode(&facts.receipt).map_err(LibraryManifestError::Invalid)?;
        if receipt.manifest_digest != format!("{:x}", Sha256::digest(marker)) {
            return Err(LibraryManifestError::Invalid(format!(
                "{}: the receipt names another manifest",
                label.display()
            )));
        }
        archive::PublishedFactSet::open_in_memory(label, facts.records, &receipt)
            .map(|set| (Self(set), header))
            .map_err(LibraryManifestError::Invalid)
    }

    /// Open the fact set beside the manifest, for inspection that has no separate publication receipt.
    pub fn open(manifest: &Path) -> Result<Self, LibraryManifestError> {
        archive::PublishedFactSet::open(manifest)
            .map(Self)
            .map_err(LibraryManifestError::Invalid)
    }

    /// Authenticate the directory before resolving any selected record.
    pub(crate) fn open_for_read(manifest: &Path, digest: &str) -> Result<(Self, FactSetReceipt), LibraryManifestError> {
        archive::PublishedFactSet::open_for_read(manifest, digest)
            .map(|(set, receipt)| (Self(set), receipt))
            .map_err(LibraryManifestError::Invalid)
    }
}

impl Deref for PublishedFactSet {
    type Target = archive::PublishedFactSet;

    /// Borrow the common indexed archive for exact record reads.
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for PublishedFactSet {
    /// Borrow the common archive's cursor for a bounded value read.
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

/// Encode the record set through the same shared schema used to read its directory.
pub(super) fn encode(records: Vec<CompilerRecord>) -> Result<(Vec<u8>, String), LibraryManifestError> {
    archive::encode(records).map_err(LibraryManifestError::Serialize)
}
