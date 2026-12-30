//! Graph body output and provenance fixture controls.

use super::{
    GraphBodyOutput, PendingBodyFallback, canonical_lowering_inputs, fallback_identity, library_executable_suffix,
    publish_rows, ranked_executable_suffix,
};

/// Explicit sidecar roots resolve aliases and refuse missing roots. Failed publication removes its incomplete staging.
#[test]
fn sidecar_root_resolves_aliases_and_refuses_missing_roots() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::env::temp_dir().join(format!("incan-graph-root-{}", std::process::id()));
    std::fs::create_dir(&root)?;
    let actual = root.join("actual");
    let alias = root.join("alias");
    std::fs::create_dir(&actual)?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(&actual, &alias)?;
    #[cfg(windows)]
    crate::test_junction::make_junction(&alias, &actual)?;
    let output = Some(root.join(format!("bodies{}", ranked_executable_suffix())));
    let collector = GraphBodyOutput::prepare(output.clone(), alias, false)?;
    assert_eq!(collector.project_root, incan_loaf_names::physical(&actual)?);
    assert!(collector.requests_contracts());
    let missing = root.join("missing");
    let refused = match GraphBodyOutput::prepare(output, missing.clone(), false) {
        Ok(_) => return Err("an explicit missing graph body root was accepted".into()),
        Err(message) => message,
    };
    assert!(refused.contains("cannot resolve graph body project root"));
    assert!(GraphBodyOutput::prepare(None, missing, false).is_ok());
    let rows = root.join("rows");
    let failed = publish_rows(&rows, None, None, Default::default(), None, |staging| {
        std::fs::write(staging.join("00000000.crumb"), b"first row").map_err(|error| error.to_string())?;
        Err("second row refused".into())
    });
    assert_eq!(failed, Err("second row refused".into()));
    assert!(!rows.exists());
    let entries = std::fs::read_dir(&root)?.collect::<Result<Vec<_>, _>>()?;
    assert_eq!(entries.len(), 2, "an incomplete sidecar staging directory was kept");
    std::fs::remove_dir_all(root)?;
    Ok(())
}

/// A graph output request must name the typed executable sidecar it expects to receive.
#[test]
fn untyped_executable_output_name_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::env::temp_dir();
    let path = root.join(format!("bodies{}", internal_models::scope_output_suffix()));
    let wanted = format!(
        "graph body output {} requires the typed suffix {}",
        path.display(),
        ranked_executable_suffix()
    );
    match GraphBodyOutput::prepare(Some(path), root, false) {
        Ok(_) => Err("an untyped executable graph output was accepted".into()),
        Err(reason) => {
            assert_eq!(reason, wanted);
            Ok(())
        }
    }
}

/// Framing coalesces equal owner evidence and names disagreement before the Incan codec sees it.
#[test]
fn lowering_inputs_are_unique_by_rendered_owner() -> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(
        canonical_lowering_inputs(vec![
            vec!["main#decl.0..12".to_owned(), "body:a".to_owned()],
            vec!["main#decl.0..12".to_owned(), "body:a".to_owned()],
        ])?,
        vec![vec!["main#decl.0..12".to_owned(), "body:a".to_owned()]]
    );
    assert_eq!(
        canonical_lowering_inputs(vec![
            vec!["main#decl.0..12".to_owned(), "body:a".to_owned()],
            vec!["main#decl.0..12".to_owned(), "body:b".to_owned()],
        ]),
        Err("conflicting lowering witnesses for Body IR owner main#decl.0..12".to_owned())
    );
    Ok(())
}

/// A checker fallback without an identity is encoded as absence rather than an invalid present-empty value.
#[test]
fn fallback_identity_normalizes_empty_presence() {
    assert_eq!(fallback_identity(Some(String::new())), None);
    assert_eq!(fallback_identity(None), None);
    assert_eq!(fallback_identity(Some("owner".to_owned())), Some("owner".to_owned()));
}

/// Identity-less overloads share one published spelling while the checker report still counts each declaration.
#[test]
fn identity_less_overloads_publish_union_of_fallback_reads() -> Result<(), Box<dyn std::error::Error>> {
    use internal_models_native::compiled_body_rows::{CompiledBodyOutput, decode_compiled_body_row};

    let scratch = tempfile::tempdir()?;
    let path = scratch.path().join(format!("library{}", library_executable_suffix()));
    let mut output = GraphBodyOutput::prepare(Some(path.clone()), scratch.path().to_owned(), true)?;
    for (name, reason) in [("second", "second overload"), ("first", "first overload")] {
        output.fallbacks.push(PendingBodyFallback {
            module: "src/lib.incn".into(),
            name: "spawn".into(),
            identity: None,
            reason: reason.into(),
            artifact_refusals: Vec::new(),
            dependency_reads: vec![internal_models::CompiledBodyDependencyRead {
                package: None,
                module: "lib".into(),
                name: name.into(),
                identity: name.into(),
                reference_subject: name.into(),
            }],
        });
    }

    output.publish(&incan_frontend::checker_records::GraphBodyRecords::default(), None)?;
    let report = std::fs::read(super::checker_report_path(&path))?;
    assert_eq!(internal_models::decode_checker_counts(&report)?.all_declarations, 2);
    let bytes = std::fs::read(super::compiled_row_path(&path, 0, ".crumb"))?;
    let CompiledBodyOutput::Fallback(row) = decode_compiled_body_row(&bytes).map_err(|error| format!("{error:?}"))?
    else {
        return Err("the overloads did not publish their fallback".into());
    };
    assert_eq!(row.name, "spawn");
    assert_eq!(row.reason, "second overload\nfirst overload");
    let reads = row
        .dependency_reads
        .iter()
        .map(|read| read.name.as_str())
        .collect::<Vec<_>>();
    assert_eq!(reads, ["first", "second"]);
    assert!(!super::compiled_row_path(&path, 1, ".crumb").exists());
    Ok(())
}

/// Check one module `source`, lower its Body IR and attach it to a graph-body collector, as a compile does.
fn attached_output(
    source: &str,
    test: &str,
) -> Result<(GraphBodyOutput, std::path::PathBuf), Box<dyn std::error::Error>> {
    let scratch = std::env::temp_dir().join(format!("incan-graph-{test}-{}", std::process::id()));
    std::fs::create_dir_all(scratch.join("src"))?;
    let root = scratch.canonicalize()?;
    let tokens = incan_frontend::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let ast = incan_frontend::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut checker = incan_frontend::typechecker::TypeChecker::new();
    checker.set_current_module_path(Some(vec!["main".into()]));
    checker.check_program(&ast).map_err(|errors| format!("{errors:?}"))?;
    let providers = incan_frontend::body_ir::ProviderOperationCatalog::new();
    let mut lowered = incan_frontend::body_ir::build_body_ir_module(
        &ast,
        &["main".into()],
        checker.type_info(),
        &incan_frontend::body_ir::BodyIrContext {
            modules: incan_frontend::body_ir::ContextModules::default(),
            provider_operations: &providers,
            registry_package: None,
            library_package: None,
            include_inline_tests: false,
            stored_callable_contracts: None,
        },
    );
    let module = incan_frontend::parsed_module::ParsedModule {
        name: "main".into(),
        path_segments: vec!["main".into()],
        file_path: root.join("src/main.incn"),
        physical_import_path: None,
        native_trivia: Vec::new(),
        document_tokens: None,
        source_positions: incan_frontend::diagnostics::SourcePositionIndex::new(source),
        source: source.to_owned(),
        ast,
        gated_exports: Vec::new(),
    };
    let name = format!("bodies{}", ranked_executable_suffix());
    let mut output = GraphBodyOutput::prepare(Some(root.join(name)), root.clone(), false)?;
    let provider = checker.seal_current_module_dependency_interface(
        "main",
        &module.ast,
        std::sync::Arc::from(incan_frontend::module::exported_symbols(&module.ast)),
        true,
    );
    output.observe(&module, &checker, Some(&provider), &[], None);
    if let Some(error) = output.error.take() {
        return Err(error.into());
    }
    output.attach_body_ir(
        std::slice::from_ref(&module),
        std::slice::from_mut(&mut lowered),
        &[],
        &std::collections::BTreeMap::new(),
        None,
        false,
    )?;
    Ok((output, scratch))
}

/// A checked owner's frame restores the source original, while its completed namespace keeps the separate wrapper.
#[test]
fn decorated_owner_and_namespace_preserve_the_two_body_roles() -> Result<(), Box<dyn std::error::Error>> {
    let source = concat!(
        "def keep[F](callback: F) -> F:\n    return callback\n\n",
        "model Counter:\n    total: int\n",
        "    @keep\n    def add(mut self, amount: int) -> int:\n",
        "        self.total += amount\n        return self.total\n\n",
        // A public declaration gives the checked module a namespace to publish alongside its private owners.
        "pub def marker() -> int:\n    return 0\n",
    );
    let (output, scratch) = attached_output(source, "decorated-owner")?;
    std::fs::remove_dir_all(scratch)?;
    let value = output
        .values
        .iter()
        .find(|value| value.name == "add")
        .ok_or("missing checked method")?;
    let resolve = |digest: &str| -> Result<_, Box<dyn std::error::Error>> {
        let scope = output.scope_values.get(digest).ok_or("missing executable scope")?;
        Ok(super::open_graph_executable_scope(scope, &value.module, digest)?)
    };
    let mut owner = super::open_graph_executable_owner(&value.body_ir)?.open(value.item.as_deref())?;
    if let Some(digest) = owner.scope_digest {
        owner.frame.body.named_type_identities = resolve(&digest)?;
    }
    let namespace = output.namespaces.first().ok_or("missing checked namespace")?;
    let encoded = internal_models::decode_executable_namespace_frame(&namespace.body_ir)?;
    let items = items_by_digest(&namespace.executable_items);
    let restored = incan_frontend::typechecker::executable_frames::restore_graph_executable_namespace(
        encoded,
        &value.module,
        |addresses| supplied_items(&items, addresses).map_err(|error| -> Box<dyn std::error::Error> { error.into() }),
        resolve,
    )?;
    let original = &restored
        .decorated_bindings
        .first()
        .ok_or("missing decorator binding")?
        .original_body;
    let wrapper = restored
        .bodies
        .iter()
        .find(|body| body.name == "add")
        .ok_or("missing visible method")?;
    assert_eq!(&owner.frame.body, original);
    assert_eq!(wrapper.direct_call_id, original.direct_call_id);
    assert_ne!(wrapper.block, original.block);
    Ok(())
}

/// A method reader restored during the same activation keeps its fresh lookup rows and is counted as checked.
#[test]
fn retry_publishes_the_current_method_reads_with_the_current_owner() -> Result<(), Box<dyn std::error::Error>> {
    use incan_frontend::checker_records::{CompletedGraphBody, GraphBodyRecord, GraphBodyRecords};

    let source = concat!(
        "trait Describe[T]:\n    def describe(self, value: T) -> str\n\n",
        "model Item with Describe[str], Describe[int]:\n",
        "    def describe(self, value: str) -> str:\n        return value\n",
        "    def describe(self, value: int) -> str:\n        return str(value)\n\n",
        "def read_description(item: Item, message: str) -> str:\n    return item.describe(message)\n\n",
        "def main() -> None:\n    println(read_description(Item(), \"sample\"))\n",
    );
    let (mut output, scratch) = attached_output(source, "retry-method-reader")?;
    let reader = output
        .values
        .iter_mut()
        .find(|value| value.name == "read_description")
        .ok_or("missing checked method reader")?;
    let identity = reader.identity.clone();
    let fresh = std::mem::replace(&mut reader.method_reads, vec![vec![identity.clone()]]);
    assert!(!fresh.is_empty(), "the checker did not observe the method lookup");
    let expected = internal_models_native::read_method_lookups(&internal_models::encode_method_lookups(&fresh)?)?;
    reader.restored = true;
    reader.restored_body_ir = true;

    let mut selected = GraphBodyRecords::default();
    selected.retain_current(vec![CompletedGraphBody {
        record: GraphBodyRecord {
            identity: identity.clone(),
            local: Default::default(),
            final_value: Default::default(),
            body_ir: None,
        },
        method_reads: fresh,
    }]);
    let encoded = output.settle_method_reads(&selected)?.ok_or("missing method sidecar")?;
    assert_eq!(internal_models_native::read_method_lookups(&encoded)?, expected);
    let counts = internal_models::decode_checker_counts(&output.checker_report()?)?;
    assert!(!counts.restored.contains(&identity));
    assert!(!counts.restored_body_ir.contains(&identity));
    std::fs::remove_dir_all(&scratch)?;
    Ok(())
}

/// Two overloads whose source signatures differ only in their bounds share one stable identity, so neither can
/// own a graph-body row: their spelling is one fallback owner, and the output keeps one row per identity.
#[test]
fn overloads_sharing_one_source_signature_are_one_fallback_owner() -> Result<(), Box<dyn std::error::Error>> {
    let source = concat!(
        "model Left:\n    value: int\n\n",
        "model Right:\n    value: int\n\n",
        "def kind[T with Left]() -> str:\n    return \"left\"\n\n",
        "def kind[T with Right]() -> str:\n    return \"right\"\n\n",
        "def main() -> None:\n    println(kind[Right]())\n",
    );
    let (output, scratch) = attached_output(source, "shared-signature")?;
    let mut identities = std::collections::BTreeSet::new();
    assert!(
        output
            .values
            .iter()
            .all(|value| identities.insert((value.module.clone(), value.identity.clone()))),
        "two graph-body values share one identity"
    );
    let kinds = output
        .fallbacks
        .iter()
        .filter(|fallback| fallback.name == "kind")
        .count();
    assert_eq!(kinds, 1, "the shared spelling is not one fallback owner");
    std::fs::remove_dir_all(&scratch)?;
    Ok(())
}

/// A checked body the module's Body IR gives no row of its own, a trait's abstract method or a top-level partial's
/// generated function, is published as a fallback owner with its reason instead of refusing the whole output.
#[test]
fn bodies_without_their_own_body_ir_row_are_fallback_owners() -> Result<(), Box<dyn std::error::Error>> {
    let source = concat!(
        "trait Named:\n    def label(self) -> str:\n        \"\"\"Return the value label.\"\"\"\n        ...\n\n",
        "model One with Named:\n    number: int\n\n    def label(self) -> str:\n        return str(self.number)\n\n",
        "pub def route(method: str, path: str) -> str:\n    return method + path\n\n",
        "pub get = partial route(method=\"GET\")\n\n",
        "def main() -> None:\n    println(get(path=\"/\"))\n",
    );
    let (mut output, scratch) = attached_output(source, "fallbacks")?;
    let fallbacks: Vec<(&str, &str)> = output
        .fallbacks
        .iter()
        .map(|fallback| (fallback.name.as_str(), fallback.reason.as_str()))
        .collect();
    assert!(
        fallbacks
            .iter()
            .any(|(name, reason)| *name == "label" && reason.contains("no Body IR row")),
        "{fallbacks:?}"
    );
    assert!(
        fallbacks
            .iter()
            .any(|(name, reason)| *name == "get" && reason.contains("partial")),
        "{fallbacks:?}"
    );
    assert!(output.values.iter().all(|value| value.body_ir.starts_with(b"CRMB")));
    assert_eq!(output.namespaces.len(), 1);
    assert!(output.namespaces[0].body_ir.starts_with(b"CRMB"));
    assert!(!output.scope_values.is_empty());
    assert_eq!(
        output.namespaces[0]
            .executable_scopes
            .iter()
            .map(|witness| &witness.digest)
            .collect::<std::collections::BTreeSet<_>>(),
        output.scope_values.keys().collect(),
        "the resident namespace must authenticate every scope its executable frame references",
    );
    for witness in &output.namespaces[0].executable_scopes {
        let encoded = output
            .scope_values
            .get(&witness.digest)
            .ok_or("missing emitted executable scope")?;
        let restored = super::open_graph_executable_scope(encoded, "src/main.incn", &witness.digest)?;
        assert_eq!(witness.bindings, restored);
    }
    assert!(output.values.iter().any(|value| value.name == "route"));
    let body_bytes = output.namespaces[0].body_ir.clone();
    verify_indexed_body_rows(&body_bytes, &output)?;
    output.namespaces[0].call_contracts = Some(Vec::new());
    let warnings = vec![
        incan_frontend::diagnostics::CompileError::warning(
            "selected warning".to_owned(),
            incan_frontend::ast::Span::new(1, 4),
        )
        .with_note("retained without body reads"),
    ];
    output.namespaces[0].warnings = warnings.clone().into();
    let output_path = scratch
        .canonicalize()?
        .join(format!("bodies{}", ranked_executable_suffix()));
    let namespace_suffix = internal_models::compiled_namespace_row_suffix(&output.namespaces[0].module);
    output.publish(&incan_frontend::checker_records::GraphBodyRecords::default(), None)?;
    verify_auxiliary_selection(
        &super::compiled_row_path(&output_path, 0, &namespace_suffix),
        &body_bytes,
        &warnings,
    )?;
    library_census_preserves_unavailable_owners(&scratch.canonicalize()?)?;
    std::fs::remove_dir_all(&scratch)?;
    Ok(())
}

/// Select warning and callable facts independently of the executable frame; an invalid unopened body cannot poison
/// them.
fn verify_auxiliary_selection(
    path: &std::path::Path,
    body_bytes: &[u8],
    warnings: &[incan_frontend::diagnostics::CompileError],
) -> Result<(), Box<dyn std::error::Error>> {
    let selected = internal_models_native::compiled_body_rows::published_namespace_view(path)?;
    let retained = internal_models_native::checker_records::published_namespace_body(&selected)
        .map_err(|error| format!("{error:?}"))?;
    let namespace = internal_models_native::checker_records::decode_graph_namespace_view(&selected)
        .map_err(|error| format!("{error:?}"))?;
    let warnings_view = namespace.warnings.ok_or("selected namespace lost its warnings")?;
    assert_eq!(
        super::super::namespace_auxiliary::read_warnings(warnings_view.0.as_bytes())?,
        warnings
    );
    let mut unknown = warnings_view.0.as_bytes().to_vec();
    unknown[10] ^= 1;
    let refusal = super::super::namespace_auxiliary::read_warnings(&unknown)
        .err()
        .ok_or("unknown selected warning form was accepted")?;
    assert!(
        refusal.contains("namespace warnings")
            && refusal.contains("selected form")
            && refusal.contains("supported form")
    );
    let evidence = super::super::namespace_auxiliary::write_callable(
        &incan_frontend::typechecker::StoredCallableEvidence::default(),
    )?;
    assert!(super::super::namespace_auxiliary::read_callable(&evidence)?.is_empty());
    assert!(super::super::namespace_auxiliary::read_warnings(&evidence).is_err());
    assert_eq!(retained.0.as_bytes(), body_bytes);
    verify_unopened_body_selection(&evidence, warnings)?;
    Ok(())
}

/// Keep two valid auxiliary records readable beside a body whose unsupported form must fail only when selected.
fn verify_unopened_body_selection(
    evidence: &[u8],
    warnings: &[incan_frontend::diagnostics::CompileError],
) -> Result<(), Box<dyn std::error::Error>> {
    let value = internal_models::GraphNamespaceValue {
        entry_exit_status_known: true,
        invalid_exit_status: None,
        module: "src/lib.incn".into(),
        interface: b"unopened interface".to_vec(),
        body_ir: b"unsupported executable form".to_vec(),
        lowering_inputs: Vec::new(),
        package_roots: Vec::new(),
        call_reads: Vec::new(),
        call_reads_known: true,
        identity_proof: Vec::new(),
        stored_callable_evidence: evidence.to_vec(),
        package_paths: Vec::new(),
    };
    let warning = super::super::namespace_auxiliary::write_warnings(warnings)?;
    let encoded = internal_models_native::checker_records::encode_graph_namespace_with_warnings(&value, &warning)
        .map_err(|error| format!("{error:?}"))?;
    let namespace = internal_models_native::checker_records::decode_owned_namespace_view(&encoded)
        .map_err(|error| format!("{error:?}"))?;
    let warning = namespace.warnings.ok_or("unrelated invalid body hid the warning")?;
    assert_eq!(
        super::super::namespace_auxiliary::read_warnings(warning.0.as_bytes())?,
        warnings
    );
    assert!(super::super::namespace_auxiliary::read_callable(&namespace.stored_callable_evidence)?.is_empty());
    assert!(internal_models::decode_executable_namespace_frame(&namespace.body_ir.0.as_bytes().to_vec()).is_err());
    Ok(())
}

/// Read compiler-published bodies by position in reverse order and compare them to the complete namespace.
fn verify_indexed_body_rows(bytes: &[u8], output: &GraphBodyOutput) -> Result<(), Box<dyn std::error::Error>> {
    use incan_frontend::typechecker::executable_frames::{
        ExecutableItemDemand, ExecutableItemSupply, GraphExecutableBodyRows, restore_graph_executable_namespace,
    };

    let source = "src/main.incn";
    let row = internal_models::GraphNamespaceValue {
        entry_exit_status_known: true,
        invalid_exit_status: None,
        package_paths: Vec::new(),
        module: source.into(),
        interface: vec![0],
        identity_proof: Vec::new(),
        stored_callable_evidence: Vec::new(),
        body_ir: bytes.to_vec(),
        lowering_inputs: Vec::new(),
        package_roots: Vec::new(),
        call_reads: Vec::new(),
        call_reads_known: true,
    };
    let encoded = internal_models::encode_graph_namespace_value(&row).map_err(|why| format!("{why:?}"))?;
    let view = internal_models::decode_owned_namespace_view(&encoded).map_err(|why| format!("{why:?}"))?;
    let scope = |digest: &str| {
        let value = output.scope_values.get(digest).ok_or("missing selected scope")?;
        super::open_graph_executable_scope(value, source, digest).map_err(String::from)
    };
    let items = items_by_digest(&output.namespaces[0].executable_items);
    let fetch = |demand: ExecutableItemDemand<'_>| {
        Ok(ExecutableItemSupply {
            items: supplied_items(&items, &demand.items.into_iter().cloned().collect::<Vec<_>>())?,
            scope: demand.scope.map(scope).transpose()?,
        })
    };
    let reader = internal_models::prepare_executable_namespace_reader()?;
    let value = internal_models::decode_executable_namespace_view(&reader, &view.body_ir)?;
    let mut complete =
        restore_graph_executable_namespace(value, source, |addresses| supplied_items(&items, addresses), scope)?;
    let scope_count = incan_semantics_core::executable_representation::executable_owner_scopes(&mut complete).count();
    let open = |source| {
        GraphExecutableBodyRows::open(
            &reader,
            &view.body_ir,
            source,
            &complete.module_id,
            complete.bodies.len(),
            scope_count,
        )
    };
    assert!(open("src/other.incn").is_err());
    let indexed = open(source)?;
    assert!(complete.bodies.len() > 1);
    for (position, expected) in complete.bodies.iter().enumerate().rev() {
        assert_eq!(&indexed.body(position, expected, fetch)?, expected);
    }
    let first = &complete.bodies[0];
    assert!(matches!(
        indexed.body(1, first, fetch),
        Err(reason) if reason.contains("omits its selected frame")
    ));
    assert!(indexed.body(complete.bodies.len(), first, fetch).is_err());
    Ok(())
}

/// A namespace's items by the digest its directory names them by.
fn items_by_digest(
    items: &[Vec<u8>],
) -> std::collections::BTreeMap<String, incan_frontend::typechecker::executable_frames::ItemBytes> {
    use sha2::{Digest, Sha256};
    items
        .iter()
        .map(|item| (hex::encode(Sha256::digest(item)), item.as_slice().into()))
        .collect()
}

/// The named items' bytes, in the order named.
fn supplied_items(
    items: &std::collections::BTreeMap<String, incan_frontend::typechecker::executable_frames::ItemBytes>,
    addresses: &[incan_frontend::typechecker::executable_frames::ExecutableItemAddress],
) -> Result<Vec<incan_frontend::typechecker::executable_frames::ItemBytes>, String> {
    addresses
        .iter()
        .map(|address| {
            items
                .get(&address.digest)
                .cloned()
                .ok_or_else(|| "missing namespace item".to_owned())
        })
        .collect()
}

/// A live method with unavailable checked records is a refusal. A restored-only module supplies no census.
fn library_census_preserves_unavailable_owners(root: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    let source = "model Provider:\n    value: int\n    def retained(self) -> int:\n        return self.value\n";
    let tokens = incan_frontend::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let module = incan_frontend::parsed_module::ParsedModule {
        name: "provider".into(),
        path_segments: vec!["provider".into()],
        file_path: root.join("src/provider.incn"),
        physical_import_path: None,
        native_trivia: Vec::new(),
        document_tokens: None,
        source_positions: incan_frontend::diagnostics::SourcePositionIndex::new(source),
        source: source.to_owned(),
        ast: incan_frontend::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?,
        gated_exports: Vec::new(),
    };
    let output_path = root.join(format!("library{}", library_executable_suffix()));
    let mut output = GraphBodyOutput::prepare(Some(output_path.clone()), root.to_owned(), true)?;
    // Withhold the checker records while keeping the concrete method that must be accounted for.
    let no_records = incan_frontend::typechecker::TypeChecker::new();
    output.observe(&module, &no_records, None, &["src/restored.incn".into()], None);
    let restored = root.join("src/restored.incn");
    let indexes = std::collections::BTreeMap::from([(restored.clone(), 0)]);
    output.include_restored_imports(&restored, &indexes, |_| Vec::new())?;
    assert_eq!(output.fallbacks.len(), 1);
    assert_eq!(output.fallbacks[0].name, "retained");
    output.publish(&incan_frontend::checker_records::GraphBodyRecords::default(), None)?;
    let census = std::fs::read(output_path.join(internal_models_native::IMPORT_ORDER_FILE))?;
    let visited = internal_models_native::read_import_closures(&census)?;
    assert_eq!(visited.len(), 1);
    assert!(visited.get("src/provider.incn").is_some_and(Vec::is_empty));
    Ok(())
}

/// Build real checked owner pages from bounded namespaces with a range of executable body sizes.
pub(in crate::frontend) fn checked_body_page_inputs() -> Result<Vec<(String, Vec<u8>)>, Box<dyn std::error::Error>> {
    use std::fmt::Write;

    let mut rows = Vec::new();
    for namespace in 0..8 {
        let mut source = String::new();
        for index in namespace * 48..(namespace + 1) * 48 {
            writeln!(source, "pub def example_{index}(limit: int) -> int:")?;
            writeln!(source, "    mut total = limit + {}", index % 17)?;
            for step in 0..(index % 10 + 1) {
                writeln!(
                    source,
                    "    if total > {step}:\n        total = total - {step}\n    else:\n        total = total + {step}"
                )?;
            }
            writeln!(source, "    return total\n")?;
        }
        let (output, scratch) = attached_output(&source, &format!("decoded-body-working-set-{namespace}"))?;
        std::fs::remove_dir_all(scratch)?;
        for value in output.values {
            let row = internal_models_native::GraphBodyValue {
                identity: value.identity.clone(),
                local: value.local,
                r#final: value.final_value,
                body_ir: value.body_ir,
                item: Vec::new(),
            };
            let encoded = internal_models_native::encode_graph_body_values(std::slice::from_ref(&row))
                .map_err(|why| format!("{why:?}"))?;
            rows.push((row.identity, encoded));
        }
    }
    Ok(rows)
}
