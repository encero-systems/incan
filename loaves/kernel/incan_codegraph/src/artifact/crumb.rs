//! Graph-local typed Crumb rows built through the existing native Crumb implementation.

#[path = "../../../../stdlib/primitives/rust/src/crumb/semantic_blocks.rs"]
mod blocks;
#[path = "../../../../stdlib/primitives/rust/src/crumb/semantic_columns.rs"]
mod columns;
#[path = "directory.rs"]
mod directory;
#[path = "../../../../stdlib/primitives/rust/src/crumb/encoders.rs"]
mod encoders;
#[path = "../../../../stdlib/primitives/rust/src/crumb/semantic_envelope.rs"]
mod envelope;
#[path = "../../../../stdlib/primitives/rust/src/crumb/semantic_hash.rs"]
mod hash;
#[path = "../../../../stdlib/primitives/rust/src/crumb/semantic_row_cells.rs"]
mod row_cells;
#[path = "../../../../stdlib/primitives/rust/src/crumb/semantic_row_cursor.rs"]
mod row_cursor;
#[path = "../../../../stdlib/primitives/rust/src/crumb/semantic_row_write.rs"]
mod row_write;
#[path = "../../../../stdlib/primitives/rust/src/crumb/semantic_rows.rs"]
mod rows;
#[path = "value.rs"]
mod value;

use columns::Budget;
use hash::Value;
use row_cursor::Span;
use rows::Meta;
use rows::{ReadInputs, Record, Rows, admit, get, read_rows};

pub(super) use directory::{decode_index, decode_origins, encode_index, encode_origins, read_first_row};

pub use encoders::{Encoded, encode_integer_unsigned, encode_native_signed, encode_native_unsigned, frame};

const MAX_PAYLOAD_BYTES: usize = 67_108_864;
const PAYLOAD_BUDGET_BYTES: u64 = 268_435_456;

/// Bound the graph's Crumb metadata projection with the same limits as its owning row.
fn encode_value(value: Meta) -> Option<Vec<u8>> {
    let mut budget = Budget::new(PAYLOAD_BUDGET_BYTES, 1_048_576, 128);
    let mut bytes = Vec::new();
    rows::encode_metadata(&value, &mut bytes, &mut budget).ok()?;
    Some(bytes)
}

/// Read a complete Crumb metadata value with bounded depth, bytes and members.
fn decode_value(bytes: &[u8]) -> Option<Meta> {
    let mut budget = Budget::new(PAYLOAD_BUDGET_BYTES, 1_048_576, 128);
    rows::read_metadata(bytes, 0, &mut budget).ok()
}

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

/// Write a graph projection using the shared Crumb metadata grammar.
pub(super) fn encode_graph_value(
    wire: serde_json::Value,
    names: &mut std::collections::BTreeMap<String, u32>,
) -> Result<Vec<u8>, super::GraphArtifactError> {
    encode_value(value::project(wire, names)?)
        .ok_or_else(|| super::GraphArtifactError::Malformed("cannot write graph Crumb value".into()))
}

/// Materialize a selected portable graph projection under its owning row's bounds.
pub(super) fn decode_graph_value(
    bytes: &[u8],
    names: &[String],
) -> Result<serde_json::Value, super::GraphArtifactError> {
    let value = decode_value(bytes)
        .ok_or_else(|| super::GraphArtifactError::Malformed("cannot read graph Crumb value".into()))?;
    value::restore(value, names)
}

/// Write the bounded codegraph payload as one synthetic Crumb row.
fn encode_payload_row_native(
    selector: Vec<u8>,
    model: String,
    kind: String,
    id: String,
    payload: Vec<u8>,
) -> Option<Vec<u8>> {
    if payload.len() > MAX_PAYLOAD_BYTES {
        return None;
    }
    let mut budget = Budget::new(PAYLOAD_BUDGET_BYTES, 1_048_576, 128);
    let description = admit(payload_description(selector, model), true, &[], &mut budget).ok()?;
    let value = Value::Record(vec![
        hash::Field {
            identity: b"kind__".to_vec(),
            canonical: true,
            absent: 'r',
            value: Value::Text(kind),
        },
        hash::Field {
            identity: b"id____".to_vec(),
            canonical: true,
            absent: 'r',
            value: Value::Text(id),
        },
        hash::Field {
            identity: b"value_".to_vec(),
            canonical: true,
            absent: 'r',
            value: Value::Binary(payload.into()),
        },
    ]);
    row_write::write_rows(&Rows {
        dictionary: vec![description].into(),
        records: vec![Record {
            slot: 0,
            read_allowance: None,
            value,
            origin: 0,
            length: 0,
        }],
        sealed: false,
        consumed: 0,
    })
}

/// Read one bounded synthetic Crumb row back as selector, model, kind, id and payload. Refuse oversized input, any
/// dictionary or record count other than one, and any field other than the three the payload row writes.
fn decode_payload_row_native(data: &[u8]) -> Option<PayloadRow> {
    if data.len() > MAX_PAYLOAD_BYTES + 4096 {
        return None;
    }
    let mut budget = Budget::new(PAYLOAD_BUDGET_BYTES, 1_048_576, 128);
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
    .ok()?;
    if rows.dictionary.len() != 1 || rows.records.len() != 1 {
        return None;
    }
    let description = &rows.dictionary[0];
    let Meta::Text(model) = get(&description.metadata, "path")? else {
        return None;
    };
    let record = rows.records.into_iter().next()?;
    let Value::Record(fields) = record.value else {
        return None;
    };
    let mut kind = None;
    let mut id = None;
    let mut payload = None;
    for field in fields {
        match (field.identity.as_slice(), field.value) {
            (b"kind__", Value::Text(value)) => kind = Some(value),
            (b"id____", Value::Text(value)) => id = Some(value),
            (b"value_", Value::Binary(hash::Binary::Owned(value))) => payload = Some(value),
            _ => return None,
        }
    }
    Some(PayloadRow {
        selector: description.key.clone(),
        model: model.clone(),
        schema: description.digest.clone(),
        kind: kind?,
        id: id?,
        payload: payload?,
    })
}

/// Describe the payload record type, nominal by `selector` at path `model`, with its kind, id and payload fields.
fn payload_description(selector: Vec<u8>, model: String) -> Meta {
    description(
        &selector,
        &model,
        &[
            (b"kind__", "kind", "string"),
            (b"id____", "id", "string"),
            (b"value_", "payload", "binary"),
        ],
    )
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

pub(super) struct PayloadRow {
    pub(super) selector: Vec<u8>,
    pub(super) model: String,
    pub(super) schema: Vec<u8>,
    pub(super) kind: String,
    pub(super) id: String,
    pub(super) payload: Vec<u8>,
}

/// Write `payload` with its selector, model path, kind and id as one Crumb row; `None` when the payload exceeds
/// 64 MiB or the row cannot be written.
pub(super) fn encode_payload_row(
    selector: Vec<u8>,
    model: String,
    kind: String,
    id: String,
    payload: Vec<u8>,
) -> Option<Vec<u8>> {
    encode_payload_row_native(selector, model, kind, id, payload)
}

/// Read one codegraph payload row back into its named parts; `None` when the bytes are not exactly such a row.
pub(super) fn decode_payload_row(data: &[u8]) -> Option<PayloadRow> {
    decode_payload_row_native(data)
}

/// Compute the model description hash for the compiler's declared shape, independent of individual records.
pub(super) fn payload_schema(selector: &[u8], model: &str) -> Option<Vec<u8>> {
    let mut budget = Budget::new(PAYLOAD_BUDGET_BYTES, 1_048_576, 128);
    admit(
        payload_description(selector.to_vec(), model.to_owned()),
        true,
        &[],
        &mut budget,
    )
    .ok()
    .map(|description| description.digest)
}
