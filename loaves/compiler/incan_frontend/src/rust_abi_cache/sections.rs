//! Cache framing, Crumb index decoding, and section extent validation.

use std::collections::{BTreeMap, BTreeSet};

use internal_models_native::library_declaration_index::{
    decode_interned_library_index, decode_library_blocks, decode_library_index, decode_library_symbols,
};

use super::{
    Block, HEADER_LENGTH, Location, RUST_ABI_CACHE_PRE_DIGEST, RUST_ABI_CACHE_VERSION, RustAbiCacheError, declaration,
    indexed, indexed::SchemaHashes, malformed_cache, position, unpack, widen,
};

/// The decoded sections of one cache, and where its first block starts.
pub(super) struct Sections {
    pub(super) index: BTreeMap<String, Location>,
    pub(super) strings: Vec<String>,
    pub(super) schemas: Option<SchemaHashes>,
    pub(super) directory: Vec<Block>,
    /// The cache offset of the first block, in the 64-bit form the block directory records offsets in.
    pub(super) payload_start: u64,
}

impl Sections {
    /// Decode the decompressed index, string table and block directory, validating every block range against the
    /// `total` length of a cache whose first block starts at `payload_start`.
    pub(super) fn decode(sections: &[Vec<u8>], payload_start: usize, total: usize) -> Result<Self, RustAbiCacheError> {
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
pub(super) fn section_lengths(header: &[u8]) -> Result<[(usize, usize); 3], RustAbiCacheError> {
    let version = cache_version(header)?;
    if !matches!(version, RUST_ABI_CACHE_VERSION | RUST_ABI_CACHE_PRE_DIGEST) {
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
pub(super) fn shipped_index_paths(bytes: &[u8]) -> Result<BTreeSet<String>, RustAbiCacheError> {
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
pub(super) fn cache_version(header: &[u8]) -> Result<u32, RustAbiCacheError> {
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
