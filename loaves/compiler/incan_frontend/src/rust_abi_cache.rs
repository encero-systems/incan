//! Indexed Crumb declaration records of compiled Rust crates, with source-path projections for checker lookups.
//!
//! Three compressed Crumb indexes locate independent records and preserve the strings used by small path projections.
//! The payload holds compressed blocks of about [`BLOCK_TARGET`] bytes. A record is restored only when a lookup names
//! its key. Speculative type-alias checks read just the path's alias projection.

mod declaration;
mod implementation_rows;
mod indexed;
mod public_names;
mod strings;
pub use declaration::{
    LibraryDeclarationKey, LibraryDeclarationKind, NativeDeclaration, NativeFacts, NativeLookup, NativeStoredField,
    rust_signature_row,
};

pub(crate) use declaration::address_implementation;
pub(crate) use implementation_rows::ImplementationRows;
pub(crate) use public_names::type_paths;
pub use public_names::{RustPublicRoot, RustTypeIdentity, RustTypeNames, select_rust_type};
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{File, Metadata};
use std::io::{Read, Seek, SeekFrom};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use incan_lang::interop::{RustItemKind, RustItemMetadata};
use internal_models_native::library_declaration_cells::{InternedDeclarationCell, decode_interned_declaration};
use internal_models_native::library_declaration_index::{
    InternedIndexEntry, decode_interned_library_index, decode_library_blocks, decode_library_index,
    decode_library_symbols, encode_interned_library_index, encode_library_blocks, encode_library_symbols,
};
use serde::{Deserialize, Serialize};

use crate::library_manifest::NativeLibraryReader;
pub(crate) use declaration::{Implementations, attach_implementations, implementation_templates};
use indexed::SchemaHashes;

/// A checked path projection's underlying definition, and the original binding when that path was an alias.
struct SelectedDefinition {
    key: LibraryDeclarationKey,
    row: InternedDeclarationCell,
    alias: Option<(LibraryDeclarationKey, u32)>,
    exported: bool,
}

/// Layout 20 addresses trait implementation templates independently of the types and traits that name them.
pub const RUST_ABI_CACHE_VERSION: u32 = 20;

/// Earliest shipped layout with an authenticated Crumb extraction index.
const SHIPPED_INDEX_VERSION: u32 = 14;

/// Why a Rust ABI cache cannot be written, opened or read.
#[derive(Debug, thiserror::Error)]
pub enum RustAbiCacheError {
    /// The bytes are truncated, out of range or otherwise not a cache of this layout.
    #[error("malformed Rust ABI cache")]
    Malformed,
    /// The cache was written in another layout version than the one this compiler reads.
    #[error("Rust ABI cache version {0}; this compiler reads version {RUST_ABI_CACHE_VERSION}")]
    Version(u32),
    /// A shipped cache's layout predates the Crumb index used to select re-extraction.
    #[error("Rust ABI cache version {0} predates the Crumb extraction index")]
    Unextractable(u32),
    /// One item's facts do not encode against the shared string table.
    #[error("cannot encode {path}: {detail}")]
    EncodeItem {
        /// The item's path.
        path: String,
        /// What the string-table encoder refused.
        detail: String,
    },
    /// An item's type-alias projection is longer than the layout's 32-bit record prefix.
    #[error("a Rust ABI cache alias projection exceeds its 32-bit range")]
    AliasRange,
    /// A block position or length exceeds the layout's 32-bit range.
    #[error("a Rust ABI cache section exceeds its 32-bit range")]
    SectionRange,
    /// A position or length exceeds the layout's 64-bit range.
    #[error("a Rust ABI cache section exceeds its 64-bit range")]
    WideRange,
    /// A section or block does not compress.
    #[error("cannot compress a Rust ABI cache block: {0}")]
    Compress(snap::Error),
    /// A record does not decode against the string table.
    #[error("{0}")]
    Record(String),
    /// The record of one item cannot be read or decoded.
    #[error("Rust ABI cache record for `{path}` does not decode: {source}")]
    Item {
        /// The item's path.
        path: String,
        /// Why its record cannot be read.
        source: Box<RustAbiCacheError>,
    },
    /// A reader panicked while holding the retained decompressed blocks.
    #[error("Rust ABI cache block store is poisoned")]
    BlockStorePoisoned,
    /// A reader panicked while holding the cache file's handle.
    #[error("Rust ABI cache handle is poisoned")]
    HandlePoisoned,
    /// The cache file cannot be opened.
    #[error("cannot read the ABI cache {}: {source}", path.display())]
    Open { path: PathBuf, source: std::io::Error },
    /// The cache file's metadata cannot be read.
    #[error("cannot inspect ABI cache {}: {source}", path.display())]
    Inspect { path: PathBuf, source: std::io::Error },
    /// The cache file cannot be positioned at a block.
    #[error("cannot seek ABI cache {}: {source}", path.display())]
    Seek { path: PathBuf, source: std::io::Error },
    /// A block cannot be read from the cache file.
    #[error("cannot read ABI cache {}: {source}", path.display())]
    Read { path: PathBuf, source: std::io::Error },
    /// The cache file changed while its sections were read.
    #[error("cannot read ABI cache {}: file changed while reading its index", path.display())]
    ChangedIndex { path: PathBuf },
    /// The cache file changed since its sections were read, before or while one record was read.
    #[error("cannot read ABI cache {}: file changed while reading a record", path.display())]
    ChangedRecord { path: PathBuf },
}

impl From<RustAbiCacheError> for String {
    /// Render a cache failure as the message a String-reporting reader carries.
    fn from(error: RustAbiCacheError) -> Self {
        error.to_string()
    }
}

/// A manifest-authenticated shipped cache, either current facts or the validated path inventory of version 10.
pub(crate) enum ShippedRustAbiCache {
    /// Current records can answer metadata queries directly.
    Current(RustAbiCache),
    /// Older records contribute index keys for re-extraction by the current compiler.
    Previous(BTreeSet<String>),
}

/// The raw size a record block grows to before the next record starts a new one; a larger record is its own block.
const BLOCK_TARGET: usize = 64 << 10;

/// How many decompressed blocks a reader keeps for nearby lookups.
const RETAINED_BLOCKS: usize = 8;

/// The version, then the stored and raw length of each of the three sections.
const HEADER_LENGTH: usize = 4 + 3 * 16;

/// One item's record: its block and its range within the decompressed block.
#[derive(Debug, Clone, Copy)]
struct Location {
    block: u32,
    offset: u32,
    length: u32,
}

/// One block's stored range after the sections and its decompressed length.
#[derive(Debug, Clone, Copy)]
struct Block {
    offset: u64,
    length: u64,
    raw_length: u64,
}

/// The alias-only facts a type display needs, without a type item's methods, implementations, fields or variants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RustTypeAlias {
    /// The alias's declared type parameters in substitution order.
    pub(crate) type_params: Vec<String>,
    /// The native target display before substituting a use site's arguments.
    pub(crate) target: String,
    /// Rustc's size evidence for the alias before it is expanded to its target.
    pub(crate) native_sized: Option<incan_lang::interop::metadata::RustSizeEvidence>,
    /// Rustc's MetaSized evidence for the same alias.
    pub(crate) native_meta_sized: Option<incan_lang::interop::metadata::RustSizeEvidence>,
}

/// Whether one addressed Rust item is a type alias, retaining its small projection only when it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) enum RustTypeAliasLookup {
    /// The path exists but does not name a type alias.
    NotAlias,
    /// The path names a type alias with the projected substitution facts.
    Alias(RustTypeAlias),
}

impl RustTypeAliasLookup {
    /// Project alias facts from metadata that is already owned for another reader.
    pub(crate) fn from_item(item: &RustItemMetadata) -> Self {
        let RustItemKind::Type(info) = &item.kind else {
            return Self::NotAlias;
        };
        let Some(target) = &info.alias_target else {
            return Self::NotAlias;
        };
        Self::Alias(RustTypeAlias {
            type_params: info.type_params.clone(),
            target: target.clone(),
            native_sized: info.native_sized.clone(),
            native_meta_sized: info.native_meta_sized.clone(),
        })
    }

    /// Return the projected alias facts, or `None` for another item shape.
    pub(crate) fn into_alias(self) -> Option<RustTypeAlias> {
        match self {
            Self::NotAlias => None,
            Self::Alias(alias) => Some(alias),
        }
    }
}

/// Encode `items` as one ABI cache.
pub fn encode_rust_abi_cache(items: &BTreeMap<String, RustItemMetadata>) -> Result<Vec<u8>, RustAbiCacheError> {
    encode_rust_abi_entries(items.iter().map(|(path, item)| (path.as_str(), item)))
}

/// Encode one extractor result, keeping declaration rows and their exact origin behind the source path index.
pub fn encode_native_facts(facts: &NativeFacts) -> Result<Vec<u8>, RustAbiCacheError> {
    encode_entries(
        facts.items.iter().map(|(path, item)| (path.as_str(), item)),
        &facts.declarations,
        &facts.type_names,
    )
}

/// Encode checked items borrowed from a producer, in canonical path order.
pub fn encode_rust_abi_entries<'a>(
    items: impl ExactSizeIterator<Item = (&'a str, &'a RustItemMetadata)>,
) -> Result<Vec<u8>, RustAbiCacheError> {
    encode_entries(items, &BTreeMap::new(), &RustTypeNames::default())
}

/// Publish selected lookup results without discarding the declarations found by the checking reader.
pub fn encode_selected_rust_abi_entries<'a>(
    items: impl ExactSizeIterator<Item = (&'a str, &'a RustItemMetadata)>,
    declarations: &BTreeMap<String, NativeDeclaration>,
) -> Result<Vec<u8>, RustAbiCacheError> {
    encode_entries(items, declarations, &RustTypeNames::default())
}

/// Encode logical declarations beside the path projections and index each by its own key.
fn encode_entries<'a>(
    items: impl ExactSizeIterator<Item = (&'a str, &'a RustItemMetadata)>,
    declarations: &BTreeMap<String, NativeDeclaration>,
    public_names: &RustTypeNames,
) -> Result<Vec<u8>, RustAbiCacheError> {
    let items = items.collect::<Vec<_>>();
    let table = RefCell::new(strings::StringTable::default());
    let prepared = declaration::prepare_rows(&items, declarations, &table)?;
    let mut index = Vec::with_capacity(items.len() + prepared.rows.len());
    let mut raw_blocks: Vec<Vec<u8>> = Vec::new();
    for (path, item) in items {
        if declaration::is_record_address(path) {
            continue;
        }
        let alias = RustTypeAliasLookup::from_item(item).into_alias();
        let alias = strings::encode(&alias, &table).map_err(|detail| RustAbiCacheError::EncodeItem {
            path: path.to_owned(),
            detail,
        })?;
        let (tag, projection) = match prepared.lookups.get(path) {
            Some(key) => (1, strings::encode(key, &table)),
            None => (0, strings::encode(item, &table)),
        };
        let projection = projection.map_err(|detail| RustAbiCacheError::EncodeItem {
            path: path.to_owned(),
            detail,
        })?;
        let alias_length = u32::try_from(alias.len()).map_err(|_| RustAbiCacheError::AliasRange)?;
        let mut record = Vec::with_capacity(5 + alias.len() + projection.len());
        record.extend_from_slice(&alias_length.to_le_bytes());
        record.extend_from_slice(&alias);
        record.push(tag);
        record.extend_from_slice(&projection);
        let symbol = indexed::intern_path(&table, path)?;
        index.push(indexed::directory_entry(
            0,
            symbol,
            append_record(&mut raw_blocks, &record)?,
        ));
    }
    indexed::append_cells(prepared.rows, &mut index, &mut raw_blocks)?;
    public_names::append(public_names, &table, &mut index, &mut raw_blocks)?;
    encode_sections(index, table.into_inner(), raw_blocks)
}

/// Add a byte range to the current block, or start a new block when that would exceed the target.
fn append_record(raw_blocks: &mut Vec<Vec<u8>>, record: &[u8]) -> Result<Location, RustAbiCacheError> {
    if raw_blocks
        .last()
        .is_none_or(|block| !block.is_empty() && block.len() + record.len() > BLOCK_TARGET)
    {
        raw_blocks.push(Vec::new());
    }
    let block = raw_blocks.len() - 1;
    let current = &mut raw_blocks[block];
    let location = Location {
        block: narrow(block)?,
        offset: narrow(current.len())?,
        length: narrow(record.len())?,
    };
    current.extend_from_slice(record);
    Ok(location)
}

/// Publish the compressed location index and independently addressed record blocks.
fn encode_sections(
    index: Vec<InternedIndexEntry>,
    table: strings::StringTable,
    raw_blocks: Vec<Vec<u8>>,
) -> Result<Vec<u8>, RustAbiCacheError> {
    let mut payload = Vec::new();
    let mut directory = Vec::with_capacity(raw_blocks.len());
    for raw in &raw_blocks {
        let packed = pack(raw)?;
        directory.push(Block {
            offset: widen(payload.len())?,
            length: widen(packed.len())?,
            raw_length: widen(raw.len())?,
        });
        payload.extend_from_slice(&packed);
    }
    let mut blocks = SchemaHashes::write(&index)?;
    blocks.extend(
        encode_library_blocks(
            directory
                .into_iter()
                .map(|block| (block.offset, block.length, block.raw_length)),
        )
        .map_err(RustAbiCacheError::Record)?,
    );
    let sections = [
        encode_interned_library_index(index).map_err(RustAbiCacheError::Record)?,
        encode_library_symbols(table.into_strings()).map_err(RustAbiCacheError::Record)?,
        blocks,
    ];
    let packed: Vec<Vec<u8>> = sections.iter().map(|section| pack(section)).collect::<Result<_, _>>()?;
    let mut bytes = RUST_ABI_CACHE_VERSION.to_le_bytes().to_vec();
    for (section, stored) in sections.iter().zip(&packed) {
        bytes.extend_from_slice(&widen(stored.len())?.to_le_bytes());
        bytes.extend_from_slice(&widen(section.len())?.to_le_bytes());
    }
    for stored in &packed {
        bytes.extend_from_slice(stored);
    }
    bytes.extend_from_slice(&payload);
    Ok(bytes)
}

/// A position or length that the layout stores in 32 bits.
fn narrow(value: usize) -> Result<u32, RustAbiCacheError> {
    u32::try_from(value).map_err(|_| RustAbiCacheError::SectionRange)
}

/// A position or length that the layout stores in 64 bits, which every target's `usize` fits.
fn widen(value: usize) -> Result<u64, RustAbiCacheError> {
    u64::try_from(value).map_err(|_| RustAbiCacheError::WideRange)
}

/// The in-memory position or length that a stored 32-bit or 64-bit value names; a value past this target's `usize`
/// is a malformed cache, never a truncated position.
fn position(value: impl TryInto<usize>) -> Result<usize, RustAbiCacheError> {
    value.try_into().map_err(|_| malformed_cache())
}

/// Split one version-11 record into its alias prefix and full item payload.
fn split_record(record: &[u8]) -> Result<(&[u8], &[u8]), RustAbiCacheError> {
    let alias_length = usize::try_from(u32::from_le_bytes(
        record
            .get(..4)
            .ok_or_else(malformed_cache)?
            .try_into()
            .map_err(|_| malformed_cache())?,
    ))
    .map_err(|_| malformed_cache())?;
    let alias_end = 4usize.checked_add(alias_length).ok_or_else(malformed_cache)?;
    let alias = record.get(4..alias_end).ok_or_else(malformed_cache)?;
    let item = record
        .get(alias_end..)
        .filter(|item| !item.is_empty())
        .ok_or_else(malformed_cache)?;
    Ok((alias, item))
}

/// A decoded ABI cache index, string table and block directory over retained bytes or an open file; items decode on
/// demand.
pub struct RustAbiCache {
    index: BTreeMap<String, Location>,
    projected_paths: usize,
    strings: Vec<String>,
    schemas: Option<SchemaHashes>,
    directory: Vec<Block>,
    payload: Payload,
    blocks: Mutex<Vec<(u32, Arc<Vec<u8>>)>>,
    implementations: ImplementationRows<Vec<u8>>,
    public_names: std::sync::OnceLock<Result<RustTypeNames, String>>,
    #[cfg(test)]
    full_item_restorations: AtomicUsize,
}

impl fmt::Debug for RustAbiCache {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RustAbiCache")
            .field("items", &self.projected_paths)
            .field("strings", &self.strings.len())
            .field("blocks", &self.directory.len())
            .field("payload", &self.payload)
            .finish()
    }
}

/// The decoded sections of one cache, and where its first block starts.
struct Sections {
    index: BTreeMap<String, Location>,
    strings: Vec<String>,
    schemas: Option<SchemaHashes>,
    directory: Vec<Block>,
    /// The cache offset of the first block, in the 64-bit form the block directory records offsets in.
    payload_start: u64,
}

impl RustAbiCache {
    /// Name the file that supplied these records when a lazy item read fails.
    pub(crate) fn source_path(&self) -> Option<&Path> {
        match &self.payload {
            Payload::File { path, .. } => Some(path),
            Payload::Publication(reader) => Some(&reader.path),
            Payload::Bytes(_) => None,
        }
    }

    /// Borrow the published library reader when this source owns a complete compiled library.
    fn published_facts(&self) -> Option<&NativeLibraryReader> {
        match &self.payload {
            Payload::Publication(reader) => Some(reader),
            _ => None,
        }
    }

    /// The encoded input size of an indexed publication's retained tables, excluding unopened record payloads.
    pub(crate) fn published_index_input_bytes(&self) -> Option<u64> {
        self.published_facts().map(|reader| reader.index_input_bytes)
    }

    /// Read borrowed cache bytes, retaining an owned copy for on-demand item decoding.
    pub fn decode(bytes: &[u8]) -> Result<Self, RustAbiCacheError> {
        Self::decode_owned(bytes.to_vec())
    }

    /// Decode a manifest-authenticated shipped cache, treating an older layout as an absent regenerable cache.
    ///
    /// A release seed necessarily reads native artifacts emitted before its candidate compiler exists. Falling back
    /// from that older cache lets the candidate extract the artifact's Rust facts through its own driver and publish
    /// the current layout. A cache from a newer compiler remains an error because this reader cannot establish that
    /// its semantics are safely reproducible.
    pub(crate) fn decode_shipped(bytes: Vec<u8>) -> Result<ShippedRustAbiCache, RustAbiCacheError> {
        match cache_version(&bytes)? {
            RUST_ABI_CACHE_VERSION => Self::decode_owned(bytes).map(ShippedRustAbiCache::Current),
            version if (SHIPPED_INDEX_VERSION..RUST_ABI_CACHE_VERSION).contains(&version) => {
                shipped_index_paths(&bytes).map(ShippedRustAbiCache::Previous)
            }
            version if version < RUST_ABI_CACHE_VERSION => Err(RustAbiCacheError::Unextractable(version)),
            version => Err(RustAbiCacheError::Version(version)),
        }
    }

    /// Read a cache's version and sections while retaining the input allocation for on-demand item decoding.
    ///
    /// File readers transfer their buffer here so a large cache never needs a second payload allocation. Block ranges
    /// are validated before the original encoded bytes are retained.
    pub fn decode_owned(bytes: Vec<u8>) -> Result<Self, RustAbiCacheError> {
        let lengths = section_lengths(&bytes)?;
        let mut sections = Vec::with_capacity(lengths.len());
        let mut at = HEADER_LENGTH;
        for (stored, raw) in lengths {
            let end = at.checked_add(stored).ok_or_else(malformed_cache)?;
            sections.push(unpack(bytes.get(at..end).ok_or_else(malformed_cache)?, raw)?);
            at = end;
        }
        let sections = Sections::decode(&sections, at, bytes.len())?;
        Ok(Self::new(sections, Payload::Bytes(bytes)))
    }

    /// Read only a file's sections, retaining its open handle for bounded on-demand block reads.
    ///
    /// The sections validate every block range against the file's length. Reads check the backing file's generation
    /// before and after collecting a block; changed, inaccessible or malformed blocks provide no facts. No mapping or
    /// unchecked access can fault if the backing file is truncated.
    pub fn open(path: &Path) -> Result<Self, RustAbiCacheError> {
        if path.extension().and_then(|value| value.to_str()) == Some("incnlib") {
            return NativeLibraryReader::open(path)
                .map(Self::from_publication)
                .map_err(|error| RustAbiCacheError::Record(error.to_string()));
        }
        let file = File::open(path).map_err(|source| RustAbiCacheError::Open {
            path: path.to_path_buf(),
            source,
        })?;
        Self::from_file(path.to_path_buf(), file)
    }

    /// Select the Rust facet in this Loaf's record set at its published index revision.
    pub(crate) fn open_mixed(path: &Path, revision: &str) -> Result<Self, RustAbiCacheError> {
        NativeLibraryReader::open_mixed(path, revision)
            .map(Self::from_publication)
            .map_err(|error| RustAbiCacheError::Record(error.to_string()))
    }

    /// Use the normal native lookup interface with an admitted typed publication.
    fn from_publication(reader: NativeLibraryReader) -> Self {
        Self::new(
            Sections {
                index: BTreeMap::new(),
                strings: Vec::new(),
                schemas: None,
                directory: Vec::new(),
                payload_start: 0,
            },
            Payload::Publication(Box::new(reader)),
        )
    }

    /// Admit one file generation after validating its header, sections and every declared block range.
    fn from_file(path: PathBuf, mut file: File) -> Result<Self, RustAbiCacheError> {
        let stamp = FileStamp::observe(&file).map_err(|source| RustAbiCacheError::Inspect {
            path: path.clone(),
            source,
        })?;
        let total = usize::try_from(stamp.length).map_err(|_| malformed_cache())?;
        let mut header = [0; HEADER_LENGTH];
        file.read_exact(&mut header).map_err(|_| malformed_cache())?;
        let mut sections = Vec::new();
        let mut at = HEADER_LENGTH;
        for (stored, raw) in section_lengths(&header)? {
            at = at
                .checked_add(stored)
                .filter(|&end| end <= total)
                .ok_or_else(malformed_cache)?;
            let mut encoded = vec![0; stored];
            file.read_exact(&mut encoded).map_err(|_| malformed_cache())?;
            sections.push(unpack(&encoded, raw)?);
        }
        let sections = Sections::decode(&sections, at, total)?;
        if FileStamp::observe(&file).map_err(|source| RustAbiCacheError::Inspect {
            path: path.clone(),
            source,
        })? != stamp
        {
            return Err(RustAbiCacheError::ChangedIndex { path });
        }
        Ok(Self::new(
            sections,
            Payload::File {
                path,
                file: Mutex::new(file),
                stamp,
            },
        ))
    }

    /// A reader over decoded sections and their payload.
    fn new(sections: Sections, payload: Payload) -> Self {
        let projected_paths = sections
            .index
            .keys()
            .filter(|key| !declaration::is_record_address(key))
            .count();
        Self {
            index: sections.index,
            projected_paths,
            strings: sections.strings,
            schemas: sections.schemas,
            directory: sections
                .directory
                .into_iter()
                .map(|block| Block {
                    offset: block.offset + sections.payload_start,
                    ..block
                })
                .collect(),
            payload,
            blocks: Mutex::new(Vec::with_capacity(RETAINED_BLOCKS)),
            implementations: ImplementationRows::default(),
            public_names: std::sync::OnceLock::new(),
            #[cfg(test)]
            full_item_restorations: AtomicUsize::new(0),
        }
    }

    /// The facts of one path, decoded from its record; `Ok(None)` when the cache does not hold it.
    ///
    /// A record that cannot be read or decoded (an I/O error, a poisoned handle, a file changed since its sections were
    /// read, a malformed block or record) is an `Err`, never a missing item.
    pub fn get(&self, path: &str) -> Result<Option<RustItemMetadata>, RustAbiCacheError> {
        Ok(self.get_with_origin(path)?.map(|lookup| lookup.item))
    }

    /// Read the selected path and its defining Rust crate from the same authoritative declaration row.
    pub fn get_with_origin(&self, path: &str) -> Result<Option<NativeLookup>, RustAbiCacheError> {
        self.get_projected(path, None, false)
    }

    /// Read the selected declaration through the consumer's native type resolver. Keep the defining signature
    /// for record export even when checker metadata uses a re-export.
    pub(crate) fn get_with_type_projection(
        &self,
        path: &str,
        select: impl for<'a> Fn(&'a str, RustTypeIdentity) -> Option<Cow<'a, str>>,
        keep_signature: bool,
    ) -> Result<Option<NativeLookup>, RustAbiCacheError> {
        if !self.contains(path) {
            return Ok(None);
        }
        let names = self.type_names()?.filter(|names| !names.definitions.is_empty());
        let project = |display: &str| names.and_then(|names| public_names::project(display, names, &select));
        let mut lookup = self.get_projected(
            path,
            names.map(|_| &project as &strings::PathProjection),
            keep_signature,
        )?;
        if let Some(item) = &mut lookup
            && matches!(item.item.kind, RustItemKind::Type(_))
            && let Some(declaration) = &item.declaration
            && let Some(names) = names
        {
            // Use the defining row's path. A projected display may name another crate in the producer's index.
            let definition = &declaration.definition.identity;
            if let Some(identity) = names.definitions.get(definition)
                && let Some(selected) = select(definition, *identity)
                && selected != path
            {
                item.public_type = Some(selected.into_owned());
            }
        }
        Ok(lookup)
    }

    /// Read a path's authoritative record and optionally project its metadata strings for the consumer.
    fn get_projected(
        &self,
        path: &str,
        project: Option<&strings::PathProjection>,
        keep_signature: bool,
    ) -> Result<Option<NativeLookup>, RustAbiCacheError> {
        if let Some(reader) = self.published_facts() {
            return reader
                .get(path, project, keep_signature)
                .map_err(|error| RustAbiCacheError::Item {
                    path: path.to_owned(),
                    source: Box::new(RustAbiCacheError::Record(error.to_string())),
                });
        }
        let Some(&location) = self.index.get(path) else {
            return Ok(None);
        };
        if declaration::is_record_address(path) {
            return Ok(None);
        }
        self.record(path, location, project, keep_signature)
            .map(Some)
            .map_err(|source| RustAbiCacheError::Item {
                path: path.to_owned(),
                source: Box::new(source),
            })
    }

    /// Project the defining library and key of the selected lookup without restoring its checker metadata.
    /// A legacy lookup still claims its path, but supplies no declaration authority.
    pub(crate) fn declaration_identity(
        &self,
        path: &str,
    ) -> Result<Option<Option<(String, LibraryDeclarationKey)>>, RustAbiCacheError> {
        let Some(&location) = self.index.get(path).filter(|_| !declaration::is_record_address(path)) else {
            return Ok(None);
        };
        let (block, range) = self.record_bytes(location)?;
        let (_, item) = split_record(block.get(range).ok_or_else(malformed_cache)?)?;
        match item.split_first() {
            Some((&0, _)) => Ok(Some(None)),
            Some((&1, projection)) => {
                let selected: declaration::PathRecord =
                    strings::decode(projection, &self.strings).map_err(RustAbiCacheError::Record)?;
                let definition = self.selected_definition(selected.key)?;
                let library = indexed::symbol_text(&self.strings, definition.row.library)?.to_owned();
                Ok(Some(Some((library, definition.key))))
            }
            _ => Err(malformed_cache()),
        }
    }

    /// Read whether one path is a type alias without restoring the item's complete owned metadata record.
    ///
    /// The record prefix contains only the alias target and its type parameters. It shares the record's string table,
    /// while the full metadata payload remains untouched for readers that need it.
    pub(crate) fn get_type_alias(&self, path: &str) -> Result<Option<RustTypeAliasLookup>, RustAbiCacheError> {
        if let Some(reader) = self.published_facts() {
            return reader.get_type_alias(path).map_err(|error| RustAbiCacheError::Item {
                path: path.to_owned(),
                source: Box::new(RustAbiCacheError::Record(error.to_string())),
            });
        }
        let Some(&location) = self.index.get(path) else {
            return Ok(None);
        };
        self.alias_record(location)
            .map(Some)
            .map_err(|source| RustAbiCacheError::Item {
                path: path.to_owned(),
                source: Box::new(source),
            })
    }

    /// Project only the alias target without reading the full item record.
    pub(crate) fn get_type_alias_with_type_projection(
        &self,
        path: &str,
        select: impl for<'a> Fn(&'a str, RustTypeIdentity) -> Option<Cow<'a, str>>,
    ) -> Result<Option<RustTypeAliasLookup>, RustAbiCacheError> {
        let mut alias = self.get_type_alias(path)?;
        if let Some(RustTypeAliasLookup::Alias(alias)) = &mut alias
            && let Some(names) = self.type_names()?
            && let Some(target) = public_names::project(&alias.target, names, &select)
        {
            alias.target = target;
        }
        Ok(alias)
    }

    /// Count complete item restorations in focused cache tests.
    #[cfg(test)]
    fn full_item_restorations(&self) -> usize {
        self.full_item_restorations.load(Ordering::Relaxed)
    }

    /// Decode every retained item of a bounded fallback result. Shipped complete-crate caches should keep using
    /// on-demand lookup; this consuming operation is for restoring a previously requested extraction exactly.
    pub fn into_items(self) -> Result<BTreeMap<String, RustItemMetadata>, RustAbiCacheError> {
        let mut items = BTreeMap::new();
        if let Some(reader) = self.published_facts() {
            for path in reader.paths() {
                if let Some(item) = self.get(path)? {
                    items.insert(path.to_owned(), item);
                }
            }
            return Ok(items);
        }
        for (path, &location) in &self.index {
            if !declaration::is_record_address(path) {
                items.insert(path.clone(), self.record(path, location, None, false)?.item);
            }
        }
        Ok(items)
    }

    /// Decode one record from its block.
    fn record(
        &self,
        path: &str,
        location: Location,
        project: Option<&strings::PathProjection>,
        keep_signature: bool,
    ) -> Result<NativeLookup, RustAbiCacheError> {
        #[cfg(test)]
        self.full_item_restorations.fetch_add(1, Ordering::Relaxed);
        let (block, range) = self.record_bytes(location)?;
        let (_, item) = split_record(block.get(range).ok_or_else(malformed_cache)?)?;
        match item.split_first() {
            Some((&0, projection)) => {
                let mut item: RustItemMetadata =
                    strings::decode_projected(projection, &self.strings, project).map_err(RustAbiCacheError::Record)?;
                item.canonical_path = path.to_owned();
                Ok(NativeLookup::from(item))
            }
            Some((&1, projection)) => {
                let selected = strings::decode(projection, &self.strings).map_err(RustAbiCacheError::Record)?;
                self.declaration_item(path, selected, project, keep_signature)
            }
            _ => Err(malformed_cache()),
        }
    }

    /// Restore the selected path projection. A re-export follows just its definition's key and supplies its own
    /// visibility and lookup spelling.
    fn declaration_item(
        &self,
        path: &str,
        selected: declaration::PathRecord,
        project: Option<&strings::PathProjection>,
        keep_signature: bool,
    ) -> Result<NativeLookup, RustAbiCacheError> {
        let SelectedDefinition {
            key,
            row: definition,
            alias,
            exported,
        } = self.selected_definition(selected.key)?;
        let (alias, exporting_library) = match alias {
            Some((key, library)) => (
                Some(key),
                Some(indexed::symbol_text(&self.strings, library)?.to_owned()),
            ),
            None => (None, None),
        };
        let changed = Cell::new(false);
        let observe = |display: &str| {
            let selected = project.and_then(|project| project(display));
            changed.set(changed.get() || selected.is_some());
            selected
        };
        let storage = incan_lang::interop::metadata::rust_thread_safety_owner(path).is_some();
        let (kind, fields) = if storage {
            declaration::restore_storage(
                definition.storage.as_deref().ok_or_else(malformed_cache)?,
                &self.strings,
                project,
                |key| self.implementation(key, project),
            )?
        } else {
            (
                self.definition_signature(
                    &definition.signature,
                    project.map(|project| {
                        if keep_signature {
                            &observe as &strings::PathProjection
                        } else {
                            project
                        }
                    }),
                )?,
                Vec::new(),
            )
        };
        let defining_kind = if keep_signature && changed.get() {
            Some(self.definition_signature(&definition.signature, None)?)
        } else {
            None
        };
        let references = self.declaration_references(&definition)?;
        use incan_lang::interop::RustVisibility;
        Ok(NativeLookup {
            item: RustItemMetadata {
                canonical_path: path.to_owned(),
                definition_path: selected
                    .definition_path
                    .map(|path| project.and_then(|project| project(&path)).unwrap_or(path)),
                visibility: if exported {
                    RustVisibility::Public
                } else {
                    RustVisibility::Restricted
                },
                kind,
            },
            declaration: Some(NativeDeclaration {
                definition: key,
                defining_library: indexed::symbol_text(&self.strings, definition.library)?.to_owned(),
                alias,
                exporting_library,
                references,
                body_digest: definition.body_digest,
                fields,
            }),
            defining_kind,
            public_type: None,
        })
    }

    /// Read the signature's implementation edges through the same bounded declaration index used for aliases.
    fn definition_signature(
        &self,
        signature: &[u8],
        project: Option<&strings::PathProjection>,
    ) -> Result<RustItemKind, RustAbiCacheError> {
        declaration::restore_signature(signature, &self.strings, project, |key| {
            self.implementation(key, project)
        })
    }

    /// Restore the selected template with the consumer's public names, sharing its authenticated signature bytes.
    fn implementation(
        &self,
        key: &LibraryDeclarationKey,
        project: Option<&strings::PathProjection>,
    ) -> Result<incan_lang::interop::RustImplementedTrait, RustAbiCacheError> {
        if key.kind != LibraryDeclarationKind::TraitImplementation {
            return Err(malformed_cache());
        }
        let signature = self.implementations.retain(
            key,
            || RustAbiCacheError::Record("implementation row store is unavailable".into()),
            || {
                let signature = self.declaration_row(key)?.signature;
                let source_bytes = signature.len();
                Ok((signature, source_bytes))
            },
        )?;
        let template =
            strings::decode_projected(&signature, &self.strings, project).map_err(RustAbiCacheError::Record)?;
        Ok(address_implementation(template, key))
    }

    /// Resolve the distinct alias and definition rows through the same authority for all path projections.
    fn selected_definition(&self, key: LibraryDeclarationKey) -> Result<SelectedDefinition, RustAbiCacheError> {
        let row = self.declaration_row(&key)?;
        let exported = row.exported;
        if key.kind != LibraryDeclarationKind::Alias {
            return Ok(SelectedDefinition {
                key,
                row,
                alias: None,
                exported,
            });
        }
        let [target] = <[LibraryDeclarationKey; 1]>::try_from(self.declaration_references(&row)?)
            .map_err(|_| malformed_cache())?;
        if target.kind == LibraryDeclarationKind::Alias {
            return Err(malformed_cache());
        }
        let definition = self.declaration_row(&target)?;
        Ok(SelectedDefinition {
            key: target,
            row: definition,
            alias: Some((key, row.library)),
            exported,
        })
    }

    /// Decode exactly the declaration row a source path or a reference selects.
    fn declaration_row(&self, key: &LibraryDeclarationKey) -> Result<InternedDeclarationCell, RustAbiCacheError> {
        let location = self
            .index
            .get(&declaration::record_address(key))
            .copied()
            .ok_or_else(malformed_cache)?;
        self.schemas.as_ref().ok_or_else(malformed_cache)?.require(key)?;
        let (block, range) = self.record_bytes(location)?;
        let row = decode_interned_declaration(block.get(range).ok_or_else(malformed_cache)?)
            .map_err(RustAbiCacheError::Record)?;
        if indexed::symbol_text(&self.strings, row.identity)? != key.identity
            || indexed::symbol_text(&self.strings, row.language)? != "rust"
        {
            return Err(malformed_cache());
        }
        Ok(row)
    }

    /// Resolve the selected cell's local reference slots as language-neutral declaration keys.
    fn declaration_references(
        &self,
        cell: &InternedDeclarationCell,
    ) -> Result<Vec<LibraryDeclarationKey>, RustAbiCacheError> {
        strings::decode(&cell.references, &self.strings).map_err(RustAbiCacheError::Record)
    }

    /// Decode one record's alias prefix without restoring its full metadata payload.
    fn alias_record(&self, location: Location) -> Result<RustTypeAliasLookup, RustAbiCacheError> {
        let (block, range) = self.record_bytes(location)?;
        let (alias, _) = split_record(block.get(range).ok_or_else(malformed_cache)?)?;
        let alias =
            strings::decode::<Option<RustTypeAlias>>(alias, &self.strings).map_err(RustAbiCacheError::Record)?;
        Ok(match alias {
            Some(alias) => RustTypeAliasLookup::Alias(alias),
            None => RustTypeAliasLookup::NotAlias,
        })
    }

    /// Retain a record's block while returning the validated range of that record within it.
    fn record_bytes(&self, location: Location) -> Result<(Arc<Vec<u8>>, std::ops::Range<usize>), RustAbiCacheError> {
        let block = self.block(location.block)?;
        let start = position(location.offset)?;
        let end = start
            .checked_add(position(location.length)?)
            .filter(|&end| end <= block.len())
            .ok_or_else(malformed_cache)?;
        Ok((block, start..end))
    }

    /// One decompressed block, from the retained ones when a recent lookup used it.
    fn block(&self, id: u32) -> Result<Arc<Vec<u8>>, RustAbiCacheError> {
        let mut retained = self.blocks.lock().map_err(|_| RustAbiCacheError::BlockStorePoisoned)?;
        if let Some(position) = retained.iter().position(|(block, _)| *block == id) {
            let entry = retained.remove(position);
            let bytes = Arc::clone(&entry.1);
            retained.insert(0, entry);
            return Ok(bytes);
        }
        let block = self.directory.get(position(id)?).ok_or_else(malformed_cache)?;
        let stored = self.payload.range(position(block.offset)?, position(block.length)?)?;
        let bytes = Arc::new(unpack(&stored, position(block.raw_length)?)?);
        retained.truncate(RETAINED_BLOCKS - 1);
        retained.insert(0, (id, Arc::clone(&bytes)));
        Ok(bytes)
    }

    /// Whether the cache holds `path`.
    pub fn contains(&self, path: &str) -> bool {
        if let Some(reader) = self.published_facts() {
            return reader.contains(path);
        }
        !declaration::is_record_address(path) && self.index.contains_key(path)
    }

    /// List this bounded extraction's separately indexed thread-safety records without decoding any payload.
    pub(crate) fn thread_safety_paths(&self) -> impl Iterator<Item = &str> {
        self.index
            .keys()
            .map(String::as_str)
            .chain(self.published_facts().into_iter().flat_map(NativeLibraryReader::paths))
            .filter(|key| incan_lang::interop::metadata::rust_thread_safety_owner(key).is_some())
    }

    /// Whether this complete public-item cache covers a crate's namespace.
    ///
    /// Crate roots themselves need not have an item payload. Their public descendants identify coverage; an empty
    /// crate has no public facts to answer and may be extracted again without duplicating an item's authority.
    pub fn covers_crate(&self, name: &str) -> bool {
        if let Some(reader) = self.published_facts() {
            return reader.name == name;
        }
        let prefix = format!("{name}::");
        self.index
            .range(prefix.clone()..)
            .next()
            .is_some_and(|(path, _)| path.starts_with(&prefix))
    }

    /// How many items the cache holds.
    pub fn len(&self) -> usize {
        self.published_facts()
            .map_or(self.projected_paths, NativeLibraryReader::len)
    }

    /// Whether the cache holds no item.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Sections {
    /// Decode the decompressed index, string table and block directory, validating every block range against the
    /// `total` length of a cache whose first block starts at `payload_start`.
    fn decode(sections: &[Vec<u8>], payload_start: usize, total: usize) -> Result<Self, RustAbiCacheError> {
        let [index, strings, directory] = sections else {
            return Err(malformed_cache());
        };
        let strings = decode_library_symbols(strings).map_err(RustAbiCacheError::Record)?;
        let index = decode_interned_library_index(index)
            .map_err(RustAbiCacheError::Record)?
            .into_iter()
            .map(|(kind, identity, block, offset, length)| {
                let address = indexed::resolve_address(kind, identity, &strings)?;
                Ok((address, Location { block, offset, length }))
            })
            .collect::<Result<Vec<_>, RustAbiCacheError>>()?;
        let (schemas, directory) = SchemaHashes::split(directory)?;
        let directory = Self::decode_block_directory(directory)?;
        Self::validate(index, strings, Some(schemas), directory, payload_start, total)
    }

    /// Read layout 14's authenticated path index solely to select inputs for re-extraction.
    fn decode_v14(sections: &[Vec<u8>], payload_start: usize, total: usize) -> Result<Self, RustAbiCacheError> {
        let [index, strings, directory] = sections else {
            return Err(malformed_cache());
        };
        let index = decode_library_index(index)
            .map_err(RustAbiCacheError::Record)?
            .into_iter()
            .map(|(name, block, offset, length)| {
                let to_u32 = |number| u32::try_from(number).map_err(|_| malformed_cache());
                Ok((
                    name,
                    Location {
                        block: to_u32(block)?,
                        offset: to_u32(offset)?,
                        length: to_u32(length)?,
                    },
                ))
            })
            .collect::<Result<Vec<_>, RustAbiCacheError>>()?;
        let strings = decode_library_symbols(strings).map_err(RustAbiCacheError::Record)?;
        let directory = Self::decode_block_directory(directory)?;
        Self::validate(index, strings, None, directory, payload_start, total)
    }

    /// Recover physical block offsets and lengths from the shared Crumb directory.
    fn decode_block_directory(encoded: &[u8]) -> Result<Vec<Block>, RustAbiCacheError> {
        Ok(decode_library_blocks(encoded)
            .map_err(RustAbiCacheError::Record)?
            .into_iter()
            .map(|(offset, length, raw_length)| Block {
                offset,
                length,
                raw_length,
            })
            .collect())
    }

    /// Check every pointed block and relative range against the actual file extent.
    fn validate(
        index: Vec<(String, Location)>,
        strings: Vec<String>,
        schemas: Option<SchemaHashes>,
        directory: Vec<Block>,
        payload_start: usize,
        total: usize,
    ) -> Result<Self, RustAbiCacheError> {
        let payload_start = widen(payload_start)?;
        let total = widen(total)?;
        for block in &directory {
            let end = payload_start
                .checked_add(block.offset)
                .and_then(|start| start.checked_add(block.length))
                .ok_or_else(malformed_cache)?;
            // Record offsets within a block are 32-bit, so no valid block decompresses to more.
            if end > total || block.raw_length > u64::from(u32::MAX) {
                return Err(malformed_cache());
            }
        }
        for (_, location) in &index {
            let block = directory.get(position(location.block)?).ok_or_else(malformed_cache)?;
            if u64::from(location.offset) + u64::from(location.length) > block.raw_length {
                return Err(malformed_cache());
            }
        }
        let index_count = index.len();
        let index: BTreeMap<_, _> = index.into_iter().collect();
        if index.len() != index_count {
            return Err(malformed_cache());
        }
        Ok(Self {
            index,
            strings,
            schemas,
            directory,
            payload_start,
        })
    }
}

/// Validate the shared header and read the stored and raw length of each section without interpreting any record.
fn section_lengths(header: &[u8]) -> Result<[(usize, usize); 3], RustAbiCacheError> {
    let version = cache_version(header)?;
    if version != RUST_ABI_CACHE_VERSION {
        return Err(RustAbiCacheError::Version(version));
    }
    encoded_section_lengths(header)
}

/// Read the three section lengths shared by the indexed cache layouts after the caller validates the version.
fn encoded_section_lengths(header: &[u8]) -> Result<[(usize, usize); 3], RustAbiCacheError> {
    let mut lengths = [(0, 0); 3];
    for (section, slot) in lengths.iter_mut().enumerate() {
        *slot = (
            header_length(header, 4 + 16 * section)?,
            header_length(header, 12 + 16 * section)?,
        );
    }
    Ok(lengths)
}

/// Validate a previous cache's unchanged index sections and retain only the paths that need current extraction.
fn shipped_index_paths(bytes: &[u8]) -> Result<BTreeSet<String>, RustAbiCacheError> {
    let version = cache_version(bytes)?;
    let lengths = encoded_section_lengths(bytes)?;
    let mut decoded = Vec::with_capacity(lengths.len());
    let mut at = HEADER_LENGTH;
    for (stored, raw) in lengths {
        let end = at.checked_add(stored).ok_or_else(malformed_cache)?;
        decoded.push(unpack(bytes.get(at..end).ok_or_else(malformed_cache)?, raw)?);
        at = end;
    }
    let sections = if version == 14 {
        Sections::decode_v14(&decoded, at, bytes.len())?
    } else {
        Sections::decode(&decoded, at, bytes.len())?
    };
    Ok(sections
        .index
        .into_keys()
        .filter(|key| !declaration::is_record_address(key))
        .collect())
}

/// Read the cache layout version without admitting any section or record from that layout.
fn cache_version(header: &[u8]) -> Result<u32, RustAbiCacheError> {
    Ok(u32::from_le_bytes(
        header
            .get(0..4)
            .ok_or_else(malformed_cache)?
            .try_into()
            .map_err(|_| malformed_cache())?,
    ))
}

/// One little-endian length of the header, starting at `at`.
fn header_length(header: &[u8], at: usize) -> Result<usize, RustAbiCacheError> {
    let length = u64::from_le_bytes(
        header
            .get(at..at + 8)
            .ok_or_else(malformed_cache)?
            .try_into()
            .map_err(|_| malformed_cache())?,
    );
    usize::try_from(length).map_err(|_| malformed_cache())
}

/// Compress one section or block.
fn pack(raw: &[u8]) -> Result<Vec<u8>, RustAbiCacheError> {
    snap::raw::Encoder::new()
        .compress_vec(raw)
        .map_err(RustAbiCacheError::Compress)
}

/// Decompress one stored section or block, refusing any whose decompressed length differs from the declared one
/// before allocating for it.
fn unpack(stored: &[u8], raw_length: usize) -> Result<Vec<u8>, RustAbiCacheError> {
    if snap::raw::decompress_len(stored).map_err(|_| malformed_cache())? != raw_length {
        return Err(malformed_cache());
    }
    snap::raw::Decoder::new()
        .decompress_vec(stored)
        .map_err(|_| malformed_cache())
}

/// Preserve the cache decoder's named malformed-input refusal across both storage forms.
fn malformed_cache() -> RustAbiCacheError {
    RustAbiCacheError::Malformed
}

/// Owned encoded bytes or a generation-checked file, with one authority for range reads.
#[derive(Debug)]
enum Payload {
    /// In-memory clients retain their original allocation.
    Bytes(Vec<u8>),
    /// File readers keep the opened inode and serialize seeks, never reopening a potentially replaced path.
    File {
        path: PathBuf,
        file: Mutex<File>,
        stamp: FileStamp,
    },
    /// A complete compiled Rust library, read and verified by declaration key.
    Publication(Box<NativeLibraryReader>),
}

impl Payload {
    /// Read one admitted range; a changed file, a short read or an unavailable lock is an error, not a missing item.
    fn range(&self, offset: usize, length: usize) -> Result<Vec<u8>, RustAbiCacheError> {
        match self {
            Self::Bytes(bytes) => offset
                .checked_add(length)
                .and_then(|end| bytes.get(offset..end))
                .map(<[u8]>::to_vec)
                .ok_or_else(malformed_cache),
            Self::File { path, file, stamp } => {
                let mut file = file.lock().map_err(|_| RustAbiCacheError::HandlePoisoned)?;
                Self::require_stamp(&file, stamp, path)?;
                let start = u64::try_from(offset).map_err(|_| malformed_cache())?;
                file.seek(SeekFrom::Start(start))
                    .map_err(|source| RustAbiCacheError::Seek {
                        path: path.clone(),
                        source,
                    })?;
                let mut bytes = vec![0; length];
                file.read_exact(&mut bytes).map_err(|source| RustAbiCacheError::Read {
                    path: path.clone(),
                    source,
                })?;
                Self::require_stamp(&file, stamp, path)?;
                Ok(bytes)
            }
            Self::Publication(_) => Err(malformed_cache()),
        }
    }

    /// Refuse a read from a cache file that changed since its sections were read.
    fn require_stamp(file: &File, stamp: &FileStamp, path: &Path) -> Result<(), RustAbiCacheError> {
        if FileStamp::observe(file).map_err(|source| RustAbiCacheError::Inspect {
            path: path.to_path_buf(),
            source,
        })? != *stamp
        {
            return Err(RustAbiCacheError::ChangedRecord {
                path: path.to_path_buf(),
            });
        }
        Ok(())
    }
}

/// A retained handle's generation; Unix status time also catches writes that restore the modification time.
#[derive(Debug, PartialEq, Eq)]
struct FileStamp {
    length: u64,
    modified: SystemTime,
    #[cfg(unix)]
    changed: (i64, i64),
}

impl FileStamp {
    /// Observe the same open handle used for section and block reads, independently of path replacement.
    fn observe(file: &File) -> std::io::Result<Self> {
        let metadata: Metadata = file.metadata()?;
        Ok(Self {
            length: metadata.len(),
            modified: metadata.modified()?,
            #[cfg(unix)]
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        })
    }
}

#[cfg(test)]
mod tests;
