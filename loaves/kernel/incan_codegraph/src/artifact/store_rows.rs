//! Binary checked graph transfer. The producer's address carries position, independent of the stored row's bytes.

use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::path::Path;
use std::sync::Arc;

use incan_crumb_codec::crumb::{
    columns::Budget,
    hash::{self, Field, Value as Cell},
    row_cursor::Span,
    row_write,
    rows::{Record, Rows, Stored, admit},
};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::crumb::{RowModel, StoreProjection, StoreRecords};
use super::{Body, GraphArtifact, GraphArtifactError, project_value};

const MAX_FRAME: usize = 67_108_864;

/// A historical Bakery row and the field table its layout-8 decoder needs.
#[derive(Deserialize)]
struct LegacyStoreRow {
    kind: String,
    id: String,
    fields: Vec<String>,
    encoded: String,
}

/// The checked address schema shared with the Oven transfer reader.
struct AddressModel {
    dictionary: Arc<[Stored]>,
    identities: [[u8; 6]; 4],
}

impl AddressModel {
    /// Admit the same field identities that Oven's StoreRow derives from the contract names.
    fn new() -> Result<Self, GraphArtifactError> {
        let names = ["position", "kind", "id", "identity"];
        let types = ["i64", "string", "string", "string"];
        let identities = names.map(|name| {
            let hash = Sha256::digest(name);
            [hash[0], hash[1], hash[2], hash[3], hash[4], hash[5]]
        });
        let fields = std::array::from_fn::<_, 4, _>(|index| (&identities[index][..], names[index], types[index]));
        let metadata = super::crumb::description(b"cgaadr\0", "incan.codegraph.transfer-address/9", &fields);
        let schema = admit(metadata, false, &[], &mut Budget::new(1_048_576, 4096, 32)).map_err(|_| malformed())?;
        Ok(Self {
            dictionary: vec![schema].into(),
            identities,
        })
    }

    /// Encode the row's selectors and export ordinal under the shared address model.
    fn encode(&self, position: usize, wire: &Value) -> Result<Vec<u8>, GraphArtifactError> {
        let kind = wire.get("record").and_then(Value::as_str).ok_or_else(malformed)?;
        let id = wire.get("id").and_then(Value::as_str).unwrap_or_default();
        let identity = match wire.get("canonical_identity") {
            Some(identity) if kind == "declaration" && !identity.is_null() => serde_json::to_string(identity)?,
            _ => String::new(),
        };
        let values = [
            Cell::Integer(false, u128::try_from(position).map_err(|_| malformed())?),
            Cell::Text(kind.to_owned()),
            Cell::Text(id.to_owned()),
            Cell::Text(identity),
        ];
        let fields = self
            .identities
            .iter()
            .zip(values)
            .map(|(identity, value)| Field {
                identity: identity.to_vec(),
                canonical: true,
                absent: 'r',
                value,
            })
            .collect();
        row_write::write_rows(&Rows {
            dictionary: Arc::clone(&self.dictionary),
            records: vec![Record {
                slot: 0,
                read_allowance: None,
                value: Cell::Record(fields),
                origin: 0,
                length: 0,
            }],
            sealed: false,
            consumed: 0,
        })
        .ok_or_else(malformed)
    }
}

impl GraphArtifact {
    /// Transfer one layout-9 origins record followed by typed address and data pairs in producer order.
    pub fn write_store_rows(&self, mut output: impl Write) -> Result<(), GraphArtifactError> {
        let Body::Columns(columns) = &self.body else {
            return Err(GraphArtifactError::Version(super::LEGACY_GRAPH_VERSION));
        };
        let mut records = StoreRecords::new()?;
        let addresses = AddressModel::new()?;
        write_frame(&mut output, &self.bytes[..self.envelope])?;
        columns.visit_store(self.data(), |position, kind, value, registry| {
            write_frame(&mut output, &addresses.encode(position, &value)?)?;
            let row = records.encode(kind, value, registry, columns.store_dictionary())?;
            write_frame(&mut output, &row)
        })
    }
}

/// Project the selected typed records, decoding only their requested fields.
pub fn project_store_rows(
    mut source: impl BufRead,
    root: &Path,
    fields: &BTreeMap<String, Vec<String>>,
    mut output: impl Write,
) -> Result<(), GraphArtifactError> {
    let records = StoreProjection::new()?;
    while let Some(row) = read_frame(&mut source)? {
        let value = records.project(&row, fields)?;
        serde_json::to_writer(&mut output, &project_value(value, root, fields))?;
        writeln!(output)?;
    }
    Ok(())
}

/// Frame a bounded binary value using the shared Crumb length grammar.
pub(super) fn write_frame(output: &mut impl Write, data: &[u8]) -> Result<(), GraphArtifactError> {
    if data.len() > MAX_FRAME {
        return Err(malformed());
    }
    let mut length = Vec::new();
    hash::unsigned(&mut length, incan_crumb_codec::crumb::wide_count(data.len()));
    output.write_all(&length)?;
    output.write_all(data)?;
    Ok(())
}

/// Admit a length before allocating its payload and distinguish end-of-stream from a truncated frame.
pub(super) fn read_frame(source: &mut impl BufRead) -> Result<Option<Vec<u8>>, GraphArtifactError> {
    if source.fill_buf()?.is_empty() {
        return Ok(None);
    }
    let mut prefix = [0; 10];
    for index in 0..prefix.len() {
        source.read_exact(&mut prefix[index..=index])?;
        if prefix[index] < 128 {
            let mut cursor = Span::new(&prefix[..=index], 0);
            let size = cursor.length(&mut Budget::new(64, 16, 1)).map_err(|_| malformed())?;
            if size > MAX_FRAME {
                return Err(malformed());
            }
            let mut body = vec![0; size];
            source.read_exact(&mut body)?;
            return Ok(Some(body));
        }
    }
    Err(malformed())
}

/// Project the rows Oven selected from one committed snapshot, validating each row before restoring source paths.
pub fn project_legacy_store_rows(
    source: impl BufRead,
    root: &Path,
    fields: &BTreeMap<String, Vec<String>>,
    mut output: impl Write,
) -> Result<(), GraphArtifactError> {
    let mut codecs = BTreeMap::new();
    for line in source.lines() {
        let row: LegacyStoreRow = serde_json::from_str(&line?)?;
        let encoded = hex::decode(row.encoded).map_err(|_| malformed())?;
        let value = model(&mut codecs, &row.kind)?.decode(&encoded, &row.kind, &row.id, &row.fields)?;
        let value = project_value(value, root, fields);
        serde_json::to_writer(&mut output, &value)?;
        writeln!(output)?;
    }
    Ok(())
}

/// Share the admitted description for all rows of one kind in this transfer.
fn model<'a>(codecs: &'a mut BTreeMap<String, RowModel>, kind: &str) -> Result<&'a RowModel, GraphArtifactError> {
    if !codecs.contains_key(kind) {
        codecs.insert(kind.to_owned(), RowModel::new(kind)?);
    }
    codecs.get(kind).ok_or_else(malformed)
}

/// Refuse an inconsistent store row before presenting any of its fields.
fn malformed() -> GraphArtifactError {
    GraphArtifactError::Malformed("invalid committed codegraph row".into())
}
