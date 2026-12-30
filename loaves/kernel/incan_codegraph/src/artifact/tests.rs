//! Graph artifact layout tests: every record kind round-trips through its typed columns, point reads and identity
//! lookups agree with scans, and the origins row stays readable on its own.

use super::{GraphArtifact, GraphArtifactError, encode_graph, reencode_graph, write_owned_graph};
use crate::{CODEGRAPH_SCHEMA_VERSION, CodegraphRecord};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;

/// One source span at a Loaf-relative file.
fn span(file: &str, start: u64) -> Value {
    json!({
        "file": file, "start": start, "end": start + 4,
        "start_line": 1, "start_column": start + 1, "end_line": 1, "end_column": start + 5
    })
}

/// A package origin shared by the graph fixture identities.
fn package(library: &str, module: &str) -> Value {
    json!({"kind": "package", "library": library, "module_path": [module]})
}

/// A span-carrying function identity independent of its public spelling.
fn canonical(origin: Value, name: &str) -> Value {
    json!({
        "namespace": "value",
        "origin": origin,
        "declaration_name": name,
        "declaration_kind": "function",
        "scope_discriminant": null,
        "declaration_span": {"start": 0, "end": 1}
    })
}

/// An edit-stable function identity used for portable declaration IDs.
fn stable(origin: Value, name: &str) -> Value {
    json!({
        "namespace": "value",
        "origin": origin,
        "declaration_name": name,
        "declaration_kind": "function",
        "location": {"kind": "module_level"}
    })
}

/// A minimal strict Incan graph header.
fn header() -> Value {
    json!({
        "record": "header",
        "schema_version": CODEGRAPH_SCHEMA_VERSION,
        "compiler_version": "test",
        "mode": "strict",
        "root_path": "src/main.incn",
        "languages": ["incan"],
        "package": null,
        "semantic_contexts": [],
        "degraded": false
    })
}

/// A header, then a reference, a call and an import whose identities and bindings name package, module and Rust
/// origins, one package twice, and an export naming a package no reference, call or import names.
fn origin_records() -> Result<Vec<CodegraphRecord>, serde_json::Error> {
    let rust_crate = json!({"kind": "rust_crate", "path": ["serde_json"]});
    let values = [
        header(),
        json!({
            "record": "reference", "id": "reference:1", "language": "incan", "module_id": "module:main",
            "name": "first", "kind": "identifier",
            "canonical_identity": canonical(package("lib_a", "m"), "first"),
            "stable_identity": stable(package("lib_b", "n"), "first"),
            "provenance": "checked", "degraded": false
        }),
        json!({
            "record": "call", "id": "call:1", "language": "incan", "module_id": "module:main",
            "callee": "second", "kind": "function", "argument_count": 0, "type_argument_count": 0,
            "canonical_identity": canonical(json!({"kind": "module", "path": ["main"]}), "second"),
            "stable_identity": stable(package("lib_c", "p"), "second"),
            "provenance": "checked", "degraded": false
        }),
        json!({
            "record": "import", "id": "import:1", "language": "incan", "module_id": "module:main",
            "kind": "from", "path": "lib_a.m", "items": ["first", "native", "third"],
            "bindings": [
                {"local_name": "first", "canonical_identity": canonical(package("lib_a", "m"), "first")},
                {"local_name": "native", "canonical_identity": canonical(rust_crate, "native")},
                {"local_name": "third", "stable_identity": stable(package("lib_d", "q"), "third")}
            ],
            "visibility": "private", "provenance": "checked", "degraded": false
        }),
        json!({
            "record": "export", "id": "export:1", "language": "incan", "module_id": "module:main",
            "name": "exported", "kind": "declaration", "source_id": "call:1",
            "canonical_identity": canonical(package("lib_z", "z"), "exported"),
            "provenance": "checked", "degraded": false
        }),
    ];
    values.into_iter().map(serde_json::from_value).collect()
}

/// The graph header of a mixed-language project with a resolved standard Loaf.
fn complete_header() -> Value {
    json!({
        "record": "header", "schema_version": CODEGRAPH_SCHEMA_VERSION, "compiler_version": "0.6.0",
        "mode": "allow_errors", "root_path": ".", "languages": ["incan", "rust"],
        "package": {"name": "demo", "version": "1.0.0", "root_path": "."},
        "semantic_contexts": [{"project_root": ".", "loaves": [
            {"key": "std", "name": "std", "version": "0.6.0", "digest": "sha256:00", "standard": true}
        ]}],
        "degraded": true
    })
}

/// One record of every kind, with every optional field present somewhere, nested stable owners, embedded digests in
/// identities, an owner-typed registry and checked C binding values.
fn every_kind() -> Result<Vec<CodegraphRecord>, serde_json::Error> {
    let digest = "0123456789abcdef".repeat(4);
    let module = format!("module:rust:demo:{digest}");
    let nested = json!({
        "namespace": "value",
        "origin": {"kind": "rust_crate", "path": ["demo", "inner"]},
        "declaration_name": "field",
        "declaration_kind": "field",
        "location": {
            "kind": "nested",
            "owner": stable(json!({"kind": "rust_crate", "path": ["demo"]}), "Owner"),
            "binding_ordinal": 2
        },
        "signature": "demo::Owner::field"
    });
    let c_type = json!({"kind": "pointer", "mutable": true, "pointee": {"kind": "scalar", "spelling": "c.i32"}});
    let values = [
        complete_header(),
        json!({"record": "file", "id": format!("graph:{digest}"), "language": "rust", "path": "src/lib.rs",
            "size_bytes": 12345, "provenance": "source", "degraded": false}),
        json!({"record": "namespace", "id": "namespace:demo", "language": "incan", "namespace_path": ["demo"],
            "name": "demo", "provenance": "checked", "degraded": false}),
        json!({"record": "module", "id": module, "language": "rust", "file_id": format!("graph:{digest}"),
            "module_path": ["demo"], "namespace_path": [], "internal": true, "name": "demo",
            "span": span("src/lib.rs", 0), "provenance": "checked", "degraded": false}),
        json!({"record": "module", "id": "module:empty", "language": "incan", "file_id": "file:empty",
            "module_path": [], "namespace_path": [], "internal": false, "name": "empty",
            "span": null, "provenance": "syntax", "degraded": true}),
        json!({"record": "declaration", "id": format!("rust:demo::Owner:{digest}"), "language": "rust",
            "module_id": module, "kind": "struct", "name": "Owner", "visibility": "public",
            "type_params": ["T"], "signature": "struct Owner<T>",
            "canonical_identity": canonical(package("demo", "demo"), "Owner"),
            "stable_identity": nested, "semantic_digest": digest, "doc_digest": format!("sha256:{digest}"),
            "span": span("src/lib.rs", 10), "provenance": "checked", "degraded": false}),
        json!({"record": "declaration", "id": "decl:plain", "language": "incan", "module_id": "module:empty",
            "kind": "function", "name": "plain", "visibility": "private", "type_params": [], "signature": null,
            "canonical_identity": null, "span": null, "provenance": "syntax", "degraded": true}),
        json!({"record": "import", "id": "import:demo", "language": "incan", "module_id": "module:empty",
            "kind": "module", "path": "demo", "items": [], "bindings": [], "alias": "d", "visibility": "public",
            "span": span("src/main.incn", 3), "provenance": "checked", "degraded": false}),
        json!({"record": "export", "id": "export:demo", "language": "incan", "module_id": "module:empty",
            "name": "Owner", "kind": "declaration", "source_id": format!("rust:demo::Owner:{digest}"),
            "canonical_identity": null, "stable_identity": stable(package("demo", "demo"), "Owner"),
            "span": null, "provenance": "checked", "degraded": false}),
        json!({"record": "reference", "id": format!("reference:{digest}:0"), "language": "rust",
            "module_id": module, "owner_id": null, "name": "Owner", "kind": "type",
            "target_id": format!("rust:demo::Owner:{digest}"),
            "canonical_identity": {
                "namespace": "type", "origin": {"kind": "builtin"}, "declaration_name": "Owner",
                "declaration_kind": "struct", "scope_discriminant": 7, "declaration_span": {"start": 3, "end": 9}
            },
            "canonical_owner": canonical(package("demo", "demo"), "Owner"),
            "stable_identity": stable(json!({"kind": "module", "path": ["main"]}), "Owner"),
            "span": span("src/lib.rs", 20), "provenance": "checked", "degraded": false}),
        json!({"record": "call", "id": "call:demo", "language": "incan", "module_id": "module:empty",
            "owner_id": "decl:plain", "callee": "plain", "kind": "function", "argument_count": 3,
            "type_argument_count": 1, "target_id": null, "canonical_identity": null,
            "span": span("src/main.incn", 30), "provenance": "checked", "degraded": false}),
        json!({"record": "containment", "id": "contains:1", "language": "incan", "parent_id": "module:empty",
            "child_id": "decl:plain", "kind": "declares", "span": null, "provenance": "syntax", "degraded": false}),
        json!({"record": "diagnostic", "id": "diagnostic:1", "language": "incan", "code": "INCAN-T0001",
            "severity": "error", "phase": "typecheck", "origin": "checker", "message": "mismatch",
            "primary_span": span("src/main.incn", 40), "notes": ["note"], "hints": [], "expected": "int",
            "related_spans": [{"span": span("src/main.incn", 50), "label": "here"}],
            "related_declarations": [{"identity": canonical(package("demo", "demo"), "Owner"), "label": "decl"}],
            "explain": "incan explain INCAN-T0001", "provenance": "diagnostic", "degraded": true}),
        json!({"record": "registry", "id": "registry:1", "language": "incan", "module_id": "module:empty",
            "registry_identity": "demo.Features", "registry_public": true,
            "key": {"kind": "float", "value": "1.5"},
            "descriptor": {"kind": "model", "value": {"name": "Spec", "fields": [
                {"name": "value", "value": {"kind": "none", "value": null}}
            ]}},
            "subject_kind": "function", "subject_identity": "demo.plain",
            "registration_span": span("src/main.incn", 60), "subject_span": span("src/main.incn", 70),
            "provenance": "checked",
            "reexport_paths": [{"path": ["demo", "plain"], "span": span("src/main.incn", 80)}],
            "degraded": false}),
        json!({"record": "c_binding", "id": "c_binding:1", "language": "incan", "module_id": "module:empty",
            "declaration_id": "decl:plain", "name": "libc", "binding_identity": "demo.libc", "header": "stdio.h",
            "system_library": "c", "link_capability": "system_library",
            "resources": [{"name": "File", "native": "FILE", "release": "fclose"}],
            "symbols": [{"name": "fread", "native": "fread",
                "parameters": [{"name": "buffer", "type": c_type}],
                "return_type": {"kind": "void"},
                "buffers": [{"pointer_parameter": "buffer", "length_parameter": "length", "element": "c.u8"}],
                "outcomes": [{"result": "Read.Ok", "initializes": ["buffer"], "updates": [], "invalidates": []}]}],
            "enums": [{"name": "Mode", "carrier": "c.i32", "variants": [{"name": "Read", "native": "READ"}]}],
            "structs": [{"name": "Pair", "native": "struct pair", "fields": [{"name": "left", "type": {"kind": "scalar", "spelling": "c.i32"}}]}],
            "span": span("src/main.incn", 90), "provenance": "checked", "degraded": false}),
        json!({"record": "c_binding_call", "id": "c_call:1", "language": "incan", "module_id": "module:empty",
            "call_id": "call:demo", "binding_id": "c_binding:1", "binding_identity": "demo.libc",
            "owner_declaration_id": "decl:plain", "owner_visibility": "private", "binding": "libc", "symbol": "fread",
            "unsafe_acknowledged": true, "span": span("src/main.incn", 100), "provenance": "checked", "degraded": false}),
        json!({"record": "c_binding_facade", "id": "facade:1", "language": "incan", "module_id": "module:empty",
            "facade_declaration_id": "decl:plain", "bridge_declaration_id": "decl:plain", "call_id": null,
            "raw_call_ids": ["c_call:1"], "span": span("src/main.incn", 110), "provenance": "checked", "degraded": false}),
        json!({"record": "capability", "id": "capability:1", "language": "incan", "module_id": "module:empty",
            "capability_identity": canonical(package("demo", "demo"), "Net"), "name": "Net", "public": true,
            "description": "network", "scope": [{"name": "host", "ty": "str"}],
            "requires": [canonical(package("std", "net"), "Dns")], "span": span("src/main.incn", 120),
            "provenance": "checked", "degraded": false}),
        json!({"record": "capability", "id": "capability:2", "language": "incan", "module_id": "module:empty",
            "capability_identity": canonical(package("demo", "demo"), "Fs"), "name": "Fs", "public": false,
            "provenance": "checked", "degraded": false}),
    ];
    let mut records: Vec<CodegraphRecord> = values
        .into_iter()
        .map(serde_json::from_value)
        .collect::<Result<_, _>>()?;
    for record in &mut records {
        if let CodegraphRecord::Registry(registry) = record {
            registry.owner_types = Some(registry_types("i64"));
        }
    }
    Ok(records)
}

/// Build the registry fixture's declared owner shape independently of its projected None.
fn registry_types(inner: &str) -> std::sync::Arc<incan_semantics_core::registry_value_types::RegistryValueTypes> {
    use incan_semantics_core::registry_value_types::{
        RegistryValueField, RegistryValueType as Type, RegistryValueTypes,
    };
    std::sync::Arc::new(RegistryValueTypes {
        key: Type::Float("fp64".into()),
        descriptor: Type::Model(
            "provider.Spec".into(),
            vec![RegistryValueField {
                identity: b"fldval".to_vec(),
                name: "value".into(),
                ty: Type::Option(Box::new(Type::Integer(inner.into()))),
            }],
        ),
    })
}

/// The wire values a reader must restore for `records` encoded at `.`.
fn expected(records: &[CodegraphRecord]) -> Result<Vec<Value>, serde_json::Error> {
    let mut values = records
        .iter()
        .map(serde_json::to_value)
        .collect::<Result<Vec<_>, _>>()?;
    for value in &mut values {
        super::paths::restore(value, Path::new("."));
    }
    Ok(values)
}

/// Match full, point and field-selected results across the two layout-9 carriers.
#[test]
fn every_record_kind_round_trips_through_its_typed_columns() -> Result<(), Box<dyn std::error::Error>> {
    let mut records = every_kind()?;
    // An alias precedes its original in export order but keeps that original's callable identity in its payload.
    let original = records
        .iter()
        .find_map(|record| match record {
            CodegraphRecord::Declaration(declaration) if declaration.canonical_identity.is_some() => Some(declaration),
            _ => None,
        })
        .ok_or("no checked declaration to alias")?;
    let mut alias = original.clone();
    alias.id = "decl:alias".into();
    alias.kind = "alias".into();
    alias.name = "public_owner".into();
    records.insert(1, CodegraphRecord::Declaration(alias));
    let encoded = encode_graph(&records, Path::new("."))?;
    let graph = GraphArtifact::decode(&encoded)?;
    let expected = expected(&records)?;
    assert_eq!(graph.records(Path::new("."), "")?, expected);
    for record in &expected {
        let Some(id) = record.get("id").and_then(Value::as_str) else {
            continue;
        };
        assert_eq!(graph.find(Path::new("."), id)?, vec![record.clone()], "{id}");
    }
    assert!(graph.find(Path::new("."), "missing")?.is_empty());
    check_alias_transfer_selector(&graph)?;
    let (origins, rows) = transferred_rows(&graph)?;
    let (origins_value, extent, version) = super::decode_origins(&origins)?;
    assert_eq!(extent, origins.len());
    assert_eq!(version, super::GRAPH_ARTIFACT_VERSION);
    assert_eq!(super::origin_values(&origins_value), graph.origins()?);

    assert_eq!(rows.len(), expected.len());
    let transfer = framed_rows(&rows)?;
    let mut projected = Vec::new();
    super::project_store_rows(transfer.as_slice(), Path::new("."), &Default::default(), &mut projected)?;
    assert_eq!(json_lines(&projected)?, expected);
    let selected = BTreeMap::from([("declaration".to_owned(), vec!["record".to_owned(), "name".to_owned()])]);
    let projection = super::encode_graph_projection(&selected)?;
    assert_eq!(super::decode_graph_projection(&projection)?, selected);
    assert!(super::decode_graph_projection(&projection[..projection.len() - 1]).is_err());
    let mut trailing = projection;
    trailing.push(0);
    assert!(super::decode_graph_projection(&trailing).is_err());
    let replies = vec![
        super::GraphOriginReply {
            graph: "selected graph".into(),
            incompatible_version: None,
            origins: vec![("std.primitives".into(), vec!["path with spaces".into()])],
        },
        super::GraphOriginReply {
            graph: "older graph".into(),
            incompatible_version: Some(7),
            origins: vec![],
        },
    ];
    let batch = super::encode_graph_origins(replies)?;
    let decoded = super::decode_graph_origins(&batch)?;
    assert_eq!(decoded.len(), 2);
    assert_eq!(decoded[0].graph, "selected graph");
    assert_eq!(decoded[0].incompatible_version, None);
    assert_eq!(
        decoded[0].origins,
        vec![("std.primitives".into(), vec!["path with spaces".into()])]
    );
    assert_eq!(decoded[1].graph, "older graph");
    assert_eq!(decoded[1].incompatible_version, Some(7));
    assert!(decoded[1].origins.is_empty());
    assert!(super::decode_graph_origins(&batch[..batch.len() - 1]).is_err());
    assert!(super::decode_graph_projection(&batch).is_err());
    assert!(
        super::encode_graph_origins(vec![super::GraphOriginReply {
            graph: "contradictory".into(),
            incompatible_version: Some(7),
            origins: vec![("provider".into(), vec![])],
        }])
        .is_err()
    );
    projected.clear();
    super::project_store_rows(transfer.as_slice(), Path::new("."), &selected, &mut projected)?;
    assert_eq!(
        json_lines(&projected)?,
        graph.projected_records(Path::new("."), "", &selected)?
    );

    // One inserted file moves every following address without changing its stored semantic bytes.
    let mut file = records
        .iter()
        .find_map(|record| match record {
            CodegraphRecord::File(file) => Some(file.clone()),
            _ => None,
        })
        .ok_or("no file record to extend")?;
    file.id = "file:added.incn".into();
    file.path = "added.incn".into();
    records.insert(1, CodegraphRecord::File(file));
    let edited = GraphArtifact::open(encode_graph(&records, Path::new("."))?)?;
    let (_, moved) = transferred_rows(&edited)?;
    assert_eq!(moved[0], rows[0]);
    assert_eq!(moved[2..], rows[1..]);
    Ok(())
}

/// Alias payloads retain canonical provenance, while only defining declarations supply canonical index entries.
fn check_alias_transfer_selector(graph: &GraphArtifact) -> Result<(), Box<dyn std::error::Error>> {
    use incan_crumb_codec::crumb::{
        columns::Budget,
        hash::Value as Cell,
        rows::{ReadInputs, read_rows},
    };
    use sha2::{Digest, Sha256};

    let alias_id = graph
        .records(Path::new("."), "declaration")?
        .into_iter()
        .find(|row| row["kind"] == "alias")
        .and_then(|row| row["id"].as_str().map(str::to_owned))
        .ok_or("missing public alias")?;
    let names = ["position", "kind", "id", "identity"];
    let types = [
        "i64",
        "string",
        "string",
        "option<tuple<string,string,string,list<string>,string,string,option<u64>,u64,u64>>",
    ];
    let hashes = names.map(Sha256::digest);
    let fields = std::array::from_fn::<_, 4, _>(|index| (&hashes[index][..6], names[index], types[index]));
    let description = super::crumb::description(b"cgaadr\0", "incan.codegraph.transfer-address/10", &fields);
    let identity_field = &hashes[3][..6];
    let mut transfer = Vec::new();
    graph.write_store_rows(&mut transfer)?;
    let mut frames = transfer.as_slice();
    let _ = super::store_rows::read_frame(&mut frames)?.ok_or("missing origins")?;
    let mut saw_alias = false;
    let mut saw_original = false;
    while let Some(address) = super::store_rows::read_frame(&mut frames)? {
        let payload = super::store_rows::read_frame(&mut frames)?.ok_or("missing payload")?;
        let rows = read_rows(
            &address,
            &ReadInputs {
                encoded_descriptions: None,
                supplied: std::slice::from_ref(&description),
                kinds: &[],
                require_sealed: false,
                exact: true,
            },
            None,
            &mut Budget::new(1_048_576, 4096, 32),
        )
        .map_err(|error| format!("{error:?}"))?;
        let record = rows.records.first().ok_or("missing address")?;
        let Cell::Record(fields) = &record.value else {
            return Err("address is not a record".into());
        };
        let identity = &fields
            .iter()
            .find(|field| field.identity == identity_field)
            .ok_or("missing selector")?
            .value;
        if fields
            .iter()
            .any(|field| matches!(&field.value, Cell::Text(text) if text == &alias_id))
        {
            assert!(
                matches!(identity, Cell::Absent),
                "an alias must not compete with its original's canonical selector"
            );
            // Removing an index entry must never erase the alias row's checked identity.
            let projected = super::crumb::StoreProjection::new()?.project(&payload, &BTreeMap::new())?;
            assert!(!projected["canonical_identity"].is_null());
            saw_alias = true;
        } else if matches!(identity, Cell::Some(_)) {
            saw_original = true;
        }
    }
    assert!(saw_alias && saw_original);
    Ok(())
}

/// Open the transfer's typed origins, then collect each payload without its separate ordinal address.
fn transferred_rows(graph: &GraphArtifact) -> Result<(Vec<u8>, Vec<Vec<u8>>), Box<dyn std::error::Error>> {
    let mut transfer = Vec::new();
    graph.write_store_rows(&mut transfer)?;
    let mut frames = transfer.as_slice();
    let origins = super::store_rows::read_frame(&mut frames)?.ok_or("missing transfer origins")?;
    let mut rows = Vec::new();
    while let Some(address) = super::store_rows::read_frame(&mut frames)? {
        assert!(address.starts_with(b"CRMB\x01\x01\x00"));
        let row = super::store_rows::read_frame(&mut frames)?.ok_or("missing transfer payload")?;
        assert!(row.starts_with(b"CRMB\x02\x01\x00"));
        rows.push(row);
    }
    Ok((origins, rows))
}

/// Reassemble selected stored payloads in the decoder's binary framing.
fn framed_rows(rows: &[Vec<u8>]) -> Result<Vec<u8>, GraphArtifactError> {
    let mut framed = Vec::new();
    for row in rows {
        super::store_rows::write_frame(&mut framed, row)?;
    }
    Ok(framed)
}

/// Read the driver-facing projection as its exported JSON records.
fn json_lines(bytes: &[u8]) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
    Ok(std::str::from_utf8(bytes)?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<Vec<Value>, _>>()?)
}

#[test]
fn a_selection_and_a_field_projection_keep_the_export_order_and_the_header() -> Result<(), Box<dyn std::error::Error>> {
    let records = every_kind()?;
    let graph = GraphArtifact::decode(&encode_graph(&records, Path::new("."))?)?;
    let expected = expected(&records)?;
    let kinds = |values: &[Value]| {
        values
            .iter()
            .filter_map(|value| value.get("record").and_then(Value::as_str).map(str::to_owned))
            .collect::<Vec<_>>()
    };
    let nodes = graph.records(Path::new("."), "nodes")?;
    let wanted: Vec<_> = expected
        .iter()
        .filter(|value| {
            matches!(
                value.get("record").and_then(Value::as_str),
                Some("header" | "module" | "declaration")
            )
        })
        .cloned()
        .collect();
    assert_eq!(nodes, wanted);
    assert_eq!(
        kinds(&graph.records(Path::new("."), "call,capability")?),
        ["header", "call", "capability", "capability"]
    );
    let fields = BTreeMap::from([("module".to_owned(), vec!["name".to_owned(), "record".to_owned()])]);
    let projected = graph.projected_records(Path::new("."), "module", &fields)?;
    assert_eq!(projected[0], expected[0]);
    assert_eq!(
        &projected[1..],
        [
            json!({"record": "module", "name": "demo"}),
            json!({"record": "module", "name": "empty"})
        ]
    );
    Ok(())
}

/// Enough records to cross 256-row blocks and sixteen-key dictionary restarts, with repeated and distinct values.
fn many_references(count: u64) -> Result<Vec<CodegraphRecord>, serde_json::Error> {
    let mut values = vec![header()];
    for index in 0..count {
        let digest = format!("{:064x}", index * 7919 % 1013);
        values.push(json!({
            "record": "reference", "id": format!("reference:{digest}:{index}"), "language": "rust",
            "module_id": format!("module:{}", index % 37), "owner_id": (index % 5 != 0).then(|| format!("owner:{}", index % 11)),
            "name": format!("name{}", index % 300), "kind": "type",
            "target_id": (index % 3 == 0).then(|| format!("rust:target:{digest}")),
            "canonical_identity": (index % 4 == 0).then(|| canonical(package("lib", &format!("m{}", index % 9)), "x")),
            "span": span(&format!("src/f{}.rs", index % 13), index * 3),
            "provenance": "checked", "degraded": index % 97 == 0
        }));
    }
    values.into_iter().map(serde_json::from_value).collect()
}

#[test]
fn point_reads_and_identity_lookups_agree_with_a_scan_across_blocks() -> Result<(), Box<dyn std::error::Error>> {
    let records = many_references(1_300)?;
    let graph = GraphArtifact::decode(&encode_graph(&records, Path::new("."))?)?;
    let expected = expected(&records)?;
    assert_eq!(graph.records(Path::new("."), "")?, expected);
    for (row, record) in expected.iter().skip(1).enumerate() {
        let super::Body::Columns(columns) = &graph.body else {
            return Err("a new graph must be read as columns".into());
        };
        let mut read = columns.record(graph.data(), 7, row)?;
        super::paths::restore(&mut read, Path::new("."));
        assert_eq!(&read, record, "row {row}");
    }
    for record in expected.iter().skip(1).step_by(97) {
        let id = record.get("id").and_then(Value::as_str).ok_or("missing id")?;
        assert_eq!(graph.find(Path::new("."), id)?, vec![record.clone()]);
    }
    Ok(())
}

#[test]
fn identities_split_and_rejoin_around_one_embedded_digest() {
    let digest = "ab".repeat(32);
    for text in [
        format!("graph:{digest}"),
        format!("rust:a::b:{digest}:3"),
        digest.clone(),
        format!("{digest}{digest}"),
        format!("x{}", &digest[..63]),
        "plain".to_owned(),
        String::new(),
        format!("upper:{}", digest.to_uppercase()),
    ] {
        let (before, split, after) = super::crumb::split_digest(&text);
        let mut joined = before.to_owned();
        if let Some(bytes) = &split {
            assert_eq!(bytes.len(), 32);
            joined.extend(bytes.iter().map(|byte| format!("{byte:02x}")));
        }
        joined.push_str(after);
        assert_eq!(joined, text);
    }
}

/// The staged Rust producer and the release's graph refresh write the same bytes from the same records.
#[test]
fn owned_and_reencoded_graphs_preserve_the_bytes() -> Result<(), GraphArtifactError> {
    let records: Vec<_> = every_kind()?
        .into_iter()
        .filter(|record| !matches!(record, CodegraphRecord::Registry(_)))
        .collect();
    let root = Path::new(".");
    let expected = encode_graph(&records, root)?;
    let mut streamed = Vec::new();
    write_owned_graph(records, root, &mut streamed)?;
    assert_eq!(streamed, expected);

    let records = GraphArtifact::decode(&expected)?.records(Path::new(""), "")?;
    let mut transport = Vec::new();
    for record in records {
        serde_json::to_writer(&mut transport, &record)?;
        transport.push(b'\n');
    }
    let mut migrated = Vec::new();
    reencode_graph(transport.as_slice(), &mut migrated)?;
    assert_eq!(migrated, expected);
    assert!(reencode_graph(&b"{\"record\":\"header\",\"schema_version\":0}\n"[..], &mut migrated).is_err());
    Ok(())
}

/// A JSONL registry record cannot supply the source types absent from its historical wire projection.
#[test]
fn registry_cells_require_and_preserve_the_owner_description() -> Result<(), Box<dyn std::error::Error>> {
    let mut records = every_kind()?;
    let original = encode_graph(&records, Path::new("."))?;
    for record in &mut records {
        if let CodegraphRecord::Registry(registry) = record {
            registry.owner_types = Some(registry_types("u64"));
        }
    }
    let changed = encode_graph(&records, Path::new("."))?;
    assert_ne!(original, changed, "None still retains its declared element type");
    let original = GraphArtifact::decode(&original)?;
    let changed = GraphArtifact::decode(&changed)?;
    assert_eq!(
        original.records(Path::new("."), "")?,
        changed.records(Path::new("."), "")?
    );
    for record in &mut records {
        if let CodegraphRecord::Registry(registry) = record {
            registry.key = json!({"kind": "const_ref", "value": ["SETTINGS", "key"]});
        }
    }
    let referenced = GraphArtifact::decode(&encode_graph(&records, Path::new("."))?)?;
    assert_eq!(referenced.records(Path::new("."), "")?, expected(&records)?);
    let registry = records
        .iter()
        .find_map(|record| match record {
            CodegraphRecord::Registry(registry) => Some(registry),
            _ => None,
        })
        .ok_or("missing registry test input")?;
    let mut other = registry.clone();
    other.id = "registry:other_owner".into();
    other.owner_types = Some(registry_types("i64"));
    records.push(CodegraphRecord::Registry(other));
    let separate_owners = GraphArtifact::decode(&encode_graph(&records, Path::new("."))?)?;
    assert_eq!(separate_owners.records(Path::new("."), "")?, expected(&records)?);
    let text = crate::to_jsonl(&records)?;
    let Err(refusal) = reencode_graph(text.as_bytes(), &mut Vec::new()) else {
        return Err("a legacy projection supplied types absent from its input".into());
    };
    assert!(refusal.to_string().contains("require checked owner descriptions"));
    Ok(())
}

#[test]
fn a_field_the_model_does_not_declare_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let mut transport = serde_json::to_vec(&header())?;
    transport.push(b'\n');
    transport.extend(serde_json::to_vec(&json!({
        "record": "namespace", "id": "namespace:demo", "language": "incan", "namespace_path": ["demo"],
        "name": "demo", "provenance": "checked", "degraded": false, "invented": 1
    }))?);
    let Err(refusal) = reencode_graph(transport.as_slice(), &mut Vec::new()) else {
        return Err("an undeclared field was written".into());
    };
    assert!(refusal.to_string().contains("undeclared field invented"), "{refusal}");
    let mut nested = serde_json::to_value(header())?;
    nested["package"] = json!({"name": "demo", "version": "1", "root_path": ".", "invented": 1});
    let transport = serde_json::to_vec(&nested)?;
    let Err(refusal) = reencode_graph(transport.as_slice(), &mut Vec::new()) else {
        return Err("an undeclared nested field was written".into());
    };
    assert!(refusal.to_string().contains("undeclared field invented"), "{refusal}");
    Ok(())
}

/// The origins every reference, call and import record names, collected by decoding those records.
fn decoded_origins(graph: &GraphArtifact) -> Result<Vec<Value>, GraphArtifactError> {
    let mut origins = BTreeMap::new();
    for record in graph.records(Path::new("."), "reference,call,import")? {
        let bindings = record.get("bindings").and_then(Value::as_array);
        for value in std::iter::once(&record).chain(bindings.into_iter().flatten()) {
            for field in ["canonical_identity", "stable_identity"] {
                if let Some(origin) = value.get(field).and_then(|value| value.get("origin"))
                    && origin.get("kind").and_then(Value::as_str) == Some("package")
                {
                    origins.insert(serde_json::to_string(origin)?, origin.clone());
                }
            }
        }
    }
    Ok(origins.into_values().collect())
}

#[test]
fn the_origins_row_holds_what_a_full_decode_of_the_records_collects() -> Result<(), Box<dyn std::error::Error>> {
    let graph = GraphArtifact::decode(&encode_graph(&origin_records()?, Path::new("."))?)?;
    let expected = vec![
        package("lib_a", "m"),
        package("lib_b", "n"),
        package("lib_c", "p"),
        package("lib_d", "q"),
    ];
    assert_eq!(decoded_origins(&graph)?, expected);
    assert_eq!(graph.origins()?, expected);
    Ok(())
}

#[test]
fn a_graph_of_an_unsupported_layout_is_refused_with_its_reason() -> Result<(), Box<dyn std::error::Error>> {
    let mut encoded = encode_graph(&origin_records()?, Path::new("."))?;
    encoded[..4].copy_from_slice(&4u32.to_le_bytes());
    let Err(refusal) = GraphArtifact::decode(&encoded) else {
        return Err("a version 4 graph was read".into());
    };
    assert!(matches!(refusal, GraphArtifactError::Version(4)));
    let reason = refusal.to_string();
    assert!(reason.contains("version 4"), "{reason}");
    assert!(reason.contains("versions 8 and 9"), "{reason}");
    assert!(reason.contains("rebuild"), "{reason}");
    Ok(())
}

/// A layout-8 graph a dev.15 toolchain shipped for a registry crate, and its records as that toolchain read them.
const LAYOUT_8: &[u8] = include_bytes!("fixtures/icu_normalizer_data.layout8.incngraph");
const LAYOUT_8_RECORDS: &str = include_str!("fixtures/icu_normalizer_data.layout8.jsonl");

/// A published Loaf's layout-8 graph stays readable: every record, a selection, an identity lookup and the origins
/// row read as the layout-8 reader read them, and re-encoding them writes a layout-9 graph with the same records.
#[test]
fn a_layout_8_graph_reads_as_its_own_compiler_read_it() -> Result<(), Box<dyn std::error::Error>> {
    let graph = GraphArtifact::decode(LAYOUT_8)?;
    assert!(matches!(graph.body, super::Body::Rows(_)));
    let records = graph.records(Path::new(""), "")?;
    let lines: Vec<&str> = LAYOUT_8_RECORDS.lines().collect();
    assert_eq!(records.len(), lines.len());
    for (record, line) in records.iter().zip(&lines) {
        assert_eq!(serde_json::to_string(record)?, *line);
    }
    let imports = graph.records(Path::new(""), "import")?;
    assert_eq!(
        imports.len(),
        1 + lines
            .iter()
            .filter(|line| line.contains("\"record\":\"import\""))
            .count()
    );
    let id = records[3].get("id").and_then(Value::as_str).ok_or("missing id")?;
    assert_eq!(graph.find(Path::new(""), id)?, vec![records[3].clone()]);

    let mut migrated = Vec::new();
    reencode_graph(LAYOUT_8_RECORDS.as_bytes(), &mut migrated)?;
    let current = GraphArtifact::decode(&migrated)?;
    assert!(matches!(current.body, super::Body::Columns(_)));
    assert_eq!(current.records(Path::new(""), "")?, records);
    assert_eq!(current.origins()?, graph.origins()?);
    assert!(migrated.len() < LAYOUT_8.len());
    Ok(())
}

/// Origin reads stop before record columns; private projection files admit only their complete current form.
#[test]
fn a_graph_file_answers_its_origins_from_the_bytes_ahead_of_its_records() -> Result<(), Box<dyn std::error::Error>> {
    let encoded = encode_graph(&origin_records()?, Path::new("."))?;
    let graph = GraphArtifact::decode(&encoded)?;
    let directory = std::env::temp_dir().join(format!("incan-codegraph-origins-{}", std::process::id()));
    std::fs::create_dir_all(&directory)?;
    let request = directory.join("projection.crumb");
    let fields = BTreeMap::from([("declaration".to_owned(), vec!["name".to_owned()])]);
    let projection = super::encode_graph_projection(&fields)?;
    std::fs::write(&request, &projection)?;
    assert_eq!(super::read_graph_projection(&request)?, fields);
    std::fs::write(&request, &projection[..projection.len() - 1])?;
    assert!(super::read_graph_projection(&request).is_err());
    let whole = directory.join("whole.incngraph");
    std::fs::write(&whole, &encoded)?;
    assert_eq!(super::read_origins(&whole)?, graph.origins()?);
    // Without its column envelope, or with a damaged one, the file still answers its origins, and nothing else.
    let (_, origins_end, _) = super::decode_origins(&encoded)?;
    let truncated = directory.join("truncated.incngraph");
    std::fs::write(&truncated, &encoded[..origins_end])?;
    assert_eq!(super::read_origins(&truncated)?, graph.origins()?);
    assert!(GraphArtifact::decode(&std::fs::read(&truncated)?).is_err());
    let mut damaged = encoded.clone();
    damaged[origins_end] ^= 0xff;
    let file = directory.join("damaged.incngraph");
    std::fs::write(&file, &damaged)?;
    assert_eq!(super::read_origins(&file)?, graph.origins()?);
    assert!(GraphArtifact::decode(&damaged).is_err());
    std::fs::remove_dir_all(&directory)?;
    Ok(())
}

/// A failed append leaves no publishable graph, even if a later record is valid.
#[test]
fn an_append_refusal_invalidates_the_encoder() -> Result<(), Box<dyn std::error::Error>> {
    let mut writer = super::PortableWriter::new()?;
    writer.push_with_owner(serde_json::to_value(header())?, None)?;
    let valid = json!({"record": "file", "id": "shared", "language": "incan", "path": "main.incn",
        "size_bytes": 1, "provenance": "checked", "degraded": false});
    let mut rejected = valid.clone();
    rejected["invented"] = Value::Bool(true);
    assert!(writer.push_with_owner(rejected, None).is_err());
    assert!(writer.push_with_owner(valid, None).is_err());
    let mut output = Vec::new();
    assert!(writer.finish(&mut output).is_err());
    assert!(output.is_empty());
    Ok(())
}

/// A lookup with hundreds of matches returns the same order as the record scan.
#[test]
fn duplicate_ids_follow_export_order_across_kinds_and_blocks() -> Result<(), Box<dyn std::error::Error>> {
    let mut writer = super::PortableWriter::new()?;
    writer.push_with_owner(serde_json::to_value(header())?, None)?;
    for row in 0..270 {
        let wire = if row % 42 == 0 {
            json!({"record":"module","id":"shared","language":"incan","file_id":"main","module_path":["demo"],"namespace_path":["demo"],
                "internal":false,"name":"demo","span":null,"provenance":"checked","degraded":false})
        } else {
            json!({"record":"file","id":"shared","language":"incan","path":"main.incn","size_bytes":row,"provenance":"checked","degraded":false})
        };
        writer.push_with_owner(wire, None)?;
    }
    let mut output = Vec::new();
    writer.finish(&mut output)?;
    let graph = GraphArtifact::decode(&output)?;
    let records = graph.records(Path::new(""), "")?;
    assert_eq!(&graph.find(Path::new(""), "shared")?, &records[1..]);
    assert!(graph.find(Path::new(""), "")?.is_empty());
    assert!(GraphArtifact::decode(LAYOUT_8)?.find(Path::new(""), "")?.is_empty());
    Ok(())
}

/// A cached stable owner counts toward each use's depth limit.
#[test]
fn a_cached_stable_owner_obeys_the_same_depth_limit() -> Result<(), Box<dyn std::error::Error>> {
    let mut writer = super::PortableWriter::new()?;
    writer.push_with_owner(serde_json::to_value(header())?, None)?;
    let records = many_references(1)?;
    let mut reference = serde_json::to_value(&records[1])?;
    let mut owner = stable(json!({"kind": "builtin"}), "name");
    for _ in 0..super::crumb::MAX_STABLE_OWNER_DEPTH {
        let mut next = stable(json!({"kind": "builtin"}), "name");
        next["location"] = json!({"kind": "nested", "owner": owner, "binding_ordinal": 0});
        owner = next;
    }
    reference["stable_identity"] = owner.clone();
    writer.push_with_owner(reference.clone(), None)?;
    let mut portable = Vec::new();
    super::write_portable_rows(
        [Ok(serde_json::to_value(header())?), Ok(reference.clone())].into_iter(),
        &mut portable,
    )?;
    let graph = GraphArtifact::open(portable)?;
    let (_, rows) = transferred_rows(&graph)?;
    let payloads = framed_rows(&rows)?;
    let mut projected = Vec::new();
    super::project_store_rows(payloads.as_slice(), Path::new(""), &Default::default(), &mut projected)?;
    let records = graph.records(Path::new(""), "")?;
    let expected = records
        .iter()
        .map(serde_json::to_string)
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(String::from_utf8(projected)?.lines().collect::<Vec<_>>(), expected);
    let mut too_deep = stable(json!({"kind": "builtin"}), "name");
    too_deep["location"] = json!({"kind": "nested", "owner": owner, "binding_ordinal": 0});
    reference["stable_identity"] = too_deep;
    let Err(refusal) = writer.push_with_owner(reference, None) else {
        return Err("an overdeep chain was accepted through its cached owner".into());
    };
    assert!(refusal.to_string().contains("nest too deeply"), "{refusal}");
    Ok(())
}

/// One Incan function declaration whose stable identity carries no signature.
fn unsigned_function(id: &str, name: &str) -> Value {
    json!({"record": "declaration", "id": id, "language": "incan", "module_id": "module:main", "kind": "function",
        "name": name, "visibility": "private", "type_params": [], "signature": null, "canonical_identity": null,
        "stable_identity": stable(json!({"kind": "module", "path": ["main"]}), name),
        "span": span("src/main.incn", 0), "provenance": "checked", "degraded": false})
}

/// Overloads whose source signature cannot be projected share one stable identity, yet each gets its own graph ID; a
/// declaration whose identity is its own keeps the ID that identity alone gives it (F52).
#[test]
fn overloads_sharing_a_stable_identity_get_distinct_graph_ids() -> Result<(), Box<dyn std::error::Error>> {
    let records = [
        header(),
        unsigned_function("decl:span:1", "span"),
        unsigned_function("decl:span:2", "span"),
        unsigned_function("decl:main", "main"),
    ]
    .into_iter()
    .map(serde_json::from_value)
    .collect::<Result<Vec<CodegraphRecord>, _>>()?;
    let ids = super::graph_identities(&records, Path::new("/loaf"))?;
    let first = ids.get("decl:span:1").ok_or("missing first overload")?;
    let second = ids.get("decl:span:2").ok_or("missing second overload")?;
    assert_ne!(first, second, "two overloads share one graph ID");
    let alone = super::graph_identities(&[records[0].clone(), records[3].clone()], Path::new("/loaf"))?;
    assert_eq!(ids.get("decl:main"), alone.get("decl:main"));
    Ok(())
}

/// One declaration of the module `lib` that carries the identity of the function `target`.
fn resolving_to(kind: &str, id: &str, name: &str, target: &str) -> Value {
    let mut record = unsigned_function(id, name);
    record["kind"] = json!(kind);
    record["module_id"] = json!("module:/loaf/src/lib.incn:lib");
    record["canonical_identity"] = canonical(package("demo", "lib"), target);
    record["stable_identity"] = stable(package("demo", "lib"), target);
    record
}

/// An alias is keyed by its own module and name: its target keeps the graph ID it has without the alias, and no other
/// alias, reordering or change of the target moves the alias's ID.
#[test]
fn an_alias_has_its_own_graph_id_beside_the_declaration_it_resolves_to() -> Result<(), Box<dyn std::error::Error>> {
    let ids = |values: &[Value]| -> Result<BTreeMap<String, String>, Box<dyn std::error::Error>> {
        let records = values
            .iter()
            .cloned()
            .map(serde_json::from_value)
            .collect::<Result<Vec<CodegraphRecord>, _>>()?;
        Ok(super::graph_identities(&records, Path::new("/loaf"))?)
    };
    let one = resolving_to("function", "decl:one", "one", "one");
    let other = resolving_to("alias", "decl:other", "other", "one");
    let again = resolving_to("alias", "decl:again", "again", "one");
    let alone = ids(&[header(), one.clone()])?;
    let all = ids(&[header(), again, other.clone(), one])?;
    assert_eq!(all["decl:one"], alone["decl:one"]);
    assert_eq!(all.values().collect::<std::collections::BTreeSet<_>>().len(), all.len());
    let moved = ids(&[header(), resolving_to("alias", "decl:other", "other", "two")])?;
    assert_eq!(all["decl:other"], moved["decl:other"]);
    assert_eq!(all["decl:other"], ids(&[header(), other])?["decl:other"]);
    assert!(!all["decl:other"].contains("/loaf"));
    Ok(())
}

/// A stored row is addressed by a canonical identity only when it declares it: an alias and its target are two rows,
/// and the identity selects the target's.
#[test]
fn a_canonical_identity_addresses_its_declaration_and_no_alias_of_it() -> Result<(), Box<dyn std::error::Error>> {
    let records = [
        header(),
        resolving_to("function", "decl:one", "original", "the_target"),
        resolving_to("alias", "decl:other", "renamed", "the_target"),
    ]
    .into_iter()
    .map(serde_json::from_value)
    .collect::<Result<Vec<CodegraphRecord>, _>>()?;
    let graph = GraphArtifact::open(encode_graph(&records, Path::new("/loaf"))?)?;
    let mut transfer = Vec::new();
    graph.write_store_rows(&mut transfer)?;
    let mut frames = transfer.as_slice();
    super::store_rows::read_frame(&mut frames)?.ok_or("missing transfer origins")?;
    let names_target = |bytes: &[u8]| bytes.windows(10).any(|window| window == b"the_target");
    let mut rows = Vec::new();
    while let Some(address) = super::store_rows::read_frame(&mut frames)? {
        let payload = super::store_rows::read_frame(&mut frames)?.ok_or("missing transfer payload")?;
        rows.push((names_target(&address), names_target(&payload)));
    }
    assert_eq!(rows, [(false, false), (true, true), (false, true)]);
    Ok(())
}
