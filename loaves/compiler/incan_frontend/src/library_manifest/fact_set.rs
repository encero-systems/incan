//! Indexed transport for the compiler records prepared during a Loaf bake (RFC 179).
//!
//! The native publication boundary owns the byte ranges. The shared Crumb library index encodes their keys and
//! extents. A caller seeking one value reads the index and the selected range.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use internal_models_native::library_declaration_index::{
    LibraryIndexEntry, decode_library_index, encode_library_index,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::LibraryManifestError;
use super::compiler_records::CompilerRecord;
use super::install_record::LOAF_FACTS_SCHEMA;

pub use super::publication_marker::PublishedLibraryMarker;

/// Extension of a baked compiler record set next to the library artifact.
pub const FACT_SET_EXTENSION: &str = "incnrecords";

const INDEX_LENGTH_BYTES: u64 = 8;
const MAX_INDEX_BYTES: u64 = 64 * 1024 * 1024;

/// Encode the publisher's exact record bytes followed by a keyed Crumb directory and its length.
pub(super) fn encode(records: Vec<CompilerRecord>) -> Result<(Vec<u8>, String), LibraryManifestError> {
    let mut records = records
        .into_iter()
        .map(|record| (record.key(), record.value))
        .collect::<Vec<_>>();
    records.sort_unstable_by(|left, right| left.0.cmp(&right.0));
    let mut keys: Vec<LibraryIndexEntry> = Vec::with_capacity(records.len());
    let mut output = Vec::new();
    for (key, mut bytes) in records {
        let length = wire_length(bytes.len())?;
        if length == 0
            || keys
                .last()
                .and_then(|(previous, ..)| previous.rsplit_once('/'))
                .is_some_and(|(previous, _)| previous == key)
        {
            return Err(LibraryManifestError::Invalid(format!(
                "empty or repeated compiler record `{key}`"
            )));
        }
        let revision = Sha256::digest(&bytes);
        keys.push((format!("{key}/{revision:x}"), 0, wire_length(output.len())?, length));
        output.append(&mut bytes);
    }
    let index = encode_library_index(keys).map_err(LibraryManifestError::Serialize)?;
    let length = wire_length(index.len())?;
    if length > MAX_INDEX_BYTES {
        return Err(LibraryManifestError::Invalid(
            "library record set index exceeds its byte limit".into(),
        ));
    }
    let directory_digest = format!("{:x}", Sha256::digest(&index));
    output.extend(index);
    output.extend_from_slice(&length.to_le_bytes());
    Ok((output, directory_digest))
}

/// One selected immutable Loaf publication with its ordered record addresses.
#[derive(Debug)]
pub struct PublishedFactSet {
    file: File,
    entries: Vec<PublishedEntry>,
    directory_digest: String,
}

/// A checked row extent and its independently verifiable byte identity.
#[derive(Debug)]
struct PublishedEntry {
    key: String,
    digest: [u8; 32],
    start: u64,
    length: u64,
}

/// Byte and value identities recorded by the library producer before publishing its manifest.
#[derive(Deserialize)]
pub struct FactSetReceipt {
    schema: String,
    manifest_digest: String,
    record_set_payload: String,
    record_directory: String,
    /// Full compiler record content identity, including documentation.
    pub record_content: String,
    /// Compilation meaning of the published records.
    pub semantic_facts: String,
}

impl PublishedFactSet {
    /// Open an inspection's named publication, using its small marker to identify the baked record set.
    pub fn from_marker(manifest: &Path) -> Result<(Self, PublishedLibraryMarker), LibraryManifestError> {
        let content = std::fs::read(manifest).map_err(|source| LibraryManifestError::Read {
            path: manifest.to_owned(),
            source,
        })?;
        let marker = PublishedLibraryMarker::decode(&content)?;
        let manifest_digest = format!("{:x}", Sha256::digest(content));
        let (set, _) = Self::open_for_read(manifest, &manifest_digest)?;
        Ok((set, marker))
    }

    /// Open the fact set beside `manifest`, admitting its complete index without reading any record payloads.
    pub fn open(manifest: &Path) -> Result<Self, LibraryManifestError> {
        let path = manifest.with_extension(FACT_SET_EXTENSION);
        let read = |source| LibraryManifestError::Read {
            path: path.clone(),
            source,
        };
        let mut file = File::open(&path).map_err(read)?;
        let size = file.metadata().map_err(read)?.len();
        let end = size
            .checked_sub(INDEX_LENGTH_BYTES)
            .ok_or_else(|| invalid(&path, "missing index"))?;
        file.seek(SeekFrom::Start(end)).map_err(read)?;
        let mut footer = [0; 8];
        file.read_exact(&mut footer).map_err(read)?;
        let length = u64::from_le_bytes(footer);
        let start = end
            .checked_sub(length)
            .filter(|_| length <= MAX_INDEX_BYTES)
            .ok_or_else(|| invalid(&path, "invalid index extent"))?;
        let bytes = read_range(&mut file, start, length).map_err(read)?;
        let directory_digest = format!("{:x}", Sha256::digest(&bytes));
        let entries = decode_library_index(&bytes).map_err(|error| invalid(&path, &error))?;
        let entries = validate_entries(entries, start).map_err(|error| invalid(&path, &error))?;
        Ok(Self {
            file,
            entries,
            directory_digest,
        })
    }

    /// Authenticate the directory without reading unrelated record bytes. Each subsequent read verifies its own range.
    pub(crate) fn open_for_read(
        manifest: &Path,
        manifest_digest: &str,
    ) -> Result<(Self, FactSetReceipt), LibraryManifestError> {
        let path = manifest.with_extension("incnfacts");
        let content = std::fs::read(&path).map_err(|source| LibraryManifestError::Read {
            path: path.clone(),
            source,
        })?;
        let receipt: FactSetReceipt =
            serde_json::from_slice(&content).map_err(|error| invalid(&path, &error.to_string()))?;
        if receipt.schema != LOAF_FACTS_SCHEMA || receipt.manifest_digest != manifest_digest {
            return Err(invalid(&path, "receipt names another manifest or schema"));
        }
        let set = Self::open(manifest)?;
        if set.directory_digest != receipt.record_directory {
            return Err(invalid(
                &path,
                "record directory digest differs from its publication receipt",
            ));
        }
        Ok((set, receipt))
    }

    /// Open the exact publication named by the receipt, verifying its bytes before exposing any records to admission.
    pub fn open_for_admission(
        manifest: &Path,
        manifest_digest: &str,
    ) -> Result<(Self, FactSetReceipt), LibraryManifestError> {
        let (mut set, receipt) = Self::open_for_read(manifest, manifest_digest)?;
        let data = manifest.with_extension(FACT_SET_EXTENSION);
        let read = |source| LibraryManifestError::Read {
            path: data.clone(),
            source,
        };
        set.file.rewind().map_err(read)?;
        let mut sha = Sha256::new();
        io::copy(&mut set.file, &mut sha).map_err(read)?;
        if format!("{:x}", sha.finalize()) != receipt.record_set_payload {
            return Err(invalid(&data, "payload digest differs from its publication receipt"));
        }
        Ok((set, receipt))
    }

    /// List logical addresses in byte order without opening their values.
    pub fn keys(&self) -> impl ExactSizeIterator<Item = &str> {
        self.entries.iter().map(|entry| entry.key.as_str())
    }

    /// Read the exact encoded record selected by `key`, leaving unrelated values unread.
    pub fn read(&mut self, key: &str) -> io::Result<Option<Vec<u8>>> {
        self.read_record(key, None)
    }

    /// Honor a verified named lookup's revision, then verify the selected byte range once.
    pub(super) fn read_at_revision(&mut self, key: &str, revision: &str) -> io::Result<Option<Vec<u8>>> {
        self.read_record(key, Some(revision))
    }

    /// Use the same authenticated range for each address or caller-supplied revision.
    fn read_record(&mut self, key: &str, revision: Option<&str>) -> io::Result<Option<Vec<u8>>> {
        let Ok(index) = self.entries.binary_search_by(|entry| entry.key.as_str().cmp(key)) else {
            return Ok(None);
        };
        let entry = &self.entries[index];
        if let Some(revision) = revision {
            let mut expected = [0; 32];
            if hex::decode_to_slice(revision, &mut expected).is_err() || expected != entry.digest {
                return Err(io::Error::other(format!(
                    "compiler record `{key}` differs from its selected revision"
                )));
            }
        }
        entry.read(&mut self.file).map(Some)
    }

    /// Consume every range in physical order at the admission boundary, transferring each value to its owner.
    pub fn into_records(mut self) -> impl Iterator<Item = io::Result<(String, Vec<u8>)>> {
        self.entries
            .into_iter()
            .map(move |entry| entry.read(&mut self.file).map(|value| (entry.key, value)))
    }
}

impl PublishedEntry {
    /// Match the exact fetched bytes against the admitted directory before any reader interprets the value.
    fn read(&self, file: &mut File) -> io::Result<Vec<u8>> {
        let bytes = read_range(file, self.start, self.length)?;
        if <[u8; 32]>::from(Sha256::digest(&bytes)) != self.digest {
            return Err(io::Error::other(format!(
                "compiler record `{}` differs from its byte digest",
                self.key
            )));
        }
        Ok(bytes)
    }
}

/// Refuse duplicated keys, aliasing ranges, gaps, and payload extents outside the data section.
fn validate_entries(entries: Vec<LibraryIndexEntry>, end: u64) -> Result<Vec<PublishedEntry>, String> {
    let mut checked: Vec<PublishedEntry> = Vec::with_capacity(entries.len());
    let mut next = 0_u64;
    for (mut key, block, offset, length) in entries {
        let (address, hash) = key
            .rsplit_once('/')
            .ok_or_else(|| format!("compiler record `{key}` has no revision"))?;
        let mut digest = [0; 32];
        if !hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            || hex::decode_to_slice(hash, &mut digest).is_err()
            || address.is_empty()
            || checked.last().is_some_and(|previous| previous.key.as_str() >= address)
            || block != 0
            || offset != next
            || length == 0
        {
            return Err(format!("invalid address for compiler record `{key}`"));
        }
        next = next
            .checked_add(length)
            .filter(|next| *next <= end)
            .ok_or_else(|| format!("compiler record `{key}` extends beyond the data section"))?;
        key.truncate(address.len());
        checked.push(PublishedEntry {
            key,
            digest,
            start: offset,
            length,
        });
    }
    if next != end {
        return Err("unaddressed bytes in the compiler record set".into());
    }
    Ok(checked)
}

/// Read a validated byte range without streaming or materializing other values.
fn read_range(file: &mut File, start: u64, length: u64) -> io::Result<Vec<u8>> {
    file.seek(SeekFrom::Start(start))?;
    let length = usize::try_from(length).map_err(io::Error::other)?;
    let mut bytes = vec![0; length];
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// Represent lengths independently of the compiling host's pointer width.
fn wire_length(length: usize) -> Result<u64, LibraryManifestError> {
    u64::try_from(length).map_err(|error| LibraryManifestError::Serialize(error.to_string()))
}

/// Explain which publication was refused before any record was read.
fn invalid(path: &Path, reason: &str) -> LibraryManifestError {
    LibraryManifestError::Invalid(format!("library record set {}: {reason}", path.display()))
}
