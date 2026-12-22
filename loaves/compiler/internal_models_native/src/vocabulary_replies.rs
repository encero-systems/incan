//! A project's published vocabulary reply references.
//!
//! One row records one vocabulary request decision of one module, as a unit's latest successful collection selected it,
//! and names the stored reply the decision produced or reused. The rows are the only references that keep a stored
//! reply, and the project's `evidence.jsonl` is projected from them.

use crate::crumb_rows::{ModelField, decode_rows, encode_rows, model_description, required_value};
use crate::graph_crumb_fields::text;
use internal_models_bindings::{Description, RowRecord, Value};

const REPLY: &[u8] = b"vocrep\x00";

/// A reply index larger than this is refused rather than read.
const MAX_INDEX_BYTES: i64 = 67_108_864;

/// One vocabulary request decision of one module and the stored reply it references.
#[derive(Clone, PartialEq, Eq)]
pub struct VocabularyReplyRow {
    /// The kind of the unit whose collection selected the module: `program`, `library` or `test`.
    pub unit_kind: String,
    /// The unit's entry source, repository-scoped.
    pub unit_entry: String,
    /// The requesting module, repository-scoped as the evidence spells it.
    pub module: String,
    /// The providing Loaf's published name.
    pub provider: String,
    /// The vocabulary unit's identity.
    pub unit_identity: String,
    /// The host policy whose admission decision this row records.
    pub policy: String,
    /// Whether the policy admitted the vocabulary unit.
    pub admitted: bool,
    /// The authority label covering the provider.
    pub covered_by: String,
    /// The response decision: `computed`, `reused`, `denied` or `not-trusted`.
    pub response: String,
    /// The stored reply's digest, or empty when the decision produced no stored reply.
    pub reply: String,
}
crate::incan_debug::incan_debug!(VocabularyReplyRow {
    unit_kind,
    unit_entry,
    module,
    provider,
    unit_identity,
    policy,
    admitted,
    covered_by,
    response,
    reply
});

/// Declare a reply row's fields in identity order.
fn reply_description() -> Description {
    model_description(
        REPLY,
        "incan.vocabulary-replies/1",
        &[
            ModelField::new(b"admit_", "admitted", "boolean"),
            ModelField::new(b"cover_", "covered_by", "string"),
            ModelField::new(b"entry_", "unit_entry", "string"),
            ModelField::new(b"kind__", "unit_kind", "string"),
            ModelField::new(b"module", "module", "string"),
            ModelField::new(b"policy", "policy", "string"),
            ModelField::new(b"provdr", "provider", "string"),
            ModelField::new(b"reply_", "reply", "string"),
            ModelField::new(b"respns", "response", "string"),
            ModelField::new(b"unitid", "unit_identity", "string"),
        ],
    )
}

/// Encode a project's published reply rows.
pub fn encode_vocabulary_replies(rows: &[VocabularyReplyRow]) -> Result<Vec<u8>, String> {
    let records = rows
        .iter()
        .map(|row| RowRecord {
            key: REPLY.to_vec(),
            value: Value::Record(vec![
                required_value(b"admit_", Value::Boolean(row.admitted)),
                required_value(b"cover_", Value::Text(row.covered_by.clone())),
                required_value(b"entry_", Value::Text(row.unit_entry.clone())),
                required_value(b"kind__", Value::Text(row.unit_kind.clone())),
                required_value(b"module", Value::Text(row.module.clone())),
                required_value(b"policy", Value::Text(row.policy.clone())),
                required_value(b"provdr", Value::Text(row.provider.clone())),
                required_value(b"reply_", Value::Text(row.reply.clone())),
                required_value(b"respns", Value::Text(row.response.clone())),
                required_value(b"unitid", Value::Text(row.unit_identity.clone())),
            ]),
        })
        .collect();
    encode_rows(&reply_description(), records, MAX_INDEX_BYTES)
}

/// Decode a project's published reply rows, refusing any row that is not a complete reply row.
pub fn decode_vocabulary_replies(encoded: &[u8]) -> Result<Vec<VocabularyReplyRow>, String> {
    let malformed = || "malformed vocabulary reply row".to_string();
    decode_rows(encoded, &vec![reply_description()], MAX_INDEX_BYTES)?
        .into_iter()
        .map(|row| {
            let Value::Record(fields) = row.value else {
                return Err(malformed());
            };
            let [
                admitted,
                covered_by,
                unit_entry,
                unit_kind,
                module,
                policy,
                provider,
                reply,
                response,
                unit_identity,
            ] = <[_; 10]>::try_from(fields).map_err(|_| malformed())?;
            let Value::Boolean(admitted) = admitted.value else {
                return Err(malformed());
            };
            if row.key != REPLY {
                return Err(malformed());
            }
            Ok(VocabularyReplyRow {
                unit_kind: text(&unit_kind.value)?,
                unit_entry: text(&unit_entry.value)?,
                module: text(&module.value)?,
                provider: text(&provider.value)?,
                unit_identity: text(&unit_identity.value)?,
                policy: text(&policy.value)?,
                admitted,
                covered_by: text(&covered_by.value)?,
                response: text(&response.value)?,
                reply: text(&reply.value)?,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{VocabularyReplyRow, decode_vocabulary_replies, encode_vocabulary_replies};

    /// Reply rows keep every field and their order through publication.
    #[test]
    fn reply_rows_round_trip() -> Result<(), String> {
        let row = |module: &str, reply: &str, admitted: bool| VocabularyReplyRow {
            unit_kind: "program".into(),
            unit_entry: "src/main.incn".into(),
            module: module.into(),
            provider: "queries".into(),
            unit_identity: "unit".into(),
            policy: "locked-dependencies".into(),
            admitted,
            covered_by: "lock".into(),
            response: if admitted { "computed" } else { "denied" }.into(),
            reply: reply.into(),
        };
        let rows = vec![row("src/main.incn", "a1", true), row("src/other.incn", "", false)];
        assert_eq!(decode_vocabulary_replies(&encode_vocabulary_replies(&rows)?)?, rows);
        Ok(())
    }
}
