//! Crumb indexes for a file-backed declaration set and its source-visible lookup projections.

use internal_models_bindings::{Description, IntegerValue, Value};

use crate::crumb_rows::{ModelField, model_description, required_value};
use crate::graph_crumb_fields::{decode_graph_row, encode_graph_row};

/// One path or record address and its range within a compressed block.
pub type LibraryIndexEntry = (String, u64, u64, u64);

/// The byte offset, stored size and decoded size of one block.
pub type LibraryBlock = (u64, u64, u64);

const PATHS: &[u8] = b"libidx\0";
const INTERNED_PATHS: &[u8] = b"libkey\0";
const SYMBOLS: &[u8] = b"libsym\0";
const BLOCKS: &[u8] = b"libblk\0";
const FACT_RANGES: &[u8] = b"libfac\0";
const FACT_RANGE_MODEL: &str = "incan.library.fact_ranges/1";
const FACT_RANGE_LAYOUT: &str = "list<tuple<u32,u64,binary,binary,u64>>";
const VALUES: &[u8] = b"values";
const PAGE_INDEX: &[u8] = b"CRMBidx\x01";
// At 2,048 compact index cells, the page's cell offsets fit in two bytes. Continue accepting the earlier pages.
const WRITE_PAGE_ENTRIES: usize = 2048;
const PAGE_ENTRIES: usize = 4096;

/// A kind slot, identity symbol, block, offset and byte length. Source path projections use kind slot zero.
pub type InternedIndexEntry = (u32, u32, u32, u32, u32);

/// One archive address and its byte proof. The two fixed-size digests are binary, and extents are contiguous.
pub type FactRange = (u32, u64, [u8; 32], [u8; 32], u64);

/// Store one kind slot, ordinal, identity, revision and extent for each member.
pub fn encode_fact_ranges(ranges: Vec<FactRange>) -> Result<Vec<u8>, String> {
    let rows = ranges
        .into_iter()
        .map(|(kind, index, name, revision, length)| {
            Value::Tuple(vec![
                unsigned(u64::from(kind)),
                unsigned(index),
                Value::Binary(name.to_vec()),
                Value::Binary(revision.to_vec()),
                unsigned(length),
            ])
        })
        .collect();
    write(FACT_RANGES, FACT_RANGE_MODEL, FACT_RANGE_LAYOUT, rows)
}

/// Decode directory coordinates without interpreting the records they describe.
pub fn decode_fact_ranges(encoded: &[u8]) -> Result<Vec<FactRange>, String> {
    read(FACT_RANGES, FACT_RANGE_MODEL, FACT_RANGE_LAYOUT, encoded)?
        .into_iter()
        .map(|row| {
            let Value::Tuple(fields) = row else {
                return Err("invalid library fact range".into());
            };
            let Ok([kind, index, Value::Binary(name), Value::Binary(revision), length]) =
                <[Value; 5]>::try_from(fields)
            else {
                return Err("invalid library fact range fields".into());
            };
            let kind = u32::try_from(decode_unsigned(kind)?).map_err(|error| error.to_string())?;
            let name = name.try_into().map_err(|_| "invalid library fact name digest")?;
            let revision = revision.try_into().map_err(|_| "invalid library fact revision")?;
            Ok((kind, decode_unsigned(index)?, name, revision, decode_unsigned(length)?))
        })
        .collect()
}

/// Encode compact key slots and their byte ranges in bounded Crumb index pages.
pub fn encode_interned_library_index(entries: Vec<InternedIndexEntry>) -> Result<Vec<u8>, String> {
    let entries = entries.into_iter().map(|(kind, identity, block, offset, length)| {
        Value::Tuple(
            [kind, identity, block, offset, length]
                .into_iter()
                .map(|number| unsigned(u64::from(number)))
                .collect(),
        )
    });
    write(
        INTERNED_PATHS,
        "incan.library.interned_index",
        "list<tuple<u32,u32,u32,u32,u32>>",
        entries.collect(),
    )
}

/// Recover key slots without touching any indexed declaration payload.
pub fn decode_interned_library_index(encoded: &[u8]) -> Result<Vec<InternedIndexEntry>, String> {
    read(
        INTERNED_PATHS,
        "incan.library.interned_index",
        "list<tuple<u32,u32,u32,u32,u32>>",
        encoded,
    )?
    .into_iter()
    .map(|entry| {
        let Value::Tuple(members) = entry else {
            return Err("invalid interned library index entry".into());
        };
        let Ok([kind, identity, block, offset, length]) = <[Value; 5]>::try_from(members) else {
            return Err("invalid interned library index fields".into());
        };
        let to_u32 = |value| u32::try_from(decode_unsigned(value)?).map_err(|error| error.to_string());
        Ok((
            to_u32(kind)?,
            to_u32(identity)?,
            to_u32(block)?,
            to_u32(offset)?,
            to_u32(length)?,
        ))
    })
    .collect()
}

/// Encode the key-to-range index in the order established by the writer.
pub fn encode_library_index(entries: Vec<LibraryIndexEntry>) -> Result<Vec<u8>, String> {
    let entries = entries.into_iter().map(|(key, block, offset, length)| {
        Value::Tuple(vec![
            Value::Text(key),
            unsigned(block),
            unsigned(offset),
            unsigned(length),
        ])
    });
    write(
        PATHS,
        "incan.library.index",
        "list<tuple<string,u64,u64,u64>>",
        entries.collect(),
    )
}

/// Decode the key and range of each entry without inspecting the referenced records.
pub fn decode_library_index(encoded: &[u8]) -> Result<Vec<LibraryIndexEntry>, String> {
    read(PATHS, "incan.library.index", "list<tuple<string,u64,u64,u64>>", encoded)?
        .into_iter()
        .map(|entry| {
            let Value::Tuple(members) = entry else {
                return Err("invalid library index entry".into());
            };
            let Ok([Value::Text(key), block, offset, length]) = <[Value; 4]>::try_from(members) else {
                return Err("invalid library index entry fields".into());
            };
            Ok((
                key,
                decode_unsigned(block)?,
                decode_unsigned(offset)?,
                decode_unsigned(length)?,
            ))
        })
        .collect()
}

/// Encode the projection string table with its original positional bindings.
pub fn encode_library_symbols(symbols: Vec<String>) -> Result<Vec<u8>, String> {
    write(
        SYMBOLS,
        "incan.library.symbols",
        "list<string>",
        symbols.into_iter().map(Value::Text).collect(),
    )
}

/// Read the projection string table without reading any record payloads.
pub fn decode_library_symbols(encoded: &[u8]) -> Result<Vec<String>, String> {
    read(SYMBOLS, "incan.library.symbols", "list<string>", encoded)?
        .into_iter()
        .map(|symbol| match symbol {
            Value::Text(symbol) => Ok(symbol),
            _ => Err("invalid library index symbol".into()),
        })
        .collect()
}

/// Write each distinct shared implementation signature once in the already-open archive directory.
pub fn encode_library_signature_cells(cells: Vec<Vec<u8>>) -> Result<Vec<u8>, String> {
    write(
        b"libsig\0",
        "incan.library.signature_cells/1",
        "list<binary>",
        cells.into_iter().map(Value::Binary).collect(),
    )
}

/// Read the directory's shared signature extents without opening any declaration range.
pub fn decode_library_signature_cells(encoded: &[u8]) -> Result<Vec<Vec<u8>>, String> {
    read(b"libsig\0", "incan.library.signature_cells/1", "list<binary>", encoded)?
        .into_iter()
        .map(|value| match value {
            Value::Binary(cell) if !cell.is_empty() => Ok(cell),
            _ => Err("invalid shared Rust implementation signature".into()),
        })
        .collect()
}

/// Encode the physical block directory, independent from the rows each block contains.
pub fn encode_library_blocks(blocks: impl Iterator<Item = LibraryBlock>) -> Result<Vec<u8>, String> {
    let blocks =
        blocks.map(|(offset, stored, raw)| Value::Tuple(vec![unsigned(offset), unsigned(stored), unsigned(raw)]));
    write(
        BLOCKS,
        "incan.library.blocks",
        "list<tuple<u64,u64,u64>>",
        blocks.collect(),
    )
}

/// Read the compressed and decoded bounds of each physical block.
pub fn decode_library_blocks(encoded: &[u8]) -> Result<Vec<LibraryBlock>, String> {
    read(BLOCKS, "incan.library.blocks", "list<tuple<u64,u64,u64>>", encoded)?
        .into_iter()
        .map(|block| {
            let Value::Tuple(members) = block else {
                return Err("invalid library block".into());
            };
            let Ok([offset, stored, raw]) = <[Value; 3]>::try_from(members) else {
                return Err("invalid library block bounds".into());
            };
            Ok((
                decode_unsigned(offset)?,
                decode_unsigned(stored)?,
                decode_unsigned(raw)?,
            ))
        })
        .collect()
}

/// Every index section has one required list field and its own schema identity.
fn description(selector: &[u8], name: &str, storage: &str) -> Description {
    model_description(selector, name, &[ModelField::new(VALUES, "values", storage)])
}

/// Write bounded Crumb rows. The number of members of a Rust standard-library index exceeds the budget of one row.
fn write(selector: &[u8], name: &str, storage: &str, values: Vec<Value>) -> Result<Vec<u8>, String> {
    let mut encoded = Vec::new();
    append_pages(selector, name, storage, values.into_iter().map(Ok), &mut encoded)?;
    Ok(encoded)
}

/// Append an ordered, page-bounded index. Only the current page needs to keep its projected member values.
pub(crate) fn append_pages(
    selector: &[u8],
    name: &str,
    storage: &str,
    mut values: impl Iterator<Item = Result<Value, String>>,
    encoded: &mut Vec<u8>,
) -> Result<(), String> {
    let description = description(selector, name, storage);
    encoded.extend(PAGE_INDEX);
    while let Some(first) = values.next() {
        let page = std::iter::once(first)
            .chain(values.by_ref().take(WRITE_PAGE_ENTRIES - 1))
            .collect::<Result<Vec<_>, _>>()?;
        let page = encode_graph_row(selector, &description, vec![required_value(VALUES, Value::List(page))])?;
        let length = u32::try_from(page.len()).map_err(|error| error.to_string())?;
        encoded.extend(length.to_le_bytes());
        encoded.extend(page);
    }
    Ok(())
}

/// Recover a complete section one bounded row at a time without inspecting any indexed declaration payloads.
fn read(selector: &[u8], name: &str, storage: &str, encoded: &[u8]) -> Result<Vec<Value>, String> {
    let mut values = Vec::new();
    visit_pages(selector, name, storage, encoded, |value| {
        values.push(value);
        Ok(())
    })?;
    Ok(values)
}

/// Admit bounded pages in wire order and transfer each member to its typed reader without retaining earlier pages.
pub(crate) fn visit_pages(
    selector: &[u8],
    name: &str,
    storage: &str,
    encoded: &[u8],
    mut visit: impl FnMut(Value) -> Result<(), String>,
) -> Result<(), String> {
    let description = description(selector, name, storage);
    let mut remaining = encoded
        .strip_prefix(PAGE_INDEX)
        .ok_or_else(|| format!("invalid {name} index"))?;
    while !remaining.is_empty() {
        let (header, bytes) = remaining
            .split_at_checked(4)
            .ok_or_else(|| format!("truncated {name} page"))?;
        let length = u32::from_le_bytes(header.try_into().map_err(|_| format!("invalid {name} page length"))?);
        let length = usize::try_from(length).map_err(|error| error.to_string())?;
        let (page, after) = bytes
            .split_at_checked(length)
            .ok_or_else(|| format!("truncated {name} page"))?;
        remaining = after;
        let mut fields = decode_graph_row(page, selector, &description, 1)?;
        match fields.pop().map(|field| field.value) {
            Some(Value::List(members)) if (1..=PAGE_ENTRIES).contains(&members.len()) => {
                for member in members {
                    visit(member)?;
                }
            }
            _ => return Err(format!("invalid {name} row")),
        }
    }
    Ok(())
}

/// Place a byte count in the unsigned Crumb domain without truncation.
pub(crate) fn unsigned(number: u64) -> Value {
    Value::Integer(IntegerValue::Unsigned(u128::from(number)))
}

/// Enforce the full unsigned storage width before building a plaintext range.
pub(crate) fn decode_unsigned(value: Value) -> Result<u64, String> {
    let Value::Integer(IntegerValue::Unsigned(value)) = value else {
        return Err("invalid unsigned library index bound".into());
    };
    u64::try_from(value).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::{LibraryIndexEntry, PAGE_ENTRIES, decode_library_index, encode_library_index};

    /// A complete standard-library-sized index is admitted as bounded pages.
    #[test]
    fn a_large_library_index_round_trips_in_bounded_pages() -> Result<(), String> {
        let entries = || {
            (0..20 * PAGE_ENTRIES)
                .map(|index| {
                    let name = format!("class:core::collections::example::module_{index:08}::OwnedContainer");
                    (name, 8, 24, 128)
                })
                .collect::<Vec<LibraryIndexEntry>>()
        };
        let encoded = encode_library_index(entries())?;
        assert_eq!(decode_library_index(&encoded)?, entries());
        Ok(())
    }
}
