//! The records that carry one entry per body, member or call of a module accept any number of entries: the size of a
//! module is bounded by the bytes and work allowance of a record, never by a count of its declarations.

use crate::checker_records::{decode_graph_namespace_value, encode_graph_namespace_value};
use crate::compiled_body_rows::{CompiledBodyOutput, decode_compiled_body_row, encode_compiled_body_rows};
use crate::namespace_headers::{decode_namespace_header, namespace_header_of};
use crate::{CompiledBodyOutputs, CompiledNamespaceValue};
use crate::{GraphNamespaceValue, SettledCallContract, SettledCallRead};

/// The counts each test runs at: one past the count refused before, and two larger modules.
const COUNTS: [usize; 3] = [4_097, 5_000, 20_000];

/// One lowering witness pair per body, in owner order.
fn lowering_inputs(count: usize) -> Vec<Vec<String>> {
    (0..count)
        .map(|index| vec![format!("main#decl.{index:06}"), format!("body:{index:06}")])
        .collect()
}

/// One member witness triple per member, in symbol order.
fn member_witnesses(count: usize) -> Vec<Vec<String>> {
    (0..count)
        .map(|index| {
            vec![
                format!("m{index:06}"),
                format!("main#decl.{index:06}"),
                format!("w{index:06}"),
            ]
        })
        .collect()
}

/// One settled call contract per call target, in target order.
fn call_contracts(count: usize) -> Vec<SettledCallContract> {
    (0..count)
        .map(|index| SettledCallContract {
            target: format!("pkg.mod::f{index:06}"),
            digest: format!("sha256:{}", "ab".repeat(32)),
            reader: format!("main#decl.{index:06}"),
            owner: String::new(),
        })
        .collect()
}

/// A compiled namespace as the driver hands it to Oven, with `count` bodies, members and calls.
fn compiled(count: usize) -> CompiledNamespaceValue {
    CompiledNamespaceValue {
        module: "main".into(),
        interface: vec![1],
        body_ir: vec![2],
        dependencies: vec![],
        lowering_inputs: lowering_inputs(count),
        package_roots: vec![],
        call_reads: vec![],
        semantic_interface: vec![3; 32],
        member_witnesses: member_witnesses(count),
        call_contracts: Some(call_contracts(count)),
        identity_proof: b"proof".to_vec(),
        published_record: vec![],
    }
}

/// Encode one namespace as its own transport row and decode it again.
fn round_trip(namespace: CompiledNamespaceValue) -> Result<CompiledBodyOutput, String> {
    let outputs = CompiledBodyOutputs {
        namespaces: vec![namespace],
        values: vec![],
        fallbacks: vec![],
    };
    let rows = encode_compiled_body_rows(&outputs).map_err(|fault| format!("{fault:?}"))?;
    let [row] = rows.as_slice() else {
        return Err("one namespace is one transport row".into());
    };
    decode_compiled_body_row(row).map_err(|fault| format!("{fault:?}"))
}

#[test]
fn a_compiled_namespace_of_any_size_crosses_the_driver_to_oven_transport() -> Result<(), String> {
    for count in COUNTS {
        let namespace = compiled(count);
        assert_eq!(round_trip(namespace.clone())?, CompiledBodyOutput::Namespace(namespace));
    }
    Ok(())
}

#[test]
fn a_published_namespace_of_any_size_crosses_the_driver_to_oven_transport() -> Result<(), String> {
    for count in COUNTS {
        let namespace = CompiledNamespaceValue {
            interface: vec![],
            body_ir: vec![],
            lowering_inputs: vec![],
            identity_proof: vec![],
            published_record: b"published record".to_vec(),
            ..compiled(count)
        };
        assert_eq!(round_trip(namespace.clone())?, CompiledBodyOutput::Namespace(namespace));
    }
    Ok(())
}

#[test]
fn a_checked_namespace_record_and_its_header_hold_every_lowering_witness() -> Result<(), String> {
    for count in COUNTS {
        let value = GraphNamespaceValue {
            entry_exit_status_known: true,
            invalid_exit_status: None,
            package_paths: Vec::new(),
            module: "src/main.incn".into(),
            interface: b"interface bytes".to_vec(),
            body_ir: b"body ir bytes".to_vec(),
            lowering_inputs: lowering_inputs(count),
            package_roots: vec![],
            call_reads: vec![SettledCallRead {
                reader: "main#decl.000000".into(),
                target: "pkg.mod::f".into(),
                digest: format!("sha256:{}", "ab".repeat(32)),
            }],
            call_reads_known: true,
            identity_proof: b"proof bytes".to_vec(),
            stored_callable_evidence: Vec::new(),
        };
        let record = encode_graph_namespace_value(&value).map_err(|fault| format!("{fault:?}"))?;
        assert_eq!(
            decode_graph_namespace_value(&record).map_err(|fault| format!("{fault:?}"))?,
            value
        );
        let header = namespace_header_of(&record)?.ok_or("a namespace with a proof has a header")?;
        assert_eq!(decode_namespace_header(&header)?.lowering_inputs, value.lowering_inputs);
    }
    Ok(())
}
