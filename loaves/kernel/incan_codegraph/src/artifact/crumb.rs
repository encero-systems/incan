//! The graph's Crumb codec: the native Crumb sources it shares with the standard library, the graph's typed models,
//! and the leading origins row before the record columns.

#[path = "../../../../stdlib/primitives/rust/src/crumb/semantic_blocks.rs"]
mod blocks;
#[path = "../../../../stdlib/primitives/rust/src/crumb/semantic_column_access.rs"]
mod column_access;
#[path = "../../../../stdlib/primitives/rust/src/crumb/semantic_columns.rs"]
mod columns;
#[path = "directory.rs"]
mod directory;
#[path = "../../../../stdlib/primitives/rust/src/crumb/semantic_envelope.rs"]
mod envelope;
#[path = "../../../../stdlib/primitives/rust/src/crumb/semantic_hash.rs"]
mod hash;
#[path = "legacy.rs"]
mod legacy;
#[path = "model.rs"]
mod model;
#[path = "nested.rs"]
mod nested;
#[path = "reader.rs"]
mod reader;
#[path = "registry.rs"]
mod registry;
#[path = "../../../../stdlib/primitives/rust/src/crumb/semantic_row_cells.rs"]
mod row_cells;
#[path = "../../../../stdlib/primitives/rust/src/crumb/semantic_row_cursor.rs"]
mod row_cursor;
#[path = "../../../../stdlib/primitives/rust/src/crumb/semantic_row_write.rs"]
mod row_write;
#[path = "../../../../stdlib/primitives/rust/src/crumb/semantic_rows.rs"]
mod rows;
#[path = "writer.rs"]
mod writer;

use columns::Budget;
use hash::Value;
use row_cursor::Span;
use rows::Meta;
use rows::{ReadInputs, Record, Rows, admit, read_rows};

pub(super) use directory::{decode_origins, encode_origins, read_first_row};
pub(super) use legacy::{LEGACY_GRAPH_VERSION, LegacyGraph};
pub(super) use reader::GraphColumns;
pub(super) use writer::GraphWriter;
#[cfg(test)]
pub(super) use {model::MAX_OWNER_DEPTH as MAX_STABLE_OWNER_DEPTH, writer::split_digest};

const MAX_PAYLOAD_BYTES: usize = 67_108_864;
const PAYLOAD_BUDGET_BYTES: u64 = 268_435_456;

/// Write a directory record under the compiler's declared Crumb model.
fn encode_directory(
    selector: &[u8],
    model: &str,
    fields: &[(&[u8], &str, &str)],
    values: Vec<Value>,
) -> Option<Vec<u8>> {
    if fields.len() != values.len() {
        return None;
    }
    let mut budget = Budget::new(PAYLOAD_BUDGET_BYTES, 1_048_576, 128);
    let description = admit(description(selector, model, fields), true, &[], &mut budget).ok()?;
    let fields = fields
        .iter()
        .zip(values)
        .map(|((identity, ..), value)| hash::Field {
            identity: identity.to_vec(),
            canonical: true,
            absent: 'r',
            value,
        })
        .collect();
    let bytes = row_write::write_rows(&Rows {
        dictionary: vec![description].into(),
        records: vec![Record {
            slot: 0,
            read_allowance: None,
            value: Value::Record(fields),
            origin: 0,
            length: 0,
        }],
        sealed: false,
        consumed: 0,
    })?;
    directory_envelope(&bytes, model).ok()?;
    Some(bytes)
}

/// Check the exact model and read only this directory row, leaving the following records uninterpreted.
fn decode_directory(
    data: &[u8],
    selector: &[u8],
    model: &str,
    fields: &[(&[u8], &str, &str)],
) -> Result<(Vec<Value>, usize), String> {
    let data = directory_envelope(data, model)?;
    // Unlike a single graph value, the directory admits the offsets and typed members of every record at once.
    // Scale its element budget with the checked extent of this row alone, within the graph's directory byte bound.
    let elements = u64::try_from(data.len())
        .map_err(|error| error.to_string())?
        .saturating_mul(2);
    let mut budget = Budget::new(PAYLOAD_BUDGET_BYTES, elements.max(1_048_576), 128);
    let expected =
        admit(description(selector, model, fields), true, &[], &mut budget).map_err(|error| error.to_string())?;
    let rows = read_rows(
        data,
        &ReadInputs {
            encoded_descriptions: None,
            supplied: &[],
            kinds: &[],
            require_sealed: false,
            exact: true,
        },
        None,
        &mut budget,
    )
    .map_err(|error| {
        let cause = budget.cause().map_or_else(String::new, |cause| format!(" ({cause})"));
        format!(
            "invalid Crumb directory `{model}`: {}{cause} at byte {}",
            error.category, error.offset
        )
    })?;
    let Some(found) = rows.dictionary.first().filter(|_| rows.dictionary.len() == 1) else {
        return Err(format!("expected one Crumb description for `{model}`"));
    };
    if found.key != selector || found.digest != expected.digest {
        return Err(format!(
            "wrong schema for `{model}`: recorded {:02x?}, expected {:02x?}",
            found.digest, expected.digest
        ));
    }
    let mut records = rows.records;
    let Some(Record {
        value: Value::Record(values),
        ..
    }) = records.pop().filter(|_| records.is_empty())
    else {
        return Err(format!("expected one Crumb record for `{model}`"));
    };
    Ok((values.into_iter().map(|field| field.value).collect(), rows.consumed))
}

/// Bound the leading Crumb row before admitting its directory. The following graph records supply no budget.
fn directory_envelope<'a>(data: &'a [u8], model: &str) -> Result<&'a [u8], String> {
    const HEADER: &[u8] = b"CRMB\x01\x01\x00";
    let mut header = Span::new(data, 0);
    let mut budget = Budget::new(64, 16, 1);
    if header.take(HEADER.len(), &mut budget).ok() != Some(HEADER) {
        return Err(format!("invalid Crumb directory envelope `{model}`"));
    }
    let length = header.length(&mut budget).map_err(|error| {
        format!(
            "invalid Crumb directory `{model}`: {} at byte {}",
            error.category, error.offset
        )
    })?;
    if length > MAX_PAYLOAD_BYTES {
        return Err(format!("Crumb directory `{model}` exceeds its byte limit"));
    }
    data.get(..header.consumed() + length)
        .ok_or_else(|| format!("truncated Crumb directory `{model}`"))
}

/// Write a finished graph's record and table groups as one `crumb-columns/1` envelope. Its models are referenced by
/// selector and description digest, so the reader supplies them from its own model tables.
pub(super) fn write_columns(writer: GraphWriter) -> Result<Vec<u8>, super::GraphArtifactError> {
    let malformed = |reason: &str| super::GraphArtifactError::Malformed(reason.to_owned());
    let (groups, mut dictionary) = writer.finish()?;
    let descriptions = writer::descriptions();
    let mut budget = Budget::new(PAYLOAD_BUDGET_BYTES, 1_048_576, 128);
    for (selector, _) in &groups {
        if dictionary.iter().any(|entry| entry.key == *selector) {
            continue;
        }
        let (_, description) = descriptions
            .iter()
            .find(|(known, _)| known == selector)
            .ok_or_else(|| malformed("unknown graph model"))?;
        dictionary.push(
            admit(description.clone(), false, &[], &mut budget)
                .map_err(|reason| malformed(&format!("cannot admit a graph model: {reason}")))?,
        );
    }
    dictionary.sort_by(|left, right| left.key.cmp(&right.key));
    let groups = groups
        .into_iter()
        .map(|(selector, columns)| {
            let slot = dictionary
                .iter()
                .position(|entry| entry.key[..] == selector[..])
                .ok_or_else(|| malformed("missing graph model"))?;
            Ok((slot, columns))
        })
        .collect::<Result<Vec<_>, super::GraphArtifactError>>()?;
    column_access::write_envelope(&dictionary, groups).ok_or_else(|| malformed("cannot encode graph columns"))
}

/// Describe one compiler-owned row without relying on layout or field order in a Rust type.
fn description(selector: &[u8], model: &str, fields: &[(&[u8], &str, &str)]) -> Meta {
    Meta::Map(vec![
        ("kind".to_string(), Meta::Text("Record".to_string())),
        ("nominal".to_string(), Meta::Binary(selector.to_vec())),
        ("path".to_string(), Meta::Text(model.to_owned())),
        ("properties".to_string(), Meta::Map(Vec::new())),
        (
            "fields".to_string(),
            Meta::List(
                fields
                    .iter()
                    .map(|(identity, name, storage)| payload_field_description(identity, name, storage))
                    .collect(),
            ),
        ),
    ])
}

/// Describe one required canonical field of the payload record by its identity, name and storage type.
fn payload_field_description(identity: &[u8], name: &str, storage: &str) -> Meta {
    Meta::Map(vec![
        ("id".to_string(), Meta::Binary(identity.to_vec())),
        ("name".to_string(), Meta::Text(name.to_string())),
        ("type".to_string(), Meta::Text(storage.to_string())),
        ("canonical".to_string(), Meta::Boolean(true)),
        ("absent".to_string(), Meta::Text("required".to_string())),
        ("properties".to_string(), Meta::Map(Vec::new())),
    ])
}
