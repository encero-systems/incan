//! Move checked rows across the compiler boundary without coupling a row to its neighbors' field dictionary.

use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::crumb::RowModel;
use super::{GraphArtifact, GraphArtifactError, project_value};

/// A checked row and the selectors Oven needs to admit it. The field table belongs to this row alone.
#[derive(Deserialize, Serialize)]
struct StoreRow {
    kind: String,
    id: String,
    identity: Option<Value>,
    fields: Vec<String>,
    encoded: String,
}

impl GraphArtifact {
    /// Send the owner's independently encoded Crumb rows and its origins to the store writer in producer order.
    pub fn write_store_rows(&self, mut output: impl Write) -> Result<(), GraphArtifactError> {
        serde_json::to_writer(&mut output, &self.origins()?)?;
        writeln!(output)?;
        let mut codecs = BTreeMap::new();
        self.visit_portable(&|_| true, &BTreeMap::new(), |mut value| {
            let kind = value
                .get("record")
                .and_then(Value::as_str)
                .ok_or_else(malformed)?
                .to_owned();
            let id = value.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
            let identity = (kind == "declaration")
                .then(|| {
                    value
                        .get("canonical_identity")
                        .filter(|identity| !identity.is_null())
                        .cloned()
                })
                .flatten();
            let object = value.as_object_mut().ok_or_else(malformed)?;
            object.remove("record");
            object.remove("id");
            let (fields, encoded) = model(&mut codecs, &kind)?.encode(&id, value)?;
            let row = StoreRow {
                kind,
                id,
                identity,
                fields,
                encoded: hex::encode(encoded),
            };
            serde_json::to_writer(&mut output, &row)?;
            writeln!(output)?;
            Ok(())
        })
    }
}

/// Project the rows Oven selected from one committed snapshot, validating each row before restoring source paths.
pub fn project_store_rows(
    source: impl BufRead,
    root: &Path,
    fields: &BTreeMap<String, Vec<String>>,
    mut output: impl Write,
) -> Result<(), GraphArtifactError> {
    let mut codecs = BTreeMap::new();
    for line in source.lines() {
        let row: StoreRow = serde_json::from_str(&line?)?;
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
