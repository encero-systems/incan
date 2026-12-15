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

use std::sync::Arc;

use columns::Budget;
use hash::Value;
use row_cursor::Span;
use rows::Meta;
use rows::{ReadInputs, Record, Rows, Stored, admit, read_rows};
use sha2::{Digest, Sha256};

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

/// The registered Crumb model shared by every row of one graph record kind.
pub(super) struct PayloadCodec {
    dictionary: Arc<[Stored]>,
    supplied: Arc<[Meta]>,
    encoded: [Vec<u8>; 1],
}

impl PayloadCodec {
    /// Admit the model once. Each payload carries its Crumb description reference.
    pub(super) fn new(selector: &[u8], model: &str) -> Option<Self> {
        let mut budget = Budget::new(PAYLOAD_BUDGET_BYTES, 1_048_576, 128);
        let schema = description(
            selector,
            model,
            &[
                (b"id____", "identity_digest", "binary"),
                (b"value_", "payload", "binary"),
            ],
        );
        let checked = admit(schema.clone(), false, &[], &mut budget).ok()?;
        let encoded = [encode_value(schema.clone())?];
        Some(Self {
            dictionary: vec![checked].into(),
            supplied: vec![schema].into(),
            encoded,
        })
    }

    /// Keep a fixed-width identity witness so the reader can still reject a row at the wrong index address.
    pub(super) fn write(&self, id: &str, payload: Vec<u8>) -> Option<Vec<u8>> {
        if payload.len() > MAX_PAYLOAD_BYTES {
            return None;
        }
        let value = Value::Record(vec![
            binary_field(b"id____", Sha256::digest(id.as_bytes()).to_vec()),
            binary_field(b"value_", payload),
        ]);
        row_write::write_rows(&Rows {
            dictionary: Arc::clone(&self.dictionary),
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

    /// Restore the payload selected by the directory and refuse another record or description at that address.
    pub(super) fn read(&self, data: &[u8], id: &str) -> Option<Vec<u8>> {
        if data.len() > MAX_PAYLOAD_BYTES + 4096 {
            return None;
        }
        let mut budget = Budget::new(PAYLOAD_BUDGET_BYTES, 1_048_576, 128);
        let rows = read_rows(
            data,
            &ReadInputs {
                encoded_descriptions: Some((&self.encoded, &self.supplied)),
                supplied: &self.supplied,
                kinds: &[],
                require_sealed: false,
                exact: true,
            },
            None,
            &mut budget,
        )
        .ok()?;
        let [schema] = rows.dictionary.as_ref() else {
            return None;
        };
        if schema.inline || schema.key != self.dictionary[0].key || schema.digest != self.dictionary[0].digest {
            return None;
        }
        let [row] = <[Record; 1]>::try_from(rows.records).ok()?;
        let Value::Record(fields) = row.value else { return None };
        let [identity, payload] = <[hash::Field; 2]>::try_from(fields).ok()?;
        match (identity.value, payload.value) {
            (Value::Binary(hash::Binary::Owned(identity)), Value::Binary(hash::Binary::Owned(payload)))
                if identity.as_slice() == &Sha256::digest(id.as_bytes())[..] =>
            {
                Some(payload)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
impl PayloadCodec {
    /// Inspect an emitted row's dictionary independently of the graph reader's checks.
    pub(super) fn model_reference(&self, encoded: &[u8]) -> Result<Vec<u8>, String> {
        let rows = read_rows(
            encoded,
            &ReadInputs {
                encoded_descriptions: None,
                supplied: &self.supplied,
                kinds: &[],
                require_sealed: false,
                exact: true,
            },
            None,
            &mut Budget::new(PAYLOAD_BUDGET_BYTES, 1_048_576, 128),
        )
        .map_err(|error| format!("{error:?}"))?;
        let [model] = rows.dictionary.as_ref() else {
            return Err("graph row must name exactly one model".into());
        };
        assert!(!model.inline, "graph row inlines its model");
        Ok(model.digest.clone())
    }
}

/// Move a graph buffer directly into its required Crumb field.
fn binary_field(identity: &[u8], value: Vec<u8>) -> hash::Field {
    hash::Field {
        identity: identity.to_vec(),
        canonical: true,
        absent: 'r',
        value: Value::Binary(value.into()),
    }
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
