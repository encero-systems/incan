//! Origin and reproducibility checks against compiled Rust fixtures.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use incan_driver::check::{CheckOutput, check_unit};
use incan_driver::session::RustFactsSetup;
use incan_driver::unit::UnitDescription;
use incan_frontend::checker_records::GraphBodyRecords;
use incan_frontend::library_manifest::{LibraryManifest, LibraryRustAbi};
use incan_frontend::loaf_index::LoafIndex;
use incan_frontend::rust_abi_cache::rust_signature_row;
use incan_frontend::rust_abi_cache::{LibraryDeclarationKind, NativeFacts, RustAbiCache, encode_native_facts};
use incan_frontend::typechecker::TypeChecker;
use incan_lang::interop::{RustItemKind, rust_thread_safety_key};
use internal_models_native::library_declaration_rows::library_declaration_semantic_digest;
use sha2::{Digest, Sha256};

use super::{RustFactsRequest, RustFactsScope, extract};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
const PATH: &str = "provider_native::native_len";
const OWN: &str = "#[inline(never)] pub fn native_len(input: &str) -> i64 { input.len() as i64 }";
const REEXPORT: &str = "pub use other_native::native_len;";

/// Compile the fixture against the same pinned compiler and sysroot that will read its metadata.
fn compile(
    sysroot: &Path,
    directory: &Path,
    name: &str,
    source: &str,
    externs: &[(String, PathBuf)],
) -> TestResult<PathBuf> {
    fs::create_dir_all(directory)?;
    let input = directory.join("lib.rs");
    let output = directory.join(format!("lib{name}.rlib"));
    fs::write(&input, source)?;
    let mut command = Command::new(sysroot.join("bin/rustc"));
    command
        .arg("--sysroot")
        .arg(sysroot)
        .args(["--edition=2024", "--crate-type=rlib", "--crate-name", name, "-o"])
        .arg(&output)
        .arg(input);
    for (name, path) in externs {
        command.arg("--extern").arg(format!("{name}={}", path.display()));
    }
    let result = command.output()?;
    if !result.status.success() {
        return Err(String::from_utf8_lossy(&result.stderr).into_owned().into());
    }
    Ok(output)
}

/// Get the crate metadata and the read view through the same extractor and codec as the toolchain.
fn extract_provider(sysroot: &Path, provider: PathBuf, other: Option<PathBuf>) -> TestResult<Vec<u8>> {
    let facts = provider_facts(sysroot, provider, other)?;
    Ok(encode_native_facts(&facts)?)
}

/// Run declaration closure against the artifact built by the fixture.
fn provider_facts(sysroot: &Path, provider: PathBuf, other: Option<PathBuf>) -> TestResult<NativeFacts> {
    let mut externs = vec![("provider_native".to_owned(), provider)];
    let mut search = Vec::new();
    if let Some(other) = other {
        search.push(other.parent().ok_or("provider fixture lacks a directory")?.to_owned());
        externs.push(("other_native".to_owned(), other));
    }
    Ok(extract(RustFactsRequest {
        sysroot,
        target: None,
        externs: &externs,
        search: &search,
        scope: RustFactsScope::Crates(BTreeSet::from(["provider_native".to_owned()])),
    })?)
}

/// Complete an admitted public Rust signature's missing storage from the selected archive, then check the same source.
#[test]
fn sparse_public_rust_facts_demand_only_missing_storage() -> TestResult {
    let root = tempfile::tempdir()?;
    let sysroot = crate::identity::loaded_test_sysroot()?;
    let path = "storage_provider::Carrier";
    let artifact = compile(
        &sysroot,
        root.path(),
        "storage_provider",
        "mod private { pub struct Carrier(i64); } pub use private::Carrier;",
        &[],
    )?;
    let reader = super::RustcFacts {
        sysroot,
        target: None,
        externs: vec![("storage_provider".into(), artifact)],
        search: Vec::new(),
    };
    let authored = BTreeSet::from([path.to_owned(), "std::marker::Send".into(), "std::marker::Sync".into()]);
    let mut index = LoafIndex::new([])?;
    let mut complete = reader.extract_paths(&authored, &authored, routes_without_names(&index))?;
    let owner = complete.items.get(path).ok_or("missing public item")?;
    let key = rust_thread_safety_key(owner.definition_path.as_deref().unwrap_or(path));
    assert!(matches!(
        complete.items.remove(&key).map(|item| item.kind),
        Some(RustItemKind::ThreadSafety(_))
    ));
    complete.declarations.remove(&key);
    let sparse = root.path().join("sparse.rustabi");
    fs::write(&sparse, encode_native_facts(&complete)?)?;
    index.admit_rust_abi_cache(&sparse)?;

    let missing =
        crate::rust_record_export::uncovered_storage_paths(&index, &authored, &BTreeSet::new(), &reader.externs);
    assert_eq!(missing, BTreeSet::from([rust_thread_safety_key(path)]));
    let extracted = reader.extract_paths(&missing, &authored, routes_without_names(&index))?;
    assert!(matches!(
        extracted.items.get(&key).map(|item| &item.kind),
        Some(RustItemKind::ThreadSafety(_))
    ));
    assert!(
        !extracted.items.contains_key(path),
        "already admitted public item was extracted again"
    );
    let admitted = root.path().join("admitted.rustabi");
    fs::write(&admitted, encode_native_facts(&extracted)?)?;
    index.admit_rust_abi_cache(&admitted)?;
    assert!(
        crate::rust_record_export::uncovered_storage_paths(&index, &authored, &BTreeSet::new(), &reader.externs)
            .is_empty()
    );

    let refused = check_storage(root.path(), &sparse, None)?;
    assert_eq!(refused.exit_code, 1);
    let json = refused.json.ok_or("no structured missing storage diagnostic")?;
    assert!(json.contains("INCAN-T0138"), "{json}");
    let message = refused.human_message.ok_or("no missing storage diagnostic")?;
    assert!(
        message.contains("evidence for `storage_provider::Carrier` is missing"),
        "{message}"
    );
    assert!(!message.contains("does not implement"), "{message}");
    assert_eq!(check_storage(root.path(), &sparse, Some(&admitted))?.exit_code, 0);
    Ok(())
}

/// The native ABI distinguishes lexical scopes that rustc uses to select different trait implementations.
#[test]
fn scoped_trait_implementation_records_match_both_rust_routes() -> TestResult {
    let root = tempfile::tempdir()?;
    let directory = root.path();
    let sysroot = crate::identity::loaded_test_sysroot()?;
    let input = directory.join("lib.rs");
    fs::write(&input, include_str!("../fixtures/abi_trait_scopes.rs"))?;
    let mut receipts = Vec::new();
    for (name, route) in [
        ("analysis", crate::rust_codegraph::export as fn(&[String]) -> TestResult),
        ("compile", crate::rust_codegraph::compile),
    ] {
        let graph = directory.join(format!("{name}.incngraph"));
        route(&[
            graph.display().to_string(),
            directory.display().to_string(),
            "--sysroot".into(),
            sysroot.display().to_string(),
            "--crate-name=trait_facts".into(),
            "--crate-type=rlib".into(),
            "--edition=2024".into(),
            "--out-dir".into(),
            directory.display().to_string(),
            input.display().to_string(),
        ])?;
        receipts.push(graph.with_extension("incngraph.rustabi"));
    }
    let [analysis, compiled] = receipts.as_slice() else {
        return Err("expected one ABI for each Rust route".into());
    };
    assert!(fs::read(analysis)? == fs::read(compiled)?);
    let cache = RustAbiCache::open(compiled)?;
    let carrier = cache.get("trait_facts::Carrier")?.ok_or("missing Carrier trait")?;
    let RustItemKind::Trait(carrier) = carrier.kind else {
        return Err("Carrier had no Rust trait record".into());
    };
    assert_eq!(carrier.implementations.len(), 2);

    let mut owners = BTreeSet::new();
    for template in &carrier.implementations {
        let [binding] = template.associated_type_bindings.as_slice() else {
            return Err("Carrier implementation had no unique associated output".into());
        };
        let (path, _) = binding
            .value_path
            .split_once('<')
            .ok_or("missing output type arguments")?;
        assert!(owners.insert(path));
        let hidden = cache
            .get_with_origin(path)?
            .ok_or("associated type lost its own declaration")?;
        assert_eq!(hidden.item.visibility, incan_lang::interop::RustVisibility::Restricted);
        let origin = hidden.declaration.ok_or("associated type lost its native identity")?;
        assert_eq!(origin.definition.identity, path);
        let RustItemKind::Type(hidden) = hidden.item.kind else {
            return Err("associated type had no Rust type record".into());
        };
        let witnesses = hidden
            .implemented_traits
            .iter()
            .filter(|implementation| implementation.path == "trait_facts::Witness")
            .collect::<Vec<_>>();
        let [witness] = witnesses.as_slice() else {
            return Err("expected one Witness implementation for the exact associated output".into());
        };
        assert_eq!(witness.self_type, binding.value_path);
        assert!(witness.definition.is_some());
        assert_eq!(witness.type_arguments, [template.self_type.as_str()]);
        assert_eq!(witness.bounds, template.bounds);
    }
    assert_eq!(owners.len(), 2);
    Ok(())
}

/// Keep fixture extraction bounded to the requested paths without expanding type name indexes.
fn routes_without_names(index: &LoafIndex) -> super::TypeRouteDemand<'_> {
    super::TypeRouteDemand {
        index,
        types: BTreeSet::new(),
        missing: BTreeSet::new(),
    }
}

/// Use the normal source check to distinguish a sparse public record from an admitted storage extraction.
fn check_storage(root: &Path, sparse: &Path, selected: Option<&Path>) -> TestResult<CheckOutput> {
    let source = root.join("main.incn");
    fs::write(
        &source,
        "from rust::std::marker import Send, Sync\nfrom rust::storage_provider import Carrier\n\ntype Shared = rusttype Carrier with Send, Sync\n\ndef main() -> None:\n    println(9)\n",
    )?;
    let described = serde_json::json!({
        "schema": "incan.unit/1", "source": source, "project_root": root, "source_root": root,
        "package": "storage_consumer", "version": "0.1.0", "profile": "release",
        "declared_features": [], "active_features": [], "loaves": [], "rust_crates": ["storage_provider"],
        "contract_models": [], "c_headers": [], "externs": [], "search": [], "rust_abi": [sparse],
        "graph_rust_witnesses": selected,
    });
    let unit = UnitDescription::parse(described.to_string().as_bytes(), &root.join("main.unit.json"))
        .map_err(|error| error.message)?;
    let rust = RustFactsSetup {
        caches: vec![sparse.to_path_buf()],
        local_headers: None,
    };
    let (report, _) = check_unit(&unit, &rust, GraphBodyRecords::default()).map_err(|error| error.message)?;
    Ok(report)
}

/// A checked graph and its published lookup share signature meaning and never require a producer-only re-export.
#[test]
fn rust_graph_declarations_share_published_signatures() -> TestResult {
    let root = tempfile::tempdir()?;
    let directory = root.path();
    let sysroot = crate::identity::loaded_test_sysroot()?;
    let owner = directory.join("owner");
    let value = compile(&sysroot, &owner, "value_owner", "pub struct Value;", &[])?;
    let bridge = compile(
        &sysroot,
        &directory.join("bridge"),
        "producer_bridge",
        "pub use value_owner::Value;",
        &[("value_owner".into(), value)],
    )?;
    let input = directory.join("lib.rs");
    let output = directory.join("provider_native.incngraph");
    let source = format!(
        "{OWN}\npub struct Constants;\nimpl Constants {{ pub const COUNT: i64 = 3; pub const fn value() -> i64 {{ Self::COUNT }} }}\npub const fn count() -> i64 {{ Constants::value() }}\nmod values {{ pub struct Carrier; }}\npub use values::Carrier;\npub trait LocalEvidence {{ type Output; }}\nimpl<T: Copy> LocalEvidence for T {{ type Output = Carrier; }}\npub fn carrier() -> Carrier {{ Carrier }}\npub fn foreign(value: producer_bridge::Value) -> producer_bridge::Value {{ value }}"
    );
    fs::write(&input, source)?;
    crate::rust_codegraph::export(&[
        output.display().to_string(),
        directory.display().to_string(),
        "--sysroot".into(),
        sysroot.display().to_string(),
        "--crate-name=provider_native".into(),
        "--crate-type=rlib".into(),
        "--edition=2024".into(),
        format!("--extern=producer_bridge={}", bridge.display()),
        format!("-Ldependency={}", owner.display()),
        input.display().to_string(),
    ])?;
    let cache = RustAbiCache::open(&output.with_extension("incngraph.rustabi"))?;
    assert!(cache.get_with_origin("provider_native::Constants::COUNT")?.is_some());
    assert!(cache.get_with_origin("provider_native::count")?.is_some());
    let carrier = cache
        .get_with_origin("provider_native::Carrier")?
        .ok_or("missing published Rust carrier")?;
    assert_eq!(carrier.item.visibility, incan_lang::interop::RustVisibility::Public);
    assert!(carrier.item.definition_path.is_none());
    let RustItemKind::Type(info) = carrier.item.kind else {
        return Err("published carrier has no type metadata".into());
    };
    let template = info
        .implemented_traits
        .iter()
        .find(|item| item.path == "provider_native::LocalEvidence")
        .ok_or("carrier did not retain the blanket implementation")?;
    let evidence = cache
        .get("provider_native::LocalEvidence")?
        .ok_or("missing published trait")?;
    let RustItemKind::Trait(evidence) = evidence.kind else {
        return Err("published evidence is not a trait".into());
    };
    assert!(evidence.implementations.contains(template));
    assert_eq!(
        template.associated_type_bindings[0].value_path,
        "provider_native::Carrier"
    );
    let function = cache
        .get("provider_native::carrier")?
        .ok_or("missing carrier function")?;
    let incan_lang::interop::RustItemKind::Function(function) = function.kind else {
        return Err("carrier is not a Rust function".into());
    };
    assert_eq!(function.return_type, "provider_native::Carrier");
    let foreign = cache
        .get("provider_native::foreign")?
        .ok_or("missing foreign carrier function")?;
    let incan_lang::interop::RustItemKind::Function(foreign) = foreign.kind else {
        return Err("foreign carrier is not a Rust function".into());
    };
    assert_eq!(foreign.return_type, "value_owner::Value");
    assert_eq!(foreign.params[0].type_display, "value_owner::Value");
    let path = "provider_native::foreign";
    let raw = cache.get_with_origin(path)?.ok_or("missing foreign declaration")?;
    check_bound_signatures(directory, &sysroot, &owner, &output, &raw)?;
    let selected = cache.get_with_origin(PATH)?.ok_or("missing published Rust item")?;
    let declaration = selected.declaration.ok_or("missing published declaration origin")?;
    let row = rust_signature_row(&declaration, &selected.item)?;
    let digest = hex::encode(library_declaration_semantic_digest(&declaration.definition, row)?);
    let artifact = incan_codegraph::artifact::GraphArtifact::decode(&fs::read(output)?)?;
    let records = artifact.records(directory, "declaration")?;
    let emitted = records
        .iter()
        .filter(|record| record["name"] == "native_len")
        .collect::<Vec<_>>();
    let [record] = emitted.as_slice() else {
        return Err("expected one graph declaration for the published Rust item".into());
    };
    let (path, signature) = declaration
        .definition
        .identity
        .split_once('|')
        .ok_or("missing signature in item key")?;
    assert_eq!(path, PATH);
    assert_eq!(record["stable_identity"]["signature"], signature);
    assert_eq!(
        record["stable_identity"]["origin"]["path"],
        serde_json::json!(["provider_native", "native_len"])
    );
    let canonical = incan_semantics_core::body_ir::rust_item_identity(path).ok_or("missing checked Rust identity")?;
    let canonical = incan_driver::inspect::codegraph::codegraph_canonical_identity(&canonical);
    assert_eq!(record["canonical_identity"], serde_json::to_value(canonical)?);
    assert_eq!(record["semantic_digest"], digest);
    let mut index = LoafIndex::default();
    index.add_rust_abi_cache(Arc::new(cache));
    index.capture_rust_lookup_witnesses(&Default::default());
    let (_, witness) = index
        .validate_rust_lookups([PATH])
        .next()
        .ok_or("missing Rust witness")?;
    let witness = witness?;
    assert_eq!(witness.definition_digest.as_deref(), Some(digest.as_str()));
    assert_eq!(
        witness.identity.as_deref(),
        Some(format!("{}::[rust-value:{digest}]", declaration.definition.identity).as_str()),
    );
    let carrier = records
        .iter()
        .find(|record| record["name"] == "Carrier")
        .ok_or("missing re-exported carrier declaration in the graph")?;
    assert_eq!(
        carrier["canonical_identity"]["origin"]["path"],
        serde_json::json!(["provider_native", "Carrier"])
    );
    check_published_derive_macro(directory, &sysroot)
}

/// A separately bound crate may witness the type even though the provider never loaded it.
fn check_bound_signatures(
    directory: &Path,
    sysroot: &Path,
    owner: &Path,
    provider: &Path,
    raw: &incan_frontend::rust_abi_cache::NativeLookup,
) -> TestResult {
    let value = owner.join("libvalue_owner.rlib");
    let mut externs = vec![("value_owner".into(), value.clone())];
    for name in ["z_bridge", "a_bridge"] {
        let artifact = compile(
            sysroot,
            &directory.join(name),
            name,
            "pub use value_owner::Value as Reached; pub use value_owner::Value as Other;",
            &[("value_owner".into(), value.clone())],
        )?;
        externs.push((name.into(), artifact));
    }
    let mut index = LoafIndex::new([])?;
    index.admit_rust_abi_cache(&provider.with_extension("incngraph.rustabi"))?;
    let path = "provider_native::foreign";
    for (bindings, expected) in [
        (vec!["value_owner", "z_bridge"], "value_owner::Value"),
        (vec!["z_bridge", "a_bridge"], "a_bridge::Other"),
        (vec![], "value_owner::Value"),
    ] {
        let binding_names = bindings.into_iter().map(str::to_owned).collect::<BTreeSet<_>>();
        let mut reader = super::RustcFacts {
            sysroot: sysroot.to_owned(),
            target: None,
            externs: externs.clone(),
            search: vec![owner.to_owned()],
        };
        reader.externs.retain(|(name, _)| binding_names.contains(name));
        index.bind_rust_crates(
            reader
                .externs
                .iter()
                .map(|(name, root)| (name.as_str(), root.as_path())),
        );
        let facts = reader.extract_paths(
            &BTreeSet::new(),
            &BTreeSet::new(),
            super::TypeRouteDemand {
                index: &index,
                missing: binding_names,
                types: BTreeSet::new(),
            },
        )?;
        let encoded = encode_native_facts(&facts)?;
        index.add_rust_fact_cache(&BTreeSet::new(), Arc::new(RustAbiCache::decode_owned(encoded)?));
        let absent = "provider_native::Missing";
        let selected = index.rust_abi_records([path, absent, path]).collect::<Vec<_>>();
        let [(first_path, Some(first)), (absent_path, None), (last_path, Some(last))] = selected.as_slice() else {
            return Err("selected Rust records lost a row or admitted the absent path".into());
        };
        assert_eq!((*first_path, *absent_path, *last_path), (path, absent, path));
        for selected in [first, last] {
            assert_eq!(selected.declaration, raw.declaration);
            assert_eq!(
                selected.signature_row()?.ok_or("missing selected signature")?.signature,
                raw.signature_row()?.ok_or("missing defining signature")?.signature,
            );
            let RustItemKind::Function(function) = &selected.item.kind else {
                return Err("bound carrier is not a Rust function".into());
            };
            assert_eq!(function.return_type, expected);
            assert_eq!(function.params[0].type_display, expected);
        }
    }
    Ok(())
}

/// A derive appears in the source analysis under its exported macro name and form.
fn check_published_derive_macro(directory: &Path, sysroot: &Path) -> TestResult {
    let input = directory.join("derive.rs");
    let output = directory.join("provider_derive.incngraph");
    fs::write(
        &input,
        "extern crate proc_macro;
         use proc_macro::TokenStream;
         /// Export a derive under a different name from its Rust implementation.
         #[proc_macro_derive(Demo)]
         pub fn derive_demo(_: TokenStream) -> TokenStream { TokenStream::new() }
         /// Preserve an attributed item when this macro is invoked.
         #[proc_macro_attribute]
         pub fn annotate(_: TokenStream, input: TokenStream) -> TokenStream { input }",
    )?;
    crate::rust_codegraph::export(&[
        output.display().to_string(),
        directory.display().to_string(),
        "--sysroot".into(),
        sysroot.display().to_string(),
        "--crate-name=provider_derive".into(),
        "--crate-type=proc-macro".into(),
        "--edition=2024".into(),
        input.display().to_string(),
    ])?;
    let cache = RustAbiCache::open(&output.with_extension("incngraph.rustabi"))?;
    let item = cache.get("provider_derive::Demo")?.ok_or("missing published derive")?;
    let incan_lang::interop::RustItemKind::Macro(info) = item.kind else {
        return Err("published derive has the wrong Rust item kind".into());
    };
    assert_eq!(info.forms, [incan_lang::interop::RustMacroForm::Derive]);
    let attribute = cache
        .get_with_origin("provider_derive::annotate")?
        .and_then(|lookup| lookup.declaration)
        .ok_or("missing published attribute declaration")?;
    assert_eq!(attribute.definition.identity, "provider_derive::annotate");
    Ok(())
}

/// Identical exported function spellings can select different defining crates. An indexed Loaf's selected
/// re-export preserves its alias and defining crate even when the unit has a native item of its own.
#[test]
fn extracted_declarations_preserve_the_winning_rust_crate() -> TestResult {
    let root = tempfile::tempdir()?;
    let sysroot = crate::identity::loaded_test_sysroot()?;
    let own = compile(&sysroot, &root.path().join("own"), "provider_native", OWN, &[])?;
    let other = compile(&sysroot, &root.path().join("other"), "other_native", OWN, &[])?;
    let facade = compile(
        &sysroot,
        &root.path().join("facade"),
        "provider_native",
        REEXPORT,
        &[("other_native".to_owned(), other.clone())],
    )?;
    let own_bytes = extract_provider(&sysroot, own, None)?;
    let indexed_bytes = extract_provider(&sysroot, facade.clone(), Some(other.clone()))?;
    assert_eq!(indexed_bytes, extract_provider(&sysroot, facade, Some(other))?);

    let names = ["provider_native".to_owned()];
    let mut scoped = LoafIndex::new([])?;
    let incidental = root.path().join("another_library.incngraph.rustabi");
    fs::write(&incidental, &own_bytes)?;
    scoped.admit_rust_abi_cache(&incidental)?;
    scoped.declare_rust_crates(names);
    assert!(scoped.rust_abi_item(PATH).is_none());
    let published = root.path().join("provider_native.incngraph.rustabi");
    fs::write(&published, &own_bytes)?;
    scoped.admit_rust_abi_cache(&published)?;
    assert!(scoped.rust_abi_item(PATH).is_some());

    let own = RustAbiCache::decode_owned(own_bytes)?;
    let selected = own.get_with_origin(PATH)?.ok_or("own item missing")?;
    let definition = selected.declaration.ok_or("own item lacks its defining crate")?;
    assert_eq!(definition.defining_library, "provider_native");
    assert_eq!(definition.definition.kind, LibraryDeclarationKind::Function);
    assert!(definition.alias.is_none());

    let facade = RustAbiCache::decode(&indexed_bytes)?;
    let selected = facade.get_with_origin(PATH)?.ok_or("re-export missing")?;
    let origin = selected.declaration.ok_or("re-export lacks its defining crate")?;
    assert_eq!(origin.defining_library, "other_native");
    assert_eq!(origin.exporting_library.as_deref(), Some("provider_native"));
    assert_eq!(
        origin.alias.as_ref().map(|key| key.kind),
        Some(LibraryDeclarationKind::Alias)
    );

    let mut index = indexed_loaf(root.path(), indexed_bytes, selected.item)?;
    index.add_rust_abi_cache(Arc::new(own));
    index.declare_rust_crates(["provider_native".to_owned()]);
    assert!(index.rust_abi_item(PATH).is_some());
    assert_eq!(index.rust_abi_origin(PATH).as_deref(), Some(&origin));
    Ok(())
}

/// Publish an install index with the re-export data the lookup should prefer over the unit's own facet.
fn indexed_loaf(
    directory: &Path,
    bytes: Vec<u8>,
    item: incan_lang::interop::RustItemMetadata,
) -> TestResult<LoafIndex> {
    let mut manifest = LibraryManifest::from_checked_exports("indexed", "1.0.0", &[]);
    let public_paths = BTreeSet::from([item.canonical_path.clone()]);
    let mut abi = LibraryRustAbi::from_items(vec![item]).ok_or("re-export lost the ABI item")?;
    abi.binding_paths = public_paths;
    abi.cache_digest = Some(format!("sha256:{:x}", Sha256::digest(&bytes)));
    manifest.rust_abi = Some(abi);
    let record = TypeChecker::new().loaf_install_record("indexed", &manifest);
    let sidecar = manifest.prepare_install_record(&record, true)?;
    let encoded = manifest.publication_header()?;
    let facts = manifest.prepare_loaf_facts(&encoded, Some(sidecar))?;
    fs::write(directory.join("indexed.incnlib"), &encoded)?;
    fs::write(directory.join("indexed.rustabi"), bytes)?;
    fs::write(directory.join("indexed.incnfacts"), facts.receipt)?;
    fs::write(directory.join("indexed.incnrecords"), facts.records)?;
    Ok(LoafIndex::deferred([(
        "indexed".to_owned(),
        "indexed".to_owned(),
        directory.to_owned(),
        false,
    )])?)
}

/// An implementation-only edit to a non-inlined function has no consumer-observable body or signature change.
#[test]
fn rust_extraction_ignores_a_non_inlined_body_edit() -> TestResult {
    let root = tempfile::tempdir()?;
    let sysroot = crate::identity::loaded_test_sysroot()?;
    let first = compile(&sysroot, root.path(), "provider_native", OWN, &[])?;
    let first = extract_provider(&sysroot, first, None)?;
    let second = compile(
        &sysroot,
        root.path(),
        "provider_native",
        &OWN.replace("as i64", "as i64 + 1"),
        &[],
    )?;
    assert_eq!(first, extract_provider(&sysroot, second, None)?);
    Ok(())
}

/// A symbol-only private call is an edge without body content. CTFE adds an edge only when a consumer can use it.
#[test]
fn rust_extraction_follows_only_consumer_observable_private_bodies() -> TestResult {
    let source = "
        #[inline(never)] fn symbol() -> i64 { 7 }
        #[inline(never)] fn unreachable() -> i64 { 8 }
        #[inline(never)] const fn compile_time_helper() -> i64 { 9 }
        #[inline(never)] const fn runtime_const_helper() -> i64 { 10 }
        #[inline(never)] pub fn plain() -> i64 { unreachable() }
        /// A downstream instantiation can call private native symbols.
        pub fn generic<T>() -> i64 { symbol() + runtime_const_helper() }
        #[inline] pub fn inlined() -> i64 { symbol() }
        /// A downstream const evaluation can execute a private const body.
        pub const fn compile_time() -> i64 { compile_time_helper() }
    ";
    let root = tempfile::tempdir()?;
    let sysroot = crate::identity::loaded_test_sysroot()?;
    let artifact = compile(&sysroot, root.path(), "provider_native", source, &[])?;
    let facts = provider_facts(&sysroot, artifact, None)?;

    let definition = |name| {
        let name = format!("provider_native::{name}|");
        facts
            .declarations
            .values()
            .find(|row| row.definition.identity.starts_with(&name))
    };
    for name in ["generic", "inlined", "compile_time", "compile_time_helper"] {
        assert!(definition(name).is_some_and(|row| row.body_digest.is_some()), "{name}");
    }
    for name in ["plain", "symbol", "runtime_const_helper"] {
        assert!(definition(name).is_some_and(|row| row.body_digest.is_none()), "{name}");
    }
    assert!(definition("unreachable").is_none());
    let generic = definition("generic").ok_or("generic definition missing")?;
    let symbol = definition("symbol").ok_or("symbol dependency missing")?;
    assert!(generic.references.contains(&symbol.definition));

    // The change gives a consumer new MIR without changing the selected signature.
    let updated = source.replace(
        "symbol() + runtime_const_helper()",
        "symbol() + runtime_const_helper() + 1",
    );
    let artifact = compile(&sysroot, root.path(), "provider_native", &updated, &[])?;
    let edited = provider_facts(&sysroot, artifact, None)?;
    let path = "provider_native::generic";
    let updated = edited
        .declarations
        .get(path)
        .ok_or("edited generic definition missing")?;
    assert_eq!(generic.definition, updated.definition);
    assert_eq!(generic.references, updated.references);
    assert_ne!(generic.body_digest, updated.body_digest);
    let original_item = facts.items.get(path).ok_or("original generic signature missing")?;
    let updated_item = edited.items.get(path).ok_or("edited generic signature missing")?;
    let original_signature = rust_signature_row(generic, original_item)?;
    let updated_signature = rust_signature_row(updated, updated_item)?;
    assert_eq!(
        library_declaration_semantic_digest(&generic.definition, original_signature)?,
        library_declaration_semantic_digest(&updated.definition, updated_signature)?,
    );

    // The bakery receives the same audited body digests the extractor selected from rustc.
    let records = root.path().join("records");
    let requested = BTreeSet::from(["provider_native".to_owned()]);
    incan_frontend::library_manifest::write_rust_library_records(&records, &requested, &facts)?;
    let published = records.join("provider_native").join("provider_native.incnlib");
    let (mut set, marker) = incan_frontend::library_manifest::fact_set::PublishedFactSet::from_publication(&published)?;
    for (name, body_visible) in [
        ("generic", true),
        ("inlined", true),
        ("compile_time", true),
        ("plain", false),
    ] {
        let address = incan_frontend::library_manifest::select_rust_declaration(&mut set, &marker.name, name)?
            .ok_or_else(|| format!("published Rust name `{name}` has no declaration key"))?;
        let value = set.read(&address)?.ok_or("published Rust declaration is absent")?;
        let selected = definition(name).ok_or("Rust declaration is absent from extraction")?;
        let row =
            internal_models_native::library_declaration_rows::decode_library_declaration(&selected.definition, &value)?;
        assert_eq!(row.language, "rust");
        assert_eq!(row.library, "provider_native");
        assert_eq!(row.body_digest, selected.body_digest);
        assert_eq!(row.body_digest.is_some(), body_visible);
        assert_eq!(row.references, selected.references);
    }

    let cache = RustAbiCache::decode_owned(encode_native_facts(&facts)?)?;
    for path in ["provider_native::symbol", "provider_native::compile_time_helper"] {
        if let Some(selected) = cache.get_with_origin(path)? {
            assert_eq!(
                selected.item.visibility,
                incan_lang::interop::RustVisibility::Restricted
            );
            assert!(
                selected.declaration.is_none(),
                "visibility fence {path} grants declaration access"
            );
        }
    }
    Ok(())
}
