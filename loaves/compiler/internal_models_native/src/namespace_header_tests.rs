//! A namespace header carries a checked namespace record's admission facts, and nothing else.

use crate::checker_record_models::{GraphNamespaceValue, SettledCallRead};
use crate::checker_records::{
    encode_graph_namespace_value, encode_graph_namespace_with_warnings, published_namespace_body,
};
use crate::namespace_headers::{
    NamespaceHeaderValue, decode_namespace_header, decode_namespace_header_with_warnings, encode_namespace_header,
    namespace_admission_records, namespace_header_of,
};

/// A current namespace record value: two lowering witness pairs, two package roots, one settled call read, known call
/// reads and an identity proof.
fn namespace() -> GraphNamespaceValue {
    GraphNamespaceValue {
        entry_exit_status_known: true,
        invalid_exit_status: None,
        package_paths: Vec::new(),
        module: "src/domain.incn".into(),
        interface: b"interface bytes".to_vec(),
        body_ir: b"body ir bytes".to_vec(),
        lowering_inputs: vec![
            vec!["domain#decl.0..12".into(), "body:a".into()],
            vec!["domain#decl.14..30".into(), "body:b".into()],
        ],
        package_roots: vec!["pkg-a".into(), "pkg-b".into()],
        call_reads: vec![SettledCallRead {
            reader: "domain#decl.0..12".into(),
            target: "pkg.mod::f".into(),
            digest: format!("sha256:{}", "ab".repeat(32)),
        }],
        call_reads_known: true,
        identity_proof: b"proof bytes".to_vec(),
        stored_callable_evidence: Vec::new(),
    }
}

/// A namespace record's header carries its admission facts exactly and none of its interface or Body IR bytes.
#[test]
fn a_namespace_header_carries_the_records_admission_facts_without_its_payloads() -> Result<(), String> {
    use internal_models_bindings::{complete_view, mapped_bytes, view_bytes};

    let mut value = namespace();
    value.invalid_exit_status = Some(4294967296);
    let record = encode_graph_namespace_value(&value).map_err(|fault| format!("{fault:?}"))?;
    let header = namespace_header_of(&record)?.ok_or("a current namespace record has no header")?;
    let (roots, admission) = namespace_admission_records(&record)?;
    assert_eq!(roots, value.package_roots);
    let (selected_header, selected_interface) = admission.ok_or("a current namespace has no admission records")?;
    assert_eq!(selected_header, header);
    assert_eq!(selected_interface, value.interface);
    assert!(header.len() < record.len());
    for payload in [&value.interface, &value.body_ir] {
        assert!(!header.windows(payload.len()).any(|window| window == payload.as_slice()));
    }
    let expected = NamespaceHeaderValue {
        entry_exit_status_known: true,
        invalid_exit_status: value.invalid_exit_status,
        package_paths: Vec::new(),
        module: value.module.clone(),
        identity_proof: value.identity_proof.clone(),
        stored_callable_evidence: Vec::new(),
        lowering_inputs: value.lowering_inputs.clone(),
        package_roots: value.package_roots.clone(),
        call_reads: value.call_reads.clone(),
    };
    assert_eq!(decode_namespace_header(&header)?, expected);
    assert_eq!(encode_namespace_header(&expected)?, header);
    let warnings = b"positioned warnings in checker order";
    let record = encode_graph_namespace_with_warnings(&value, warnings).map_err(|fault| format!("{fault:?}"))?;
    let header = namespace_header_of(&record)?.ok_or("a namespace with warnings has no header")?;
    assert_eq!(
        decode_namespace_header_with_warnings(&header)?,
        (expected, warnings.to_vec())
    );
    value.stored_callable_evidence = b"checked stored callable guarantees".to_vec();
    let record = encode_graph_namespace_value(&value).map_err(|fault| format!("{fault:?}"))?;
    let mapped = mapped_bytes(&record).map_err(|fault| format!("{fault:?}"))?;
    let view = complete_view(&mapped).ok_or("a published namespace has no complete view")?;
    let body = published_namespace_body(&view).map_err(|fault| format!("{fault:?}"))?;
    assert_eq!(view_bytes(&body), value.body_ir);
    Ok(())
}

/// A record without the compiler's identity proof has no header, and a damaged header is refused.
#[test]
fn a_namespace_header_needs_a_proof_and_refuses_damage() -> Result<(), String> {
    let mut older = namespace();
    older.identity_proof.clear();
    let record = encode_graph_namespace_value(&older).map_err(|fault| format!("{fault:?}"))?;
    assert!(namespace_header_of(&record)?.is_none());
    let (roots, admission) = namespace_admission_records(&record)?;
    assert!(admission.is_none());
    assert_eq!(roots, older.package_roots);
    let record = encode_graph_namespace_value(&namespace()).map_err(|fault| format!("{fault:?}"))?;
    let header = namespace_header_of(&record)?.ok_or("missing header")?;
    assert!(decode_namespace_header(&header[..header.len() - 1]).is_err());
    let mut unordered = decode_namespace_header(&header)?;
    unordered.lowering_inputs.reverse();
    assert!(encode_namespace_header(&unordered).is_err());
    Ok(())
}

/// A namespace header is its own record beside the namespace frame, under the same module identity, and Oven offers
/// its frame address to a compiler request in the same bounded reference form, on a page of its own.
#[test]
fn a_namespace_header_has_its_own_key_and_reference_page() -> Result<(), String> {
    use crate::namespace_references::{
        NamespaceReference, decode_namespace_references, encode_namespace_references, namespace_header_key,
        namespace_header_reference_filename, namespace_interface_key, namespace_interface_reference_filename,
        namespace_key, namespace_reference_filename,
    };
    let header = namespace_header_key("app", "src/domain.incn");
    let frame = namespace_key("app", "src/domain.incn");
    assert_eq!(header.identity, frame.identity);
    assert_eq!(header.identity_profile, frame.identity_profile);
    assert_ne!(header.family, frame.family);
    assert_ne!(namespace_header_reference_filename(), namespace_reference_filename());
    let reference = NamespaceReference {
        key: header,
        segment: "ab".repeat(32),
        offset: 0,
        length: 4096,
        frame_digest: vec![7; 32],
        inline_value: true,
        value_digest: "cd".repeat(32),
    };
    let page = encode_namespace_references(std::slice::from_ref(&reference))
        .map_err(|detail| format!("write marked header page: {detail}"))?;
    let marked = decode_namespace_references(&page).map_err(|detail| format!("read marked header page: {detail}"))?;
    assert_eq!(marked, vec![reference.clone()]);
    let interface = NamespaceReference {
        key: namespace_interface_key("app", "src/domain.incn"),
        inline_value: false,
        ..reference
    };
    assert_ne!(
        namespace_interface_reference_filename(),
        namespace_header_reference_filename()
    );
    let page = encode_namespace_references(std::slice::from_ref(&interface))?;
    assert_eq!(decode_namespace_references(&page)?, vec![interface.clone()]);
    let legacy = released_reference_page(&interface).map_err(|detail| format!("write released page: {detail}"))?;
    let legacy = decode_namespace_references(&legacy).map_err(|detail| format!("read released page: {detail}"))?;
    assert_eq!(legacy, vec![interface.clone()]);
    let mixed = [
        interface.clone(),
        NamespaceReference {
            key: namespace_interface_key("app", "src/other.incn"),
            inline_value: true,
            ..interface
        },
    ];
    let page = encode_namespace_references(&mixed)?;
    assert_eq!(decode_namespace_references(&page)?, mixed);
    Ok(())
}

/// Encode the released page independently of the current writer to pin the six-field compatibility contract.
fn released_reference_page(reference: &crate::NamespaceReference) -> Result<Vec<u8>, String> {
    use crate::{KEY_TYPE, ModelField, encode_graph_row, integer, key_value, model_description, required_value};
    use internal_models_bindings::Value;

    let selector = b"nsrefs\x00";
    let storage = format!("list<tuple<{KEY_TYPE},string,i64,i64,binary,string>>");
    let description = model_description(
        selector,
        "incan.compiler.namespace-references/1",
        &[ModelField::new(b"frames", "frames", &storage)],
    );
    let frame = Value::Tuple(vec![
        key_value(&reference.key),
        Value::Text(reference.segment.clone()),
        integer(reference.offset),
        integer(reference.length),
        Value::Binary(reference.frame_digest.clone()),
        Value::Text(reference.value_digest.clone()),
    ]);
    encode_graph_row(
        selector,
        &description,
        vec![required_value(b"frames", Value::List(vec![frame]))],
    )
}

/// A namespace whose package roots name rows of its package path table carries the table in its record and in its
/// header, and a record of the step before it reads with none.
#[test]
fn a_namespace_and_its_header_carry_the_package_path_table() -> Result<(), String> {
    let mut value = namespace();
    let before = encode_graph_namespace_value(&value).map_err(|fault| format!("{fault:?}"))?;
    value.package_paths = vec![b"first path".to_vec(), b"second path".to_vec()];
    let record = encode_graph_namespace_value(&value).map_err(|fault| format!("{fault:?}"))?;
    assert_ne!(record, before);
    assert_eq!(
        crate::checker_records::decode_graph_namespace_value(&record).map_err(|fault| format!("{fault:?}"))?,
        value
    );
    assert!(
        crate::checker_records::decode_graph_namespace_value(&before)
            .map_err(|fault| format!("{fault:?}"))?
            .package_paths
            .is_empty()
    );
    let header = namespace_header_of(&record)?.ok_or("a current namespace record has no header")?;
    let decoded = decode_namespace_header(&header)?;
    assert_eq!(decoded.package_paths, value.package_paths);
    assert_eq!(encode_namespace_header(&decoded)?, header);
    value.package_paths = vec![Vec::new()];
    assert!(encode_graph_namespace_value(&value).is_err());
    value.package_paths = vec![b"path".to_vec()];
    value.identity_proof = Vec::new();
    assert!(encode_graph_namespace_value(&value).is_err());
    Ok(())
}
