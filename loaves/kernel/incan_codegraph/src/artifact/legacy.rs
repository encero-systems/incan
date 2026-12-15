//! The read-only reader of layout 8, the graph layout before typed columns, kept so that a graph a published Loaf
//! carries in that layout stays readable. The independent graph store uses the same individual row codec.
//!
//! After the origins row, layout 8 holds a record directory (shared field names, record kinds and paged ranges) and
//! then one Crumb row per record. Each row's model wraps a 32-byte digest of the record's identity and a Crumb
//! metadata projection of its wire object, whose objects are lists of `[field index, value]` pairs under a single
//! `fields` key. The directory is admitted completely on open; a record's row is read and checked against its
//! directory entry only when the record is requested.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::Value as Json;
use sha2::{Digest, Sha256};

use super::super::GraphArtifactError;
use super::hash::{self, Value};
use super::rows::{self, Meta, ReadInputs, Record, Rows, Stored, admit, read_rows};
use super::{Budget, MAX_PAYLOAD_BYTES, PAYLOAD_BUDGET_BYTES, decode_directory, description, row_write};

/// The layout this reader reads.
pub(in crate::artifact) const LEGACY_GRAPH_VERSION: u32 = 8;

const INDEX: (&[u8], &str) = (b"cgindx\0", "incan.codegraph.record-directory/2");
const PAGE: (&[u8], &str) = (b"cgpage\0", "incan.codegraph.record-directory-page/1");
const PAGE_ENTRIES: usize = 2_048;
const INDEX_FIELDS: &[(&[u8], &str, &str)] = &[
    (b"count_", "record_count", "u64"),
    (b"fields", "names", "list<string>"),
    (b"kinds_", "kinds", "list<string>"),
];
const PAGE_FIELDS: &[(&[u8], &str, &str)] = &[(b"ranges", "records", "list<tuple<u32,string,u64>>")];

/// One record of the directory: its kind, identity and byte range among the rows.
struct Entry {
    kind: String,
    id: String,
    offset: usize,
    length: usize,
}

/// An admitted layout-8 record directory and the per-kind row models.
pub(in crate::artifact) struct LegacyGraph {
    fields: Vec<String>,
    entries: Vec<Entry>,
    rows: usize,
    codecs: BTreeMap<String, RowModel>,
}

/// One record kind's admitted row model.
pub(in crate::artifact) struct RowModel {
    dictionary: Arc<[Stored]>,
    supplied: Arc<[Meta]>,
    encoded: [Vec<u8>; 1],
}

impl LegacyGraph {
    /// Admit the directory at the start of `data` and check that its ranges exactly cover the rows after it.
    pub(in crate::artifact) fn open(data: &[u8]) -> Result<Self, GraphArtifactError> {
        let (fields, entries, rows) = decode_index(data)?;
        let length = data.len() - rows;
        let mut next = 0usize;
        for entry in &entries {
            if entry.offset != next {
                return Err(malformed("invalid graph record range"));
            }
            next = entry
                .offset
                .checked_add(entry.length)
                .ok_or_else(|| malformed("graph range overflow"))?;
        }
        if next != length {
            return Err(malformed("graph record ranges do not cover the rows"));
        }
        if entries.first().is_none_or(|entry| entry.kind != "header")
            || entries.iter().filter(|entry| entry.kind == "header").count() != 1
        {
            return Err(malformed("expected exactly one leading header"));
        }
        let mut codecs = BTreeMap::new();
        for entry in &entries {
            if !codecs.contains_key(&entry.kind) {
                codecs.insert(entry.kind.clone(), RowModel::new(&entry.kind)?);
            }
        }
        let graph = Self {
            fields,
            entries,
            rows,
            codecs,
        };
        graph.value(data, 0)?;
        Ok(graph)
    }

    /// Visit selected rows in portable export order, decoding only the rows selected by the caller.
    pub(in crate::artifact) fn visit(
        &self,
        data: &[u8],
        selected: &dyn Fn(&str) -> bool,
        emit: &mut impl FnMut(Json) -> Result<(), GraphArtifactError>,
    ) -> Result<(), GraphArtifactError> {
        for (position, entry) in self.entries.iter().enumerate() {
            if entry.kind == "header" || selected(&entry.kind) {
                emit(self.value(data, position)?)?;
            }
        }
        Ok(())
    }

    /// The records whose identity is `id`, in export order. Layout 8 has no identity index, so the directory is
    /// searched; only matching rows are read.
    pub(in crate::artifact) fn find(&self, data: &[u8], id: &str) -> Result<Vec<Json>, GraphArtifactError> {
        let mut found = Vec::new();
        for (position, entry) in self.entries.iter().enumerate() {
            if entry.id == id {
                found.push(self.value(data, position)?);
            }
        }
        Ok(found)
    }

    /// Read one record's row and rebuild its wire object, checking the row's model and identity digest.
    fn value(&self, data: &[u8], position: usize) -> Result<Json, GraphArtifactError> {
        let entry = &self.entries[position];
        let start = self.rows + entry.offset;
        let row = data
            .get(start..start + entry.length)
            .ok_or_else(|| malformed("graph record outside the file"))?;
        self.codecs
            .get(&entry.kind)
            .ok_or_else(|| malformed("missing graph row model"))?
            .decode(row, &entry.kind, &entry.id, &self.fields)
    }
}

impl RowModel {
    /// Admit one record kind's row model.
    pub(in crate::artifact) fn new(kind: &str) -> Result<Self, GraphArtifactError> {
        let (selector, model) =
            row_model(kind).ok_or_else(|| malformed(&format!("unknown graph record kind {kind}")))?;
        let mut budget = Budget::new(PAYLOAD_BUDGET_BYTES, 1_048_576, 128);
        let schema = description(
            selector,
            model,
            &[
                (b"id____", "identity_digest", "binary"),
                (b"value_", "payload", "binary"),
            ],
        );
        let checked = admit(schema.clone(), false, &[], &mut budget)
            .map_err(|_| malformed(&format!("cannot admit graph record model {model}")))?;
        let mut encoded = Vec::new();
        rows::encode_metadata(&schema, &mut encoded, &mut budget)
            .map_err(|_| malformed(&format!("cannot encode graph record model {model}")))?;
        Ok(Self {
            dictionary: vec![checked].into(),
            supplied: vec![schema].into(),
            encoded: [encoded],
        })
    }

    /// Admit the model, identity and wire fields before either consumer sees the projected record.
    pub(in crate::artifact) fn decode(
        &self,
        row: &[u8],
        kind: &str,
        id: &str,
        fields: &[String],
    ) -> Result<Json, GraphArtifactError> {
        let payload = self
            .read(row, id)
            .ok_or_else(|| malformed("graph Crumb row does not match its index"))?;
        let mut budget = Budget::new(PAYLOAD_BUDGET_BYTES, 1_048_576, 128);
        let meta =
            rows::read_metadata(&payload, 0, &mut budget).map_err(|_| malformed("cannot read graph Crumb value"))?;
        let Json::Object(mut value) = restore(meta, fields)? else {
            return Err(malformed("expected graph record fields"));
        };
        if value.contains_key("record") || value.contains_key("id") {
            return Err(malformed("repeated graph record identity"));
        }
        value.insert("record".into(), Json::String(kind.to_owned()));
        if !id.is_empty() {
            value.insert("id".into(), Json::String(id.to_owned()));
        }
        if kind == "header"
            && value.get("schema_version").and_then(Json::as_u64) != Some(u64::from(crate::CODEGRAPH_SCHEMA_VERSION))
        {
            return Err(malformed("unsupported graph wire schema"));
        }
        Ok(Json::Object(value))
    }

    /// Encode one independent store row, using only the field names that row references.
    pub(in crate::artifact) fn encode(
        &self,
        id: &str,
        value: Json,
    ) -> Result<(Vec<String>, Vec<u8>), GraphArtifactError> {
        let mut names = BTreeMap::new();
        let value = project(value, &mut names)?;
        let mut fields = vec![String::new(); names.len()];
        for (name, slot) in names {
            fields[usize::try_from(slot).map_err(|_| malformed("invalid graph field slot"))?] = name;
        }
        let mut budget = Budget::new(PAYLOAD_BUDGET_BYTES, 1_048_576, 128);
        let mut payload = Vec::new();
        rows::encode_metadata(&value, &mut payload, &mut budget)
            .map_err(|_| malformed("cannot encode graph row value"))?;
        if payload.len() > MAX_PAYLOAD_BYTES {
            return Err(malformed("graph row exceeds its payload limit"));
        }
        let binary = |identity: &[u8], value: Vec<u8>| hash::Field {
            identity: identity.to_vec(),
            canonical: true,
            absent: 'r',
            value: Value::Binary(value.into()),
        };
        let row = row_write::write_rows(&Rows {
            dictionary: Arc::clone(&self.dictionary),
            records: vec![Record {
                slot: 0,
                read_allowance: None,
                value: Value::Record(vec![
                    binary(b"id____", Sha256::digest(id.as_bytes()).to_vec()),
                    binary(b"value_", payload),
                ]),
                origin: 0,
                length: 0,
            }],
            sealed: false,
            consumed: 0,
        })
        .ok_or_else(|| malformed("cannot encode graph row"))?;
        Ok((fields, row))
    }

    /// Restore the payload of one row, refusing another model, record count or identity digest at that address.
    fn read(&self, data: &[u8], id: &str) -> Option<Vec<u8>> {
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

/// The Crumb selector and model of a record kind's layout-8 rows; `None` for a kind that layout does not know.
fn row_model(kind: &str) -> Option<(&'static [u8], &'static str)> {
    Some(match kind {
        "header" => (b"cghead\0", "incan.codegraph.header/4"),
        "file" => (b"cgfile\0", "incan.codegraph.file/4"),
        "namespace" => (b"cgnmsp\0", "incan.codegraph.namespace/4"),
        "module" => (b"cgmodu\0", "incan.codegraph.module/4"),
        "declaration" => (b"cgdecl\0", "incan.codegraph.declaration/4"),
        "import" => (b"cgimpt\0", "incan.codegraph.import/4"),
        "export" => (b"cgexpt\0", "incan.codegraph.export/4"),
        "reference" => (b"cgrefe\0", "incan.codegraph.reference/4"),
        "call" => (b"cgcall\0", "incan.codegraph.call/4"),
        "containment" => (b"cgcont\0", "incan.codegraph.containment/4"),
        "diagnostic" => (b"cgdiag\0", "incan.codegraph.diagnostic/4"),
        "registry" => (b"cgregi\0", "incan.codegraph.registry/4"),
        "c_binding" => (b"cgbind\0", "incan.codegraph.c-binding/4"),
        "c_binding_call" => (b"cgclal\0", "incan.codegraph.c-binding-call/4"),
        "c_binding_facade" => (b"cgfacd\0", "incan.codegraph.c-binding-facade/4"),
        "capability" => (b"cgcapb\0", "incan.codegraph.capability/4"),
        _ => return None,
    })
}

/// Admit the directory: its field names and kinds, then each page of contiguous ranges. Returns the names, the
/// entries and the offset of the first row.
fn decode_index(data: &[u8]) -> Result<(Vec<String>, Vec<Entry>, usize), GraphArtifactError> {
    let (header, mut consumed) =
        decode_directory(data, INDEX.0, INDEX.1, INDEX_FIELDS).map_err(GraphArtifactError::Malformed)?;
    let Ok([count, Value::List(names), Value::List(kinds)]) = <[_; 3]>::try_from(header) else {
        return Err(malformed("invalid graph record directory"));
    };
    let mut remaining = usize::try_from(number(&count)?).map_err(|_| malformed("invalid graph record count"))?;
    let fields = names.iter().map(text).collect::<Result<Vec<_>, _>>()?;
    let kinds = kinds.iter().map(text).collect::<Result<Vec<_>, _>>()?;
    if kinds.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err(malformed("graph directory kinds are duplicated or unordered"));
    }
    let mut offset = 0usize;
    let mut entries = Vec::new();
    while remaining > 0 {
        let page = data
            .get(consumed..)
            .ok_or_else(|| malformed("missing graph directory page"))?;
        let expected = remaining.min(PAGE_ENTRIES);
        let (ranges, used) =
            decode_directory(page, PAGE.0, PAGE.1, PAGE_FIELDS).map_err(GraphArtifactError::Malformed)?;
        let Ok([Value::List(ranges)]) = <[_; 1]>::try_from(ranges) else {
            return Err(malformed("invalid graph record directory page"));
        };
        if ranges.len() != expected {
            return Err(malformed("incorrect graph directory page count"));
        }
        for range in ranges {
            let Value::Tuple(parts) = range else {
                return Err(malformed("invalid graph record range"));
            };
            let Ok([slot, Value::Text(id), length]) = <[_; 3]>::try_from(parts) else {
                return Err(malformed("invalid graph record range fields"));
            };
            let slot = usize::try_from(number(&slot)?).map_err(|_| malformed("invalid graph kind slot"))?;
            let kind = kinds
                .get(slot)
                .ok_or_else(|| malformed("unknown graph directory kind slot"))?
                .clone();
            let length = usize::try_from(number(&length)?).map_err(|_| malformed("invalid graph range"))?;
            entries.push(Entry {
                kind,
                id,
                offset,
                length,
            });
            offset = offset
                .checked_add(length)
                .ok_or_else(|| malformed("graph range overflow"))?;
        }
        consumed += used;
        remaining -= expected;
    }
    Ok((fields, entries, consumed))
}

/// Rebuild a layout-8 wire value: objects are `fields` lists of `[field index, value]` pairs, non-integer numbers
/// are eight IEEE octets.
fn restore(value: Meta, names: &[String]) -> Result<Json, GraphArtifactError> {
    Ok(match value {
        Meta::Map(entries) => {
            let Ok([(kind, Meta::List(fields))]) = <[_; 1]>::try_from(entries) else {
                return Err(malformed("invalid graph object"));
            };
            if kind != "fields" {
                return Err(malformed("invalid graph object field list"));
            }
            let mut object = serde_json::Map::new();
            for field in fields {
                let Meta::List(pair) = field else {
                    return Err(malformed("invalid graph field"));
                };
                let Ok([Meta::Integer(index), value]) = <[_; 2]>::try_from(pair) else {
                    return Err(malformed("invalid graph field slot"));
                };
                let name = usize::try_from(index)
                    .ok()
                    .and_then(|index| names.get(index))
                    .ok_or_else(|| malformed("unknown graph field slot"))?;
                if object.insert(name.clone(), restore(value, names)?).is_some() {
                    return Err(malformed("duplicate graph field"));
                }
            }
            Json::Object(object)
        }
        Meta::List(values) => Json::Array(
            values
                .into_iter()
                .map(|value| restore(value, names))
                .collect::<Result<_, _>>()?,
        ),
        Meta::Null => Json::Null,
        Meta::Boolean(value) => Json::Bool(value),
        Meta::Integer(value) => {
            if let Ok(value) = i64::try_from(value) {
                Json::from(value)
            } else {
                Json::from(u64::try_from(value).map_err(|_| malformed("invalid graph integer"))?)
            }
        }
        Meta::Binary(value) => {
            let octets = <[u8; 8]>::try_from(value).map_err(|_| malformed("invalid graph float width"))?;
            Json::Number(
                serde_json::Number::from_f64(f64::from_le_bytes(octets))
                    .ok_or_else(|| malformed("invalid graph float"))?,
            )
        }
        Meta::Text(value) => Json::String(value),
        Meta::Symbol(_) => return Err(malformed("unexpected graph symbol")),
    })
}

/// A directory text value.
fn text(value: &Value) -> Result<String, GraphArtifactError> {
    match value {
        Value::Text(text) => Ok(text.clone()),
        _ => Err(malformed("invalid graph text")),
    }
}

/// A directory unsigned integer.
fn number(value: &Value) -> Result<u64, GraphArtifactError> {
    match value {
        Value::Integer(false, value) => u64::try_from(*value).map_err(|_| malformed("out of range graph number")),
        _ => Err(malformed("invalid graph number")),
    }
}

/// Identify an unreadable layout-8 graph.
fn malformed(reason: &str) -> GraphArtifactError {
    GraphArtifactError::Malformed(reason.into())
}

/// Lower a projected graph value into the ordinary Crumb value grammar without preserving a second wire codec.
fn project(value: Json, names: &mut BTreeMap<String, u32>) -> Result<Meta, GraphArtifactError> {
    Ok(match value {
        Json::Null => Meta::Null,
        Json::Bool(value) => Meta::Boolean(value),
        Json::Number(value) => {
            if let Some(value) = value.as_i64() {
                Meta::Integer(i128::from(value))
            } else if let Some(value) = value.as_u64() {
                Meta::Integer(i128::from(value))
            } else {
                let float = value.as_f64().ok_or_else(|| malformed("invalid graph number"))?;
                Meta::Binary(float.to_le_bytes().to_vec())
            }
        }
        Json::String(value) => Meta::Text(value),
        Json::Array(values) => Meta::List(
            values
                .into_iter()
                .map(|value| project(value, names))
                .collect::<Result<_, _>>()?,
        ),
        Json::Object(values) => {
            let mut fields = Vec::with_capacity(values.len());
            for (name, value) in values {
                let next = u32::try_from(names.len()).map_err(|_| malformed("too many graph field names"))?;
                let index = *names.entry(name).or_insert(next);
                fields.push(Meta::List(vec![
                    Meta::Integer(i128::from(index)),
                    project(value, names)?,
                ]));
            }
            Meta::Map(vec![("fields".to_owned(), Meta::List(fields))])
        }
    })
}
