//! Graph-local typed Crumb rows built through the existing native Crumb implementation.

#[path = "directory.rs"]
mod directory;
#[path = "value.rs"]
mod value;

use std::sync::Arc;

use incan_crumb_codec::crumb::{
    columns::{self, Budget},
    hash::{self, Value},
    row_cursor::Span,
    row_write,
    rows::{self, Meta, ReadInputs, Record, Rows, Stored, admit, read_rows},
};
use sha2::{Digest, Sha256};

pub(super) use directory::{decode_index, decode_origins, encode_index, encode_origins, read_first_row};

pub use incan_crumb_codec::crumb::{
    Encoded, encode_integer_unsigned, encode_native_signed, encode_native_unsigned, frame,
};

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

/// The registered row models for one graph record kind. Call rows with type evidence use typed fields
/// alongside the established declaration and navigation payload.
pub(super) struct PayloadCodec {
    dictionaries: Vec<Arc<[Stored]>>,
    supplied: Arc<[Meta]>,
    encoded: Vec<Vec<u8>>,
}

const ID: &[u8] = b"id____";
const PAYLOAD: &[u8] = b"value_";
const SOURCE_NAME: &[u8] = b"srcnam";
const TOKEN_ARGUMENTS: &[u8] = b"tokens";
const RETURN_TYPE: &[u8] = b"return";
const EXPLANATION: &[u8] = b"reason";

pub(super) type GraphPayload = (Vec<u8>, Option<crate::CodegraphCallSelection>);

impl PayloadCodec {
    /// Admit each model once and retain the established call model for rows without type evidence.
    pub(super) fn new(selector: &[u8], model: &str) -> Option<Self> {
        let common = [(ID, "identity_digest", "binary"), (PAYLOAD, "payload", "binary")];
        let mut supplied = vec![description(selector, model, &common)];
        if selector == b"cgcall\0" {
            let mut directed = common.to_vec();
            directed.extend([
                (SOURCE_NAME, "source_callable", "string"),
                (TOKEN_ARGUMENTS, "type_token_arguments", "list<string>"),
                (RETURN_TYPE, "return_type", "string"),
                (EXPLANATION, "explanation", "string"),
            ]);
            supplied.push(description(
                b"cgtcal\0",
                "incan.codegraph.type-directed-call/1",
                &directed,
            ));
        }
        let mut budget = Budget::new(PAYLOAD_BUDGET_BYTES, 1_048_576, 128);
        let mut dictionaries = Vec::new();
        let mut encoded = Vec::new();
        for schema in &supplied {
            let checked = admit(schema.clone(), false, &[], &mut budget).ok()?;
            encoded.push(encode_value(schema.clone())?);
            dictionaries.push(Arc::from([checked]));
        }
        Some(Self {
            dictionaries,
            supplied: supplied.into(),
            encoded,
        })
    }

    /// Keep a fixed-width identity witness and encode the selected overload facts as named Crumb fields.
    pub(super) fn write(
        &self,
        id: &str,
        payload: Vec<u8>,
        selection: Option<crate::CodegraphCallSelection>,
    ) -> Option<Vec<u8>> {
        if payload.len() > MAX_PAYLOAD_BYTES {
            return None;
        }
        let dictionary = self.dictionaries.get(usize::from(selection.is_some()))?;
        let mut values = vec![
            binary_field(ID, Sha256::digest(id.as_bytes()).to_vec()),
            binary_field(PAYLOAD, payload),
        ];
        if let Some(selected) = selection {
            values.extend([
                required_field(SOURCE_NAME, Value::Text(selected.source_name)),
                required_field(
                    TOKEN_ARGUMENTS,
                    Value::List(selected.type_token_arguments.into_iter().map(Value::Text).collect()),
                ),
                required_field(RETURN_TYPE, Value::Text(selected.return_type)),
                required_field(EXPLANATION, Value::Text(selected.explanation)),
            ]);
        }
        row_write::write_rows(&Rows {
            dictionary: Arc::clone(dictionary),
            records: vec![Record {
                slot: 0,
                read_allowance: None,
                value: Value::Record(values),
                origin: 0,
                length: 0,
            }],
            sealed: false,
            consumed: 0,
        })
    }

    /// Admit the indexed row and restore its typed selection extension by field identity.
    pub(super) fn read(&self, data: &[u8], id: &str) -> Option<GraphPayload> {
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
        let model = self
            .dictionaries
            .iter()
            .position(|dictionary| schema.key == dictionary[0].key && schema.digest == dictionary[0].digest)?;
        if schema.inline {
            return None;
        }
        let [row] = <[Record; 1]>::try_from(rows.records).ok()?;
        let Value::Record(fields) = row.value else { return None };
        if model == 0 {
            let [identity, payload] = <[hash::Field; 2]>::try_from(fields).ok()?;
            return match (identity.value, payload.value) {
                (Value::Binary(hash::Binary::Owned(identity)), Value::Binary(hash::Binary::Owned(payload)))
                    if identity.as_slice() == &Sha256::digest(id.as_bytes())[..] =>
                {
                    Some((payload, None))
                }
                _ => None,
            };
        }
        let mut values = fields
            .into_iter()
            .map(|field| (field.identity, field.value))
            .collect::<std::collections::BTreeMap<_, _>>();
        let Value::Binary(hash::Binary::Owned(identity)) = values.remove(ID)? else {
            return None;
        };
        if identity.as_slice() != &Sha256::digest(id.as_bytes())[..] {
            return None;
        }
        let Value::Binary(hash::Binary::Owned(payload)) = values.remove(PAYLOAD)? else {
            return None;
        };
        Some((payload, Some(read_call_selection(values)?)))
    }
}

/// Restore a selected call's optional typed facts after its owning model has been admitted.
fn read_call_selection(
    mut values: std::collections::BTreeMap<Vec<u8>, Value>,
) -> Option<crate::CodegraphCallSelection> {
    let Value::List(arguments) = values.remove(TOKEN_ARGUMENTS)? else {
        return None;
    };
    let type_token_arguments = arguments.into_iter().map(selection_text).collect::<Option<_>>()?;
    Some(crate::CodegraphCallSelection {
        source_name: selection_text(values.remove(SOURCE_NAME)?)?,
        type_token_arguments,
        return_type: selection_text(values.remove(RETURN_TYPE)?)?,
        explanation: selection_text(values.remove(EXPLANATION)?)?,
    })
}

/// Move one text field from the admitted call payload.
fn selection_text(value: Value) -> Option<String> {
    let Value::Text(text) = value else { return None };
    Some(text)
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
    required_field(identity, Value::Binary(value.into()))
}

/// Place a value under the declared field identity with the model's required-presence policy.
fn required_field(identity: &[u8], value: Value) -> hash::Field {
    hash::Field {
        identity: identity.to_vec(),
        canonical: true,
        absent: 'r',
        value,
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

#[cfg(test)]
mod callable_payload_tests {
    use super::{PayloadCodec, encode_graph_value};
    use crate::CodegraphCallSelection;

    /// A selected call uses the typed Crumb extension and remains readable beside ordinary call rows.
    #[test]
    fn typed_call_selection_round_trips() -> Result<(), Box<dyn std::error::Error>> {
        let codec = PayloadCodec::new(b"cgcall\0", "incan.codegraph.call/4").ok_or("call model refused")?;
        let selection = CodegraphCallSelection {
            source_name: "cast".into(),
            type_token_arguments: vec!["Type[int]".into()],
            return_type: "str".into(),
            explanation: "`cast` accepts Type[int] and returns str.".into(),
        };
        let payload = encode_graph_value(serde_json::json!({"callee": "safe_cast"}), &mut Default::default())?;
        let ordinary = codec
            .write("ordinary", payload.clone(), None)
            .ok_or("ordinary call could not be written")?;
        let selected = codec
            .write("selected", payload.clone(), Some(selection.clone()))
            .ok_or("selected call could not be written")?;
        assert_ne!(codec.model_reference(&ordinary)?, codec.model_reference(&selected)?);
        assert_eq!(
            codec.read(&selected, "selected"),
            Some((payload.clone(), Some(selection)))
        );
        assert_eq!(codec.read(&ordinary, "ordinary"), Some((payload, None)));
        assert!(codec.read(&selected, "ordinary").is_none());
        Ok(())
    }
}
