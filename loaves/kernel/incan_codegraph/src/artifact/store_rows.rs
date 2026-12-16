//! Move checked rows across the compiler boundary without coupling a row to its neighbors' field dictionary.

use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::crumb::encode_graph_value;
use super::{GraphArtifact, GraphArtifactError, payload_codec, project_value, record_value, take_call_selection};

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
        for entry in &self.index.entries {
            let mut value = self.value(entry)?;
            let identity = (entry.kind == "declaration")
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
            let selection = take_call_selection(object, &entry.kind)?;
            let mut interned = BTreeMap::new();
            let payload = encode_graph_value(value, &mut interned)?;
            let mut fields = vec![String::new(); interned.len()];
            for (name, slot) in interned {
                let slot = usize::try_from(slot).map_err(|_| malformed())?;
                fields[slot] = name;
            }
            let encoded = payload_codec(&mut codecs, &entry.kind)?
                .write(&entry.id, payload, selection)
                .ok_or_else(malformed)?;
            let row = StoreRow {
                kind: entry.kind.clone(),
                id: entry.id.clone(),
                identity,
                fields,
                encoded: hex::encode(encoded),
            };
            serde_json::to_writer(&mut output, &row)?;
            writeln!(output)?;
        }
        Ok(())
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
        let payload = payload_codec(&mut codecs, &row.kind)?
            .read(&encoded, &row.id)
            .ok_or_else(malformed)?;
        let value = record_value(payload, &row.fields, &row.kind, &row.id)?;
        let value = project_value(value, &row.kind, root, fields);
        serde_json::to_writer(&mut output, &value)?;
        writeln!(output)?;
    }
    Ok(())
}

/// Refuse an inconsistent store row before presenting any of its fields.
fn malformed() -> GraphArtifactError {
    GraphArtifactError::Malformed("invalid committed codegraph row".into())
}
