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
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::crumb::{StoreProjection, StoreRecords};
use super::{Body, GraphArtifact, GraphArtifactError, project_value};

const MAX_FRAME: usize = 67_108_864;

/// The checked address schema shared with the Oven transfer reader.
struct AddressModel {
    dictionary: Arc<[Stored]>,
    identities: [[u8; 6]; 4],
}

impl AddressModel {
    /// Admit the same field identities that Oven's StoreRow derives from the contract names.
    fn new() -> Result<Self, GraphArtifactError> {
        let names = ["position", "kind", "id", "identity"];
        let types = [
            "i64",
            "string",
            "string",
            "option<tuple<string,string,string,list<string>,string,string,option<u64>,u64,u64>>",
        ];
        let identities = names.map(|name| {
            let hash = Sha256::digest(name);
            [hash[0], hash[1], hash[2], hash[3], hash[4], hash[5]]
        });
        let fields = std::array::from_fn::<_, 4, _>(|index| (&identities[index][..], names[index], types[index]));
        let metadata = super::crumb::description(b"cgaadr\0", "incan.codegraph.transfer-address/10", &fields);
        let schema = admit(metadata, false, &[], &mut Budget::new(1_048_576, 4096, 32)).map_err(|_| malformed())?;
        Ok(Self {
            dictionary: vec![schema].into(),
            identities,
        })
    }

    /// Encode the row's selectors and export ordinal under the shared address model. The identity selects the
    /// declaration it names, so an alias, whose identity is its target's, is addressed by its own ID alone.
    fn encode(&self, position: usize, wire: &Value) -> Result<Vec<u8>, GraphArtifactError> {
        let kind = wire.get("record").and_then(Value::as_str).ok_or_else(malformed)?;
        let id = wire.get("id").and_then(Value::as_str).unwrap_or_default();
        let declares =
            kind == "declaration" && wire.get("kind").and_then(Value::as_str) != Some(crate::ALIAS_DECLARATION_KIND);
        let identity = match wire.get("canonical_identity") {
            Some(identity) if declares && !identity.is_null() => Cell::Some(Box::new(canonical_identity(identity)?)),
            _ => Cell::Absent,
        };
        let values = [
            Cell::Integer(false, u128::try_from(position).map_err(|_| malformed())?),
            Cell::Text(kind.to_owned()),
            Cell::Text(id.to_owned()),
            identity,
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

/// Refuse an inconsistent store row before presenting any of its fields.
fn malformed() -> GraphArtifactError {
    GraphArtifactError::Malformed("invalid committed codegraph row".into())
}

/// Keep every canonical identity fact typed in the address, independently of public JSON key ordering.
fn canonical_identity(identity: &Value) -> Result<Cell, GraphArtifactError> {
    let string = |value: &Value, field: &str| {
        value
            .get(field)
            .and_then(Value::as_str)
            .map(|value| Cell::Text(value.to_owned()))
            .ok_or_else(malformed)
    };
    let count = |value: &Value, field: &str| {
        value
            .get(field)
            .and_then(Value::as_u64)
            .map(|value| Cell::Integer(false, u128::from(value)))
            .ok_or_else(malformed)
    };
    let origin = identity.get("origin").ok_or_else(malformed)?;
    let kind = origin.get("kind").and_then(Value::as_str).ok_or_else(malformed)?;
    let path_name = if kind == "package" { "module_path" } else { "path" };
    let path = match (kind, origin.get(path_name)) {
        ("builtin", None) => Vec::new(),
        ("module" | "rust_crate" | "package", Some(Value::Array(path))) => path
            .iter()
            .map(|value| {
                value
                    .as_str()
                    .map(|value| Cell::Text(value.to_owned()))
                    .ok_or_else(malformed)
            })
            .collect::<Result<_, _>>()?,
        _ => return Err(malformed()),
    };
    let library = if kind == "package" {
        string(origin, "library")?
    } else {
        Cell::Text(String::new())
    };
    let scope = match identity.get("scope_discriminant") {
        None | Some(Value::Null) => Cell::Absent,
        Some(_) => Cell::Some(Box::new(count(identity, "scope_discriminant")?)),
    };
    let span = identity.get("declaration_span").ok_or_else(malformed)?;
    Ok(Cell::Tuple(vec![
        string(identity, "namespace")?,
        string(origin, "kind")?,
        library,
        Cell::List(path),
        string(identity, "declaration_name")?,
        string(identity, "declaration_kind")?,
        scope,
        count(span, "start")?,
        count(span, "end")?,
    ]))
}
