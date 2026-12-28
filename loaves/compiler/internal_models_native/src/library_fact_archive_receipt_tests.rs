//! The required code-generation receipt field is distinct from checking meaning and bound to its manifest.

use super::{CODEGEN, FIELDS, FactSetReceipt, MAX_RECEIPT_BYTES, SELECTOR, SEMANTIC, select_fact};
use crate::crumb_rows::{ModelField, encode_rows, model_description, required_value};
use internal_models_bindings::{RowRecord, Value};

/// The current receipt round-trips both facts; missing body evidence and another manifest cannot authorize native
/// reuse.
#[test]
fn codegen_evidence_is_required_and_manifest_bound() -> Result<(), String> {
    let receipt = FactSetReceipt {
        manifest_digest: "manifest".into(),
        record_set_payload: "payload".into(),
        record_directory: "directory".into(),
        record_content: "content".into(),
        semantic_facts: "checking".into(),
        codegen_facts: "bodies".into(),
        signature_atlas: String::new(),
    };
    let bytes = receipt.encode()?;
    assert_eq!(FactSetReceipt::decode(&bytes)?, receipt);
    assert_eq!(select_fact(&bytes, "manifest", CODEGEN)?, Some("bodies".into()));
    assert_eq!(select_fact(&bytes, "manifest", SEMANTIC)?, Some("checking".into()));
    assert_eq!(select_fact(&bytes, "another", CODEGEN)?, None);

    let predecessor = FIELDS
        .iter()
        .filter(|(key, _)| *key != CODEGEN)
        .copied()
        .collect::<Vec<_>>();
    let fields = predecessor
        .iter()
        .map(|(key, name)| ModelField::new(key, name, "string"))
        .collect::<Vec<_>>();
    let model = model_description(SELECTOR, "compiler.library.archive-receipt/2", &fields);
    let value = Value::Record(
        predecessor
            .into_iter()
            .map(|(key, _)| required_value(key, Value::Text("manifest".into())))
            .collect(),
    );
    let old = encode_rows(
        &model,
        vec![RowRecord {
            key: SELECTOR.to_vec(),
            value,
        }],
        MAX_RECEIPT_BYTES,
    )?;
    assert!(FactSetReceipt::decode(&old).is_err());
    assert_eq!(select_fact(&old, "manifest", CODEGEN)?, None);
    assert_eq!(select_fact(b"unknown receipt", "manifest", SEMANTIC)?, None);
    let fields = FIELDS.map(|(key, name)| ModelField::new(key, name, "string"));
    let future = model_description(SELECTOR, "compiler.library.archive-receipt/999", &fields);
    let future = encode_rows(
        &future,
        vec![RowRecord {
            key: SELECTOR.to_vec(),
            value: Value::Record(
                FIELDS
                    .iter()
                    .map(|(key, _)| required_value(key, Value::Text("manifest".into())))
                    .collect(),
            ),
        }],
        MAX_RECEIPT_BYTES,
    )?;
    assert!(FactSetReceipt::decode(&future).is_err());
    assert_eq!(select_fact(&future, "manifest", SEMANTIC)?, None);
    use crate::native_body_reads::{NativeBodyRead, NativeBodyReads};
    let certificate = NativeBodyReads {
        base: "base".into(),
        reads: vec![NativeBodyRead {
            library: "supplier".into(),
            kind: "function".into(),
            identity: "declaration".into(),
            selector: "binding".into(),
            digest: "ab".repeat(32),
        }],
    };
    assert_eq!(NativeBodyReads::decode(&certificate.encode()?)?, certificate);
    assert!(NativeBodyReads::decode(b"unknown certificate").is_err());
    let mut duplicate = certificate.clone();
    duplicate.reads.push(certificate.reads[0].clone());
    assert!(NativeBodyReads::decode(&duplicate.encode()?).is_err());
    Ok(())
}
