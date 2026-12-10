//! Compact addresses and the model descriptions shared by a Rust ABI record set.

use std::cell::RefCell;

use internal_models_native::library_declaration_cells::{InternedDeclarationCell, encode_interned_declarations};
use internal_models_native::library_declaration_index::InternedIndexEntry;
use internal_models_native::library_declaration_rows::{
    LIBRARY_DECLARATION_KINDS, LibraryDeclarationKind, library_declaration_schema_hash,
    require_library_declaration_schema,
};

use super::declaration::{LibraryDeclarationKey, record_address};
use super::{Location, RustAbiCacheError, append_record, malformed_cache, position, strings};

const HASH_BYTES: usize = 32;
const KNOWN_SCHEMAS: u16 = (1 << LIBRARY_DECLARATION_KINDS.len()) - 1;
const ENCODE_BATCH_BYTES: usize = 4 << 20;
const ENCODE_BATCH_ROWS: usize = 256;

/// One full description hash per declaration kind in registry order.
pub(super) struct SchemaHashes {
    present: u16,
    hashes: Box<[u8]>,
}

impl SchemaHashes {
    /// Write the set's model dictionary once, before the physical block directory.
    pub(super) fn write(index: &[InternedIndexEntry]) -> Result<Vec<u8>, RustAbiCacheError> {
        let present = index
            .iter()
            .filter_map(|entry| entry.0.checked_sub(1))
            .fold(0u16, |mask, slot| mask | (1 << slot));
        let mut bytes = present.to_le_bytes().to_vec();
        for kind in LIBRARY_DECLARATION_KINDS
            .into_iter()
            .filter(|kind| present & schema_bit(*kind) != 0)
        {
            let hash = library_declaration_schema_hash(kind).map_err(RustAbiCacheError::Record)?;
            bytes.extend_from_slice(hash);
        }
        Ok(bytes)
    }

    /// Recover the stored model dictionary independently from the declaration payloads.
    pub(super) fn split(bytes: &[u8]) -> Result<(Self, &[u8]), RustAbiCacheError> {
        let (prefix, rest) = bytes.split_at_checked(2).ok_or_else(malformed_cache)?;
        let present = u16::from_le_bytes(prefix.try_into().map_err(|_| malformed_cache())?);
        if present & !KNOWN_SCHEMAS != 0 {
            return Err(malformed_cache());
        }
        let count = position(present.count_ones())?;
        let (hashes, directory) = rest.split_at_checked(count * HASH_BYTES).ok_or_else(malformed_cache)?;
        Ok((
            Self {
                present,
                hashes: hashes.into(),
            },
            directory,
        ))
    }

    /// Refuse a selected key whose logical model differs from its stored schema.
    pub(super) fn require(&self, key: &LibraryDeclarationKey) -> Result<(), RustAbiCacheError> {
        let bit = schema_bit(key.kind);
        let index = position((self.present & (bit - 1)).count_ones())? * HASH_BYTES;
        let hash = if self.present & bit != 0 {
            &self.hashes[index..index + HASH_BYTES]
        } else {
            &[]
        };
        require_library_declaration_schema(key.kind, &key.identity, hash).map_err(RustAbiCacheError::Record)
    }
}

/// One presence bit per registered kind. Path projections have no declaration model.
fn schema_bit(kind: LibraryDeclarationKind) -> u16 {
    1 << (kind.slot() - 1)
}

/// Append one source-path or declaration location by its already interned identity.
pub(super) fn directory_entry(kind: u32, symbol: u32, location: Location) -> InternedIndexEntry {
    (kind, symbol, location.block, location.offset, location.length)
}

/// Recover a single address from the shared symbol set. A source lookup and declaration have distinct index keys.
pub(super) fn resolve_address(kind: u32, symbol: u32, symbols: &[String]) -> Result<String, RustAbiCacheError> {
    let identity = symbol_text(symbols, symbol)?;
    if kind == 0 {
        return Ok(identity.to_owned());
    }
    let kind = LibraryDeclarationKind::from_slot(position(kind)?).ok_or_else(|| {
        RustAbiCacheError::Record(format!(
            "unknown library declaration kind {kind} for record `{identity}`"
        ))
    })?;
    Ok(record_address(&LibraryDeclarationKey {
        kind,
        identity: identity.to_owned(),
    }))
}

/// Look up a validated table position without reading any other cache section.
pub(super) fn symbol_text(symbols: &[String], symbol: u32) -> Result<&str, RustAbiCacheError> {
    symbols
        .get(position(symbol)?)
        .map(String::as_str)
        .ok_or_else(malformed_cache)
}

/// Write the grouped Crumb declaration cells in index order, limiting each encoding operation by both bytes and rows.
pub(super) fn append_cells(
    rows: impl IntoIterator<Item = (LibraryDeclarationKey, InternedDeclarationCell)>,
    index: &mut Vec<InternedIndexEntry>,
    raw_blocks: &mut Vec<Vec<u8>>,
) -> Result<(), RustAbiCacheError> {
    let mut keys = Vec::new();
    let mut cells = Vec::new();
    let mut size = 0;
    for (key, cell) in rows {
        let cell_size = cell.signature.len()
            + cell.references.len()
            + cell.storage.as_ref().map_or(0, Vec::len)
            + cell.body_digest.as_ref().map_or(0, Vec::len);
        if !cells.is_empty() && (cells.len() == ENCODE_BATCH_ROWS || size + cell_size > ENCODE_BATCH_BYTES) {
            flush_cells(&mut keys, std::mem::take(&mut cells), index, raw_blocks)?;
            size = 0;
        }
        keys.push((super::narrow(key.kind.slot())?, cell.identity));
        cells.push(cell);
        size += cell_size;
    }
    if !cells.is_empty() {
        flush_cells(&mut keys, cells, index, raw_blocks)?;
    }
    Ok(())
}

/// Place independently readable batch results in the cache's existing bounded compression blocks.
fn flush_cells(
    keys: &mut Vec<(u32, u32)>,
    cells: Vec<InternedDeclarationCell>,
    index: &mut Vec<InternedIndexEntry>,
    raw_blocks: &mut Vec<Vec<u8>>,
) -> Result<(), RustAbiCacheError> {
    let cells = encode_interned_declarations(cells).map_err(RustAbiCacheError::Record)?;
    for ((kind, symbol), cell) in keys.drain(..).zip(cells) {
        index.push(directory_entry(kind, symbol, append_record(raw_blocks, &cell)?));
    }
    Ok(())
}

/// Assign a source path a slot in the same string set as the records it selects.
pub(super) fn intern_path(table: &RefCell<strings::StringTable>, path: &str) -> Result<u32, RustAbiCacheError> {
    table.borrow_mut().intern(path).map_err(RustAbiCacheError::Record)
}
