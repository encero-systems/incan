//! Receipt fields shared by the library archive producer, archive admission and Oven.

use std::{fs::File, io::Read, path::Path};

use internal_models_bindings::{RowRecord, Value, binary_message, read_field_at, row_key};

use crate::crumb_rows::{ModelField, decode_rows, encode_rows, model_description, operation_budget, required_value};
use crate::graph_crumb_fields::admit_graph_row;

const SELECTOR: &[u8] = b"libarc\0";
/// The required receipt contract; publication keys bind this beside their record layout.
pub const ARCHIVE_RECEIPT_MODEL: &str = "compiler.library.archive-receipt/3";
/// The maximum encoded receipt size, shared by bounded freshness reads and the codec.
pub const MAX_RECEIPT_BYTES: i64 = 16 * 1024;
const MANIFEST: &[u8] = b"manife";
const SEMANTIC: &[u8] = b"semant";
const CODEGEN: &[u8] = b"codege";
const FIELDS: [(&[u8], &str); 7] = [
    (CODEGEN, "codegen_facts"),
    (b"conten", "record_content"),
    (b"direct", "record_directory"),
    (MANIFEST, "manifest_digest"),
    (b"payloa", "record_set_payload"),
    (SEMANTIC, "semantic_facts"),
    (b"sigloc", "signature_atlas"),
];

/// The publication envelope, physical archive and logical compiler records each have their own digest.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FactSetReceipt {
    /// Digest of the library publication envelope that selected this archive.
    pub manifest_digest: String,
    /// Digest of the complete physical archive.
    pub record_set_payload: String,
    /// Digest of the physical directory used to admit individual archive ranges.
    pub record_directory: String,
    /// Full compiler record content identity, including documentation.
    pub record_content: String,
    /// Compilation meaning of the published records.
    pub semantic_facts: String,
    /// Stable bodies the consumer compiles, independently of checking facts and archive positions.
    pub codegen_facts: String,
    /// Relative shared signature transport selected by a packed archive, or empty for inline cells.
    pub signature_atlas: String,
}

impl FactSetReceipt {
    /// Store the exact publication and archive evidence as independent required Crumb fields.
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        let values = [
            &self.codegen_facts,
            &self.record_content,
            &self.record_directory,
            &self.manifest_digest,
            &self.record_set_payload,
            &self.semantic_facts,
            &self.signature_atlas,
        ];
        let fields = FIELDS
            .iter()
            .zip(values)
            .map(|((identity, _), value)| required_value(identity, Value::Text(value.clone())))
            .collect();
        encode_rows(
            &description(),
            vec![RowRecord {
                key: SELECTOR.to_vec(),
                value: Value::Record(fields),
            }],
            MAX_RECEIPT_BYTES,
        )
    }

    /// Decode only the current typed receipt. Freshness callers treat a refused decode as absent evidence.
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        if i64::try_from(bytes.len()).map_or(true, |length| length > MAX_RECEIPT_BYTES) {
            return Err("library archive receipt exceeds its byte limit".into());
        }
        let mut rows = decode_rows(bytes, &vec![description()], MAX_RECEIPT_BYTES)?;
        let Some(row) = rows.pop().filter(|row| row.key == SELECTOR && rows.is_empty()) else {
            return Err("expected one library archive receipt".into());
        };
        let Value::Record(fields) = row.value else {
            return Err("expected library archive receipt fields".into());
        };
        if fields.len() != FIELDS.len() {
            return Err("wrong number of library archive receipt fields".into());
        }
        let values = fields
            .into_iter()
            .zip(FIELDS)
            .map(|(field, (identity, name))| match field.value {
                Value::Text(value) if field.identity == identity => Ok(value),
                _ => Err(format!("invalid library archive receipt field `{name}`")),
            })
            .collect::<Result<Vec<_>, _>>()?;
        let [
            codegen_facts,
            record_content,
            record_directory,
            manifest_digest,
            record_set_payload,
            semantic_facts,
            signature_atlas,
        ] = <[String; 7]>::try_from(values).map_err(|_| "incomplete library archive receipt")?;
        Ok(Self {
            manifest_digest,
            record_set_payload,
            record_directory,
            record_content,
            semantic_facts,
            codegen_facts,
            signature_atlas,
        })
    }

    /// Read at most one bounded receipt from the admitted publication's companion path.
    pub(super) fn read_path(path: &Path) -> Result<Self, String> {
        Self::decode(&read_receipt_bytes(path)?)
    }
}

/// Return Oven's semantic evidence only for the exact manifest payload it admitted.
pub fn published_archive_semantic_facts(path: &str, manifest_digest: &str) -> Result<Option<String>, String> {
    let path = Path::new(path);
    read_receipt_bytes(path)
        .and_then(|bytes| select_fact(&bytes, manifest_digest, SEMANTIC))
        .map_err(|reason| format!("{}: {reason}", path.display()))
}

/// Open the same bounded companion archive receipt for full or selective admission.
fn read_receipt_bytes(path: &Path) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let limit = u64::try_from(MAX_RECEIPT_BYTES).map_err(|error| error.to_string())?;
    File::open(path)
        .and_then(|file| file.take(limit + 1).read_to_end(&mut bytes))
        .map_err(|error| error.to_string())?;
    Ok(bytes)
}

/// Select the body evidence only from the required current receipt bound to this manifest.
pub fn published_archive_codegen_facts(path: &str, manifest_digest: &str) -> Result<Option<String>, String> {
    read_receipt_bytes(Path::new(path))
        .and_then(|bytes| select_fact(&bytes, manifest_digest, CODEGEN))
        .map_err(|reason| format!("{path}: {reason}"))
}

/// Bind the manifest before materializing the selected evidence, without decoding other receipt fields.
fn select_fact(bytes: &[u8], manifest_digest: &str, selected: &[u8]) -> Result<Option<String>, String> {
    let mut budget = operation_budget(MAX_RECEIPT_BYTES * 4)?;
    let Ok(rows) = admit_graph_row(bytes, &description(), &mut budget, MAX_RECEIPT_BYTES) else {
        // An unknown receipt is absent evidence. The producer must publish the current contract.
        return Ok(None);
    };
    if row_key(&rows, 0) != SELECTOR {
        return Err("unexpected library archive receipt selector".into());
    }
    let mut field = |identity: &[u8]| {
        let value = read_field_at(&rows, 0, &identity.to_vec(), &mut budget).map_err(|error| binary_message(&error))?;
        match value {
            Value::Text(value) => Ok(value),
            _ => Err("invalid library archive receipt digest field".to_owned()),
        }
    };
    if field(MANIFEST)? != manifest_digest {
        return Ok(None);
    }
    field(selected).map(Some)
}

/// Describe the named fields in canonical identity order for both writer and reader.
fn description() -> internal_models_bindings::Description {
    let fields = FIELDS.map(|(identity, name)| ModelField::new(identity, name, "string"));
    model_description(SELECTOR, ARCHIVE_RECEIPT_MODEL, &fields)
}

#[cfg(test)]
#[path = "library_fact_archive_receipt_tests.rs"]
mod tests;
