//! Crumb directory rows for the package origins projection and the graph record ranges.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};

use super::super::{Entry, GRAPH_ARTIFACT_VERSION, GraphArtifactError, Index, PackageOrigin};
use super::{Budget, MAX_PAYLOAD_BYTES, Value, columns::Cursor, decode_directory, encode_directory};

const MAGIC: &[u8] = b"CRMB\x01\x01\x00";
const ORIGINS: (&[u8], &str) = (b"cgorig\0", "incan.codegraph.package-origins/1");
const INDEX: (&[u8], &str) = (b"cgindx\0", "incan.codegraph.record-directory/2");
const PAGE: (&[u8], &str) = (b"cgpage\0", "incan.codegraph.record-directory-page/1");
const PAGE_ENTRIES: usize = 2_048;
const ORIGIN_FIELDS: &[(&[u8], &str, &str)] = &[
    (b"layout", "graph_layout_version", "u32"),
    (b"origin", "package_origins", "list<tuple<string,list<string>>>"),
    (b"schema", "graph_schema_version", "u32"),
];
const INDEX_FIELDS: &[(&[u8], &str, &str)] = &[
    (b"count_", "record_count", "u64"),
    (b"fields", "names", "list<string>"),
    (b"kinds_", "kinds", "list<string>"),
];
const PAGE_FIELDS: &[(&[u8], &str, &str)] = &[(b"ranges", "records", "list<tuple<u32,string,u64>>")];

/// Encode the independently readable package origins of one graph.
pub(in crate::artifact) fn encode_origins(
    origins: impl IntoIterator<Item = PackageOrigin>,
) -> Result<Vec<u8>, GraphArtifactError> {
    let rows = origins.into_iter().map(|(library, module)| {
        Value::Tuple(vec![
            Value::Text(library),
            Value::List(module.into_iter().map(Value::Text).collect()),
        ])
    });
    encode_directory(
        ORIGINS.0,
        ORIGINS.1,
        ORIGIN_FIELDS,
        vec![
            unsigned(u64::from(GRAPH_ARTIFACT_VERSION)),
            Value::List(rows.collect()),
            unsigned(u64::from(crate::CODEGRAPH_SCHEMA_VERSION)),
        ],
    )
    .ok_or_else(|| invalid("cannot encode package origins"))
}

/// Read the package origins row without inspecting a range or a declaration record.
pub(in crate::artifact) fn decode_origins(bytes: &[u8]) -> Result<(Vec<PackageOrigin>, usize), GraphArtifactError> {
    if let Some([version, 0, 0, 0]) = bytes.get(..4) {
        return Err(GraphArtifactError::Version(u32::from(*version)));
    }
    let (fields, consumed) =
        decode_directory(bytes, ORIGINS.0, ORIGINS.1, ORIGIN_FIELDS).map_err(GraphArtifactError::Malformed)?;
    let Ok([version, Value::List(origins), schema]) = <[_; 3]>::try_from(fields) else {
        return Err(invalid("invalid package origins"));
    };
    let version = u32::try_from(number(version)?).map_err(|_| invalid("invalid graph version"))?;
    if version != GRAPH_ARTIFACT_VERSION {
        return Err(GraphArtifactError::Version(version));
    }
    if number(schema)? != u64::from(crate::CODEGRAPH_SCHEMA_VERSION) {
        return Err(invalid("unsupported graph wire schema"));
    }
    let origins = origins
        .into_iter()
        .map(|row| {
            let Value::Tuple(fields) = row else {
                return Err(invalid("invalid package origin"));
            };
            let Ok([Value::Text(library), Value::List(module)]) = <[_; 2]>::try_from(fields) else {
                return Err(invalid("invalid package origin fields"));
            };
            Ok((library, module.into_iter().map(text).collect::<Result<_, _>>()?))
        })
        .collect::<Result<Vec<_>, _>>()?;
    if origins.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err(invalid("package origins are duplicated or unordered"));
    }
    Ok((origins, consumed))
}

/// Write a shared kind table, then bounded pages of contiguous ranges in payload order.
pub(in crate::artifact) fn write_index(index: Index, output: &mut impl Write) -> Result<(), GraphArtifactError> {
    let distinct = index
        .entries
        .iter()
        .map(|entry| entry.kind.as_str())
        .collect::<BTreeSet<_>>();
    let slots = distinct
        .iter()
        .enumerate()
        .map(|(slot, &kind)| (kind.to_owned(), slot))
        .collect::<BTreeMap<_, _>>();
    let count = u64::try_from(index.entries.len()).map_err(|error| invalid(&error.to_string()))?;
    let names = Value::List(index.fields.into_iter().map(Value::Text).collect());
    let kinds = Value::List(distinct.into_iter().map(|kind| Value::Text(kind.to_owned())).collect());
    let directory = encode_directory(INDEX.0, INDEX.1, INDEX_FIELDS, vec![unsigned(count), names, kinds])
        .ok_or_else(|| invalid("cannot encode graph record directory"))?;
    output.write_all(&directory)?;
    let mut entries = index.entries.into_iter();
    while let Some(first) = entries.next() {
        let rows = std::iter::once(first)
            .chain(entries.by_ref().take(PAGE_ENTRIES - 1))
            .map(|entry| {
                let slot = slots
                    .get(entry.kind.as_str())
                    .ok_or_else(|| invalid("missing graph directory kind"))?;
                let slot = u64::try_from(*slot).map_err(|error| invalid(&error.to_string()))?;
                Ok(Value::Tuple(vec![
                    unsigned(slot),
                    Value::Text(entry.id),
                    unsigned(entry.length),
                ]))
            })
            .collect::<Result<Vec<_>, GraphArtifactError>>()?;
        let page = encode_directory(PAGE.0, PAGE.1, PAGE_FIELDS, vec![Value::List(rows)])
            .ok_or_else(|| invalid("cannot encode graph directory page"))?;
        output.write_all(&page)?;
    }
    Ok(())
}

/// Read the complete directory and locate the first payload byte without decoding a payload.
pub(in crate::artifact) fn decode_index(bytes: &[u8]) -> Result<(Index, usize), GraphArtifactError> {
    let (header, consumed) =
        decode_directory(bytes, INDEX.0, INDEX.1, INDEX_FIELDS).map_err(GraphArtifactError::Malformed)?;
    let Ok([count, Value::List(names), Value::List(kinds)]) = <[_; 3]>::try_from(header) else {
        return Err(invalid("invalid graph record directory"));
    };
    let mut remaining = usize::try_from(number(count)?).map_err(|error| invalid(&error.to_string()))?;
    let fields = names.into_iter().map(text).collect::<Result<_, _>>()?;
    let kinds: Vec<_> = kinds.into_iter().map(text).collect::<Result<_, _>>()?;
    if kinds.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err(invalid("graph directory kinds are duplicated or unordered"));
    }
    let mut consumed = consumed;
    let mut offset = 0_u64;
    let mut entries = Vec::new();
    while remaining > 0 {
        let page = bytes
            .get(consumed..)
            .ok_or_else(|| invalid("missing graph directory page"))?;
        let expected = remaining.min(PAGE_ENTRIES);
        consumed += read_page(page, expected, &kinds, &mut offset, &mut entries)?;
        remaining -= expected;
    }
    Ok((Index { fields, entries }, consumed))
}

/// Read the expected page and reconstruct its checked contiguous range offsets.
fn read_page(
    bytes: &[u8],
    expected: usize,
    kinds: &[String],
    offset: &mut u64,
    entries: &mut Vec<Entry>,
) -> Result<usize, GraphArtifactError> {
    let (fields, consumed) =
        decode_directory(bytes, PAGE.0, PAGE.1, PAGE_FIELDS).map_err(GraphArtifactError::Malformed)?;
    let Ok([Value::List(ranges)]) = <[_; 1]>::try_from(fields) else {
        return Err(invalid("invalid graph record directory page"));
    };
    if ranges.len() != expected {
        return Err(invalid("incorrect graph directory page count"));
    }
    for row in ranges {
        let Value::Tuple(fields) = row else {
            return Err(invalid("invalid graph record range"));
        };
        let Ok([kind, Value::Text(id), length]) = <[_; 3]>::try_from(fields) else {
            return Err(invalid("invalid graph record range fields"));
        };
        let slot = usize::try_from(number(kind)?).map_err(|error| invalid(&error.to_string()))?;
        let kind = kinds
            .get(slot)
            .ok_or_else(|| invalid("unknown graph directory kind slot"))?
            .clone();
        let length = number(length)?;
        entries.push(Entry {
            kind,
            id,
            offset: *offset,
            length,
        });
        *offset = offset
            .checked_add(length)
            .ok_or_else(|| invalid("graph directory range overflow"))?;
    }
    Ok(consumed)
}

/// Read exactly one bounded Crumb row envelope from a file, using the Crumb length grammar.
pub(in crate::artifact) fn read_first_row(mut source: impl Read) -> Result<Vec<u8>, GraphArtifactError> {
    let mut prefix = [0; 7];
    source
        .read_exact(&mut prefix)
        .map_err(|error| invalid(&error.to_string()))?;
    if prefix[..4] != MAGIC[..4] {
        return Err(GraphArtifactError::Version(u32::from_le_bytes(
            prefix[..4].try_into().map_err(|_| invalid("invalid graph prefix"))?,
        )));
    }
    if prefix != MAGIC {
        return Err(invalid("invalid Crumb graph envelope"));
    }
    let mut bytes = prefix.to_vec();
    for _ in 0..10 {
        let mut octet = [0];
        source
            .read_exact(&mut octet)
            .map_err(|error| invalid(&error.to_string()))?;
        bytes.push(octet[0]);
        if octet[0] < 128 {
            let mut cursor = Cursor::new(&bytes[MAGIC.len()..]);
            let mut budget = Budget::new(64, 16, 1);
            let length = cursor.length(&mut budget).map_err(invalid)?;
            if length > MAX_PAYLOAD_BYTES {
                return Err(invalid("graph row exceeds its byte limit"));
            }
            let start = bytes.len();
            bytes.resize(start + length, 0);
            source
                .read_exact(&mut bytes[start..])
                .map_err(|error| invalid(&error.to_string()))?;
            return Ok(bytes);
        }
    }
    Err(invalid("invalid Crumb envelope length"))
}

/// Put an unsigned directory field in the Crumb integer carrier.
fn unsigned(value: u64) -> Value {
    Value::Integer(false, u128::from(value))
}

/// Take one u64 already admitted under the directory's declared field type.
fn number(value: Value) -> Result<u64, GraphArtifactError> {
    match value {
        Value::Integer(false, value) => u64::try_from(value).map_err(|_| invalid("out of range graph number")),
        _ => Err(invalid("invalid graph number")),
    }
}

/// Take a text value already admitted under the directory's declared field type.
fn text(value: Value) -> Result<String, GraphArtifactError> {
    match value {
        Value::Text(value) => Ok(value),
        _ => Err(invalid("invalid graph text")),
    }
}

/// Describe the directory component that made the entire artifact unreadable.
fn invalid(reason: &str) -> GraphArtifactError {
    GraphArtifactError::Malformed(reason.into())
}
