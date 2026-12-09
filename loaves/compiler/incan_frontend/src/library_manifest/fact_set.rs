//! Indexed transport for the compiler records prepared during a Loaf bake (RFC 179).
//!
//! The native publication boundary owns the byte ranges. The shared Crumb library index encodes their keys and
//! extents. A caller seeking one value reads the index and the selected range.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use internal_models_native::library_declaration_index::{
    FactRange, decode_fact_ranges, decode_library_symbols, encode_fact_ranges, encode_library_symbols,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::LibraryManifestError;
use super::compiler_records::{CompilerRecord, RecordFamily};
use super::install_record::LOAF_FACTS_SCHEMA;

pub use super::publication_marker::PublishedLibraryMarker;

/// Extension of a baked compiler record set next to the library artifact.
pub const FACT_SET_EXTENSION: &str = "incnrecords";

const INDEX_LENGTH_BYTES: u64 = 8;
const MAX_INDEX_BYTES: u64 = 64 * 1024 * 1024;
const DIRECTORY_VERSION: &[u8] = b"CRMBfact\x02";
const NAMED_RECORDS_DOMAIN: &[u8] = b"incan.library.named-records/2\0";

/// Selected archive slots grouped by family and source spelling digest.
pub(super) type PathLookup = BTreeMap<&'static str, BTreeMap<[u8; 32], Vec<usize>>>;

/// The installed named selectors that the checked install row authorizes.
fn named_family(kind: &str) -> Option<&'static str> {
    use RecordFamily::{DeclarationSignature, Default, ExecutableDescriptor, Layout, PublicIdentities};
    use RecordFamily::{PublicNamespace, RuntimeBindings, TypeScope};
    [
        DeclarationSignature,
        Default,
        Layout,
        PublicNamespace,
        TypeScope,
        ExecutableDescriptor,
        PublicIdentities,
        RuntimeBindings,
    ]
    .into_iter()
    .map(RecordFamily::as_str)
    .find(|name| *name == kind)
}

/// Bind exactly the named rows in the producer's archive order, independent of transport representation.
pub(super) fn named_records_digest<'a>(records: impl Iterator<Item = &'a CompilerRecord>) -> String {
    let mut entries = records
        .filter(|record| named_family(record.family.as_str()).is_some())
        .map(|record| (record.key(), &record.value))
        .collect::<Vec<_>>();
    entries.sort_unstable_by(|left, right| left.0.cmp(&right.0));
    let mut hash = Sha256::new_with_prefix(NAMED_RECORDS_DOMAIN);
    for (key, value) in entries {
        hash_named_record(&mut hash, &key, &Sha256::digest(value).into());
    }
    format!("{:x}", hash.finalize())
}

/// Frame a checked, NUL-free archive key before adding its fixed-size revision.
fn hash_named_record(hash: &mut Sha256, key: &str, digest: &[u8; 32]) {
    hash.update(key.as_bytes());
    hash.update([0]);
    hash.update(digest);
}

/// Encode the publisher's exact record bytes followed by a keyed Crumb directory and its length.
pub(super) fn encode(records: Vec<CompilerRecord>) -> Result<(Vec<u8>, String), LibraryManifestError> {
    let mut records = records
        .into_iter()
        .map(|record| (record.key(), record.value))
        .collect::<Vec<_>>();
    records.sort_unstable_by(|left, right| left.0.cmp(&right.0));
    let mut kinds: Vec<String> = Vec::new();
    let mut ranges: Vec<FactRange> = Vec::with_capacity(records.len());
    let mut output = Vec::new();
    let mut previous = None;
    for (key, mut bytes) in records {
        let length = wire_length(bytes.len())?;
        if length == 0 || previous.as_ref() == Some(&key) {
            return Err(LibraryManifestError::Invalid(format!(
                "empty or repeated compiler record `{key}`"
            )));
        }
        let (kind, index, name) = split_address(&key).map_err(LibraryManifestError::Serialize)?;
        if kinds.last().is_none_or(|last| last != kind) {
            kinds.push(kind.to_owned());
        }
        let slot =
            u32::try_from(kinds.len() - 1).map_err(|error| LibraryManifestError::Serialize(error.to_string()))?;
        ranges.push((slot, index, name, Sha256::digest(&bytes).into(), length));
        previous = Some(key);
        output.append(&mut bytes);
    }
    let index = encode_directory(kinds, ranges).map_err(LibraryManifestError::Serialize)?;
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

/// Store kind spellings once, then encode the range table using their slots and fixed-width digests.
fn encode_directory(kinds: Vec<String>, ranges: Vec<FactRange>) -> Result<Vec<u8>, String> {
    let kinds = encode_library_symbols(kinds)?;
    let length = u64::try_from(kinds.len()).map_err(|error| error.to_string())?;
    let mut index = DIRECTORY_VERSION.to_vec();
    index.extend(length.to_le_bytes());
    index.extend(kinds);
    index.extend(encode_fact_ranges(ranges)?);
    Ok(index)
}

/// Split the logical address used by the independent baked record store into its archive coordinates.
fn split_address(key: &str) -> Result<(&str, u64, [u8; 32]), String> {
    let mut parts = key.split('/');
    let (Some(kind), Some(index), Some(name), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        return Err(format!("invalid library address `{key}`"));
    };
    let index = index
        .parse()
        .map_err(|_| format!("invalid library ordinal for `{key}`"))?;
    let mut digest = [0; 32];
    hex::decode_to_slice(name, &mut digest).map_err(|_| format!("invalid library identity for `{key}`"))?;
    Ok((kind, index, digest))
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
        let entries = decode_directory(&bytes, start).map_err(|error| invalid(&path, &error))?;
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

    /// Derive the named lookup from the admitted ranges. The install row certifies the same identities.
    pub(super) fn named_lookup(&self) -> Result<(PathLookup, String), LibraryManifestError> {
        let mut lookup = PathLookup::new();
        let mut hash = Sha256::new_with_prefix(NAMED_RECORDS_DOMAIN);
        for (index, entry) in self.entries.iter().enumerate() {
            let Some(family) = entry.key.split_once('/').and_then(|(kind, _)| named_family(kind)) else {
                continue;
            };
            let (_, _, identity) = split_address(&entry.key).map_err(LibraryManifestError::Invalid)?;
            lookup
                .entry(family)
                .or_default()
                .entry(identity)
                .or_default()
                .push(index);
            hash_named_record(&mut hash, &entry.key, &entry.digest);
        }
        Ok((lookup, format!("{:x}", hash.finalize())))
    }

    /// Read one previously selected slot and verify only its own bytes.
    pub(super) fn read_slot(&mut self, slot: usize) -> io::Result<Vec<u8>> {
        let entry = self
            .entries
            .get(slot)
            .ok_or_else(|| io::Error::other("missing selected compiler record"))?;
        entry.read(&mut self.file)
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

/// Restore the logical key order and contiguous ranges without touching any record payloads.
fn decode_directory(bytes: &[u8], end: u64) -> Result<Vec<PublishedEntry>, String> {
    let data = bytes
        .strip_prefix(DIRECTORY_VERSION)
        .ok_or("unsupported library fact directory")?;
    let (length, data) = data.split_at_checked(8).ok_or("missing library kind table extent")?;
    let length = u64::from_le_bytes(length.try_into().map_err(|_| "invalid library kind table extent")?);
    let length = usize::try_from(length).map_err(|error| error.to_string())?;
    let (kinds, ranges) = data.split_at_checked(length).ok_or("incomplete library kind table")?;
    let kinds = decode_library_symbols(kinds)?;
    if kinds
        .windows(2)
        .any(|pair| pair[0].bytes().chain([b'/']).cmp(pair[1].bytes().chain([b'/'])).is_ge())
        || kinds
            .iter()
            .any(|name| !RecordFamily::ALL.iter().any(|kind| kind.as_str() == name))
    {
        return Err("invalid library kind table".into());
    }
    let ranges = decode_fact_ranges(ranges)?;
    let mut checked: Vec<PublishedEntry> = Vec::with_capacity(ranges.len());
    let mut next = 0_u64;
    let mut used = vec![false; kinds.len()];
    for (kind, index, name, digest, length) in ranges {
        let slot = usize::try_from(kind).map_err(|error| error.to_string())?;
        let kind = kinds.get(slot).ok_or("unknown library fact kind slot")?;
        used[slot] = true;
        let key = format!("{kind}/{index:08}/{}", hex::encode(name));
        if length == 0 || checked.last().is_some_and(|previous| previous.key >= key) {
            return Err(format!("invalid address for compiler record `{key}`"));
        }
        let start = next;
        next = next
            .checked_add(length)
            .filter(|next| *next <= end)
            .ok_or_else(|| format!("compiler record `{key}` extends beyond the data section"))?;
        checked.push(PublishedEntry {
            key,
            digest,
            start,
            length,
        });
    }
    if next != end {
        return Err("unaddressed bytes in the compiler record set".into());
    }
    if used.contains(&false) {
        return Err("unaddressed kind in the compiler record set".into());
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
