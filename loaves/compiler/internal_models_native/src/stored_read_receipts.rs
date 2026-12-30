//! The persisted engine receipt boundary; worker transport receipts retain their separate wire envelope.

use crate::crumb_rows::{ModelField, model_description, operation_budget};
use crate::graph_crumb_fields::{
    KEY_TYPE, REQUEST_TYPE, decode_graph_row, items, number, read_key, read_request, request_value, text, tuple_items,
};
use crate::hex_text::hexlify;
use crate::record_scope::{
    AbsentFact, DeletedFact, PreparationEvidence, READ_SCHEMA, ReadReceipt, ReadScope, ReadWitness, RevisionEvidence,
    valid_request,
};
use internal_models_bindings::{Description, Projection, Value, crumb_message, value_hash};

/// The current persisted family is distinct from the compiler worker's completed-read wire family.
pub const STORED_RECEIPT_PREFIX: &str = "incan.engine.receipt/2\t";
const SELECTOR: &[u8] = b"readcp\x00";
const REQUEST: &[u8] = b"readrq\x00";
const REQUEST_PREFIX: &str = "incan.engine.request/1\t";

/// Match the Incan publisher's closed row by field identity, retaining each authority in the receipt itself.
fn description() -> Description {
    model_description(
        SELECTOR,
        "incan.engine.read-receipt/4",
        &[
            ModelField::new(b"budget", "response_bytes", "i64"),
            ModelField::new(b"count_", "operations", "i64"),
            ModelField::new(b"output", "output", KEY_TYPE),
            ModelField::new(b"profil", "profile", "string"),
            ModelField::new(b"rank__", "rank_certificate", "string"),
            ModelField::new(b"schema", "read_schema", "string"),
            ModelField::new(b"select", "selector_witnesses", "string"),
            ModelField::new(b"snapsh", "snapshot", "string"),
            ModelField::new(
                b"witnes",
                "witnesses",
                "list<tuple<string,binary,list<string>,list<i64>>>",
            ),
        ],
    )
}

/// Resolve a current persisted receipt using only records in its caller's leased snapshot.
/// Earlier prefixes are never selected. Missing references and malformed current rows are integrity failures.
pub fn decode_stored_receipt(
    encoded: &[u8],
    mut resolve: impl FnMut(&str) -> Result<Vec<u8>, String>,
) -> Result<ReadReceipt, String> {
    // ---- Current receipt scope and counters ----
    let fields = decode_graph_row(encoded, SELECTOR, &description(), 9)?;
    let scope = ReadScope {
        snapshot: text(&fields[7].value)?,
        profile: text(&fields[3].value)?,
    };
    let operations = number(&fields[1].value)?;
    let response_bytes = number(&fields[0].value)?;
    if text(&fields[5].value)? != READ_SCHEMA
        || scope.snapshot.is_empty()
        || scope.profile.is_empty()
        || operations < 0
        || response_bytes < 0
    {
        return Err("compiler read receipt has incomplete scope or counters".into());
    }

    // ---- Request references in the pinned snapshot ----
    let request_shape = model_description(
        REQUEST,
        "incan.engine.request/1",
        &[ModelField::new(b"reques", "request", REQUEST_TYPE)],
    );
    let witnesses = items(&fields[8].value)?
        .iter()
        .map(|witness| read_witness(witness, &scope, &request_shape, &mut resolve))
        .collect::<Result<Vec<_>, _>>()?;

    // ---- Restored receipt authority ----
    Ok(ReadReceipt {
        schema: READ_SCHEMA.to_owned(),
        scope,
        operations,
        response_bytes,
        witnesses,
        preparation: PreparationEvidence {
            output: read_key(&fields[2].value)?,
            rank_certificate: text(&fields[4].value)?,
            selector_witnesses: text(&fields[6].value)?,
        },
    })
}

/// Authenticate a complete request before restoring the witness's separately indexed evidence roles.
fn read_witness(
    value: &Value,
    scope: &ReadScope,
    shape: &Description,
    resolve: &mut impl FnMut(&str) -> Result<Vec<u8>, String>,
) -> Result<ReadWitness, String> {
    // ---- Complete authenticated request ----
    let fields = tuple_items(value, 4)?;
    let Value::Binary(identity) = &fields[1] else {
        return Err("invalid receipt request reference".into());
    };
    if identity.len() != 32 {
        return Err("invalid receipt request reference".into());
    }
    let key = format!("{REQUEST_PREFIX}{}", hexlify(identity));
    let encoded = resolve(&key)?;
    let row = decode_graph_row(&encoded, REQUEST, shape, 1)?;
    let request = read_request(&row[0].value)?;
    let hash = value_hash(
        request_value(&request),
        &Projection::Canonical,
        &mut operation_budget(0)?,
        false,
    )
    .map_err(|error| crumb_message(&error))?;
    if !valid_request(&request) || hash.digest != *identity {
        return Err("compiler receipt request differs from its content identity".into());
    }

    // ---- Canonical evidence roles ----
    let distinct = items(&fields[2])?;
    let mut evidence = Vec::new();
    let mut seen: Vec<&str> = Vec::new();
    for role in items(&fields[3])? {
        let position = usize::try_from(number(role)?).map_err(|_| "negative receipt evidence role")?;
        let value = distinct
            .get(position)
            .ok_or("receipt evidence role is outside its distinct values")?;
        let value = text(value)?;
        let canonical = match seen.iter().position(|prior| *prior == value) {
            Some(found) => found,
            None => {
                seen.push(distinct_text(distinct, position)?);
                seen.len() - 1
            }
        };
        if canonical != position {
            return Err("noncanonical receipt evidence role".into());
        }
        evidence.push(value);
    }
    if seen.len() != distinct.len() || evidence.first().is_none_or(String::is_empty) {
        return Err("compiler receipt has unused evidence or empty evidence".into());
    }

    // ---- Typed witness meaning ----
    match (text(&fields[0])?.as_str(), evidence.as_slice()) {
        ("present", [revision, semantic, selection]) => Ok(ReadWitness::Found(
            RevisionEvidence {
                scope: scope.clone(),
                request,
                revision: revision.clone(),
                semantic_digest: semantic.clone(),
            },
            selection.clone(),
        )),
        ("deleted", [revision]) => Ok(ReadWitness::Deleted(DeletedFact {
            scope: scope.clone(),
            request,
            revision: revision.clone(),
        })),
        ("absent", [exclusion]) => Ok(ReadWitness::Absent(AbsentFact {
            scope: scope.clone(),
            request,
            exclusion_digest: exclusion.clone(),
        })),
        ("members", [membership, continuation]) => Ok(ReadWitness::Members(
            scope.clone(),
            request,
            membership.clone(),
            continuation.clone(),
        )),
        _ => Err("unknown or malformed compiler read witness".into()),
    }
}

/// Borrow an evidence string from the admitted distinct-value table without copying its payload.
fn distinct_text(values: &[Value], position: usize) -> Result<&str, String> {
    match values.get(position) {
        Some(Value::Text(value)) => Ok(value),
        _ => Err("invalid receipt evidence string".into()),
    }
}

#[cfg(test)]
/// Decode bytes emitted by Oven's own publisher, including distinct and equal evidence-role variants.
pub(crate) fn verify_publisher_receipts() -> Result<(), String> {
    use crate::hex_text::unhexlify;
    use crate::read_receipts::decode_read_receipt;
    use std::collections::HashMap;

    let mut records = HashMap::new();
    for line in include_str!("../tests/fixtures/publisher_receipts.txt").lines() {
        let (key, value) = line.split_once(' ').ok_or("invalid publisher fixture line")?;
        let value = unhexlify(value)?;
        if let Some(prior) = records.get(key) {
            assert_eq!(prior, &value, "publisher emitted conflicting fixture records");
        } else {
            records.insert(key, value);
        }
    }
    let record = |key: &str| {
        records
            .get(key)
            .ok_or_else(|| format!("missing publisher fixture {key}"))
    };
    for variant in 0..2 {
        let expected = decode_read_receipt(record(&format!("wire/{variant}"))?)?;
        let encoded = record(&format!("receipt/{variant}"))?;
        let resolve = |key: &str| record(key).cloned();
        assert_eq!(decode_stored_receipt(encoded, resolve)?, expected);
        assert!(decode_stored_receipt(&encoded[..encoded.len() - 1], resolve).is_err());
        assert!(decode_stored_receipt(encoded, |_| Ok(b"malformed current request".to_vec())).is_err());
        assert!(decode_stored_receipt(encoded, |_| Err("missing current request".into())).is_err());
    }
    Ok(())
}
