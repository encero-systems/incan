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
use incan_frontend::library_manifest::{
    LibraryManifest, LibraryRustAbi, RustFactSetFiles, prepare_rust_fact_set, write_rust_fact_set,
};
use incan_frontend::loaf_index::LoafIndex;
use incan_frontend::rust_abi_cache::rust_signature_row;
use incan_frontend::rust_abi_cache::{LibraryDeclarationKind, NativeFacts, NoAdmittedSets, RustAbiCache};
use incan_frontend::typechecker::TypeChecker;
use incan_lang::interop::{RustItemKind, rust_thread_safety_key};
use internal_models_native::library_declaration_rows::library_declaration_semantic_digest;

use super::{RustFactsRequest, RustFactsScope, extract};

pub(super) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
const PATH: &str = "provider_native::native_len";
const OWN: &str = "#[inline(never)] pub fn native_len(input: &str) -> i64 { input.len() as i64 }";
const REEXPORT: &str = "pub use other_native::native_len;";

/// Compile the fixture against the same pinned compiler and sysroot that will read its metadata.
pub(super) fn compile(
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
    let mut command = Command::new(crate::identity::compiler_program(sysroot));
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

/// Get the crate metadata and its set through the same extractor and writer as the toolchain.
fn extract_provider(sysroot: &Path, provider: PathBuf, other: Option<PathBuf>) -> TestResult<RustFactSetFiles> {
    let facts = provider_facts(sysroot, provider, other)?;
    Ok(prepare_rust_fact_set("provider_native", &facts)?)
}

/// Place a prepared set's files at `marker`, in publication order.
fn place(marker: &Path, set: &RustFactSetFiles) -> TestResult {
    for (path, bytes) in RustFactSetFiles::paths(marker).iter().zip(set.contents()) {
        fs::write(path, bytes)?;
    }
    Ok(())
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
    let sparse = root.path().join("sparse.incnlib");
    write_rust_fact_set(&sparse, "rust_facts", &complete)?;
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
    let admitted = root.path().join("admitted.incnlib");
    write_rust_fact_set(&admitted, "rust_facts", &extracted)?;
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
    let text = |path: &Path| path.to_string_lossy().into_owned();
    let described = internal_models_native::UnitRecord {
        kind: "program".into(),
        source: text(&source),
        project_root: text(root),
        source_root: text(root),
        package: "storage_consumer".into(),
        version: "0.1.0".into(),
        profile: "release".into(),
        rust_crates: vec!["storage_provider".into()],
        rust_abi: vec![text(sparse)],
        graph_rust_demand: selected.map(text),
        ..Default::default()
    };
    let unit = UnitDescription::from_record(described, &root.join("main.unit")).map_err(|error| error.message)?;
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
        "{OWN}\npub struct Constants;\nimpl Constants {{ pub const COUNT: i64 = 3; pub const fn value() -> i64 {{ Self::COUNT }} }}\npub const fn count() -> i64 {{ Constants::value() }}\nmod values {{ pub struct Carrier; }}\npub use values::Carrier;\npub trait LocalEvidence {{ type Output; }}\nimpl<T: Copy> LocalEvidence for T {{ type Output = Carrier; }}\npub fn carrier() -> Carrier {{ Carrier }}\npub fn foreign(value: producer_bridge::Value) -> producer_bridge::Value {{ value }}\npub fn waiting() -> impl std::future::Future<Output = i64> + Send {{ async {{ 7 }} }}\npub async fn asynchronous() -> i64 {{ 7 }}\npub fn items() -> impl Iterator<Item = i64> {{ [7].into_iter() }}"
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
    let cache = RustAbiCache::open(&incan_frontend::rust_abi_cache::graph_fact_set(
        &output.with_extension("incngraph"),
    ))?;
    verify_graph_declaration_lookup(&cache, directory, &sysroot, &owner, &output)?;
    for name in ["waiting", "asynchronous", "items"] {
        let selected = cache
            .get_with_origin(&format!("provider_native::{name}"), &NoAdmittedSets)?
            .ok_or("missing opaque-return signature")?;
        let RustItemKind::Function(signature) = &selected.item.kind else {
            return Err("opaque-return item was not a function".into());
        };
        assert_eq!(signature.is_async, name != "items");
        if signature.is_async {
            assert_eq!(signature.return_type, "i64");
        }
    }
    let selected = cache
        .get_with_origin(PATH, &NoAdmittedSets)?
        .ok_or("missing published Rust item")?;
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

/// Confirm that the published lookup carries constants, local evidence and the foreign declaring owner.
fn verify_graph_declaration_lookup(
    cache: &RustAbiCache,
    directory: &Path,
    sysroot: &Path,
    owner: &Path,
    output: &Path,
) -> TestResult {
    assert!(
        cache
            .get_with_origin("provider_native::Constants::COUNT", &NoAdmittedSets)?
            .is_some()
    );
    assert!(
        cache
            .get_with_origin("provider_native::count", &NoAdmittedSets)?
            .is_some()
    );
    let carrier = cache
        .get_with_origin("provider_native::Carrier", &NoAdmittedSets)?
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
        .get("provider_native::LocalEvidence", &NoAdmittedSets)?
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
        .get("provider_native::carrier", &NoAdmittedSets)?
        .ok_or("missing carrier function")?;
    let incan_lang::interop::RustItemKind::Function(function) = function.kind else {
        return Err("carrier is not a Rust function".into());
    };
    assert_eq!(function.return_type, "provider_native::Carrier");
    let foreign = cache
        .get("provider_native::foreign", &NoAdmittedSets)?
        .ok_or("missing foreign carrier function")?;
    let incan_lang::interop::RustItemKind::Function(foreign) = foreign.kind else {
        return Err("foreign carrier is not a Rust function".into());
    };
    assert_eq!(foreign.return_type, "value_owner::Value");
    assert_eq!(foreign.params[0].type_display, "value_owner::Value");
    let path = "provider_native::foreign";
    let raw = cache
        .get_with_origin(path, &NoAdmittedSets)?
        .ok_or("missing foreign declaration")?;
    check_bound_signatures(directory, sysroot, owner, output, &raw)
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
    index.admit_rust_abi_cache(&incan_frontend::rust_abi_cache::graph_fact_set(
        &provider.with_extension("incngraph"),
    ))?;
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
        index.add_rust_fact_cache(
            &BTreeSet::new(),
            Arc::new(RustAbiCache::from_facts("rust_facts", &facts)?),
        );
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
    let cache = RustAbiCache::open(&incan_frontend::rust_abi_cache::graph_fact_set(
        &output.with_extension("incngraph"),
    ))?;
    let item = cache
        .get("provider_derive::Demo", &NoAdmittedSets)?
        .ok_or("missing published derive")?;
    let incan_lang::interop::RustItemKind::Macro(info) = item.kind else {
        return Err("published derive has the wrong Rust item kind".into());
    };
    assert_eq!(info.forms, [incan_lang::interop::RustMacroForm::Derive]);
    let attribute = cache
        .get_with_origin("provider_derive::annotate", &NoAdmittedSets)?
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
    let own_facts = provider_facts(&sysroot, own, None)?;
    let indexed_facts = provider_facts(&sysroot, facade.clone(), Some(other.clone()))?;
    assert_eq!(
        prepare_rust_fact_set("provider_native", &indexed_facts)?,
        extract_provider(&sysroot, facade, Some(other))?
    );

    let names = ["provider_native".to_owned()];
    let mut scoped = LoafIndex::new([])?;
    let incidental = incan_frontend::rust_abi_cache::graph_fact_set(&root.path().join("another_library.incngraph"));
    write_rust_fact_set(&incidental, "another_library", &own_facts)?;
    scoped.admit_rust_abi_cache(&incidental)?;
    scoped.declare_rust_crates(names);
    assert!(scoped.rust_abi_item(PATH).is_none());
    let published = incan_frontend::rust_abi_cache::graph_fact_set(&root.path().join("provider_native.incngraph"));
    place(&published, &prepare_rust_fact_set("provider_native", &own_facts)?)?;
    scoped.admit_rust_abi_cache(&published)?;
    assert!(scoped.rust_abi_item(PATH).is_some());

    let own = RustAbiCache::from_facts("provider_native", &own_facts)?;
    let selected = own.get_with_origin(PATH, &NoAdmittedSets)?.ok_or("own item missing")?;
    let definition = selected.declaration.ok_or("own item lacks its defining crate")?;
    assert_eq!(definition.defining_library, "provider_native");
    assert_eq!(definition.definition.kind, LibraryDeclarationKind::Function);
    assert!(definition.alias.is_none());

    let facade = RustAbiCache::from_facts("provider_native", &indexed_facts)?;
    let selected = facade
        .get_with_origin(PATH, &NoAdmittedSets)?
        .ok_or("re-export missing")?;
    let origin = selected.declaration.ok_or("re-export lacks its defining crate")?;
    assert_eq!(origin.defining_library, "other_native");
    assert_eq!(origin.exporting_library.as_deref(), Some("provider_native"));
    assert_eq!(
        origin.alias.as_ref().map(|key| key.kind),
        Some(LibraryDeclarationKind::Alias)
    );

    let mut index = indexed_loaf(root.path(), selected.item, origin.clone())?;
    index.add_rust_abi_cache(Arc::new(own));
    index.declare_rust_crates(["provider_native".to_owned()]);
    assert!(index.rust_abi_item(PATH).is_some());
    assert_eq!(index.rust_abi_origin(PATH).as_deref(), Some(&origin));
    Ok(())
}

/// Publish an install index with the re-export data the lookup should prefer over the unit's own facet.
fn indexed_loaf(
    directory: &Path,
    item: incan_lang::interop::RustItemMetadata,
    declaration: incan_frontend::rust_abi_cache::NativeDeclaration,
) -> TestResult<LoafIndex> {
    let mut manifest = LibraryManifest::from_checked_exports("indexed", "1.0.0", &[]);
    let public_paths = BTreeSet::from([item.canonical_path.clone()]);
    let mut abi = LibraryRustAbi::from_items(vec![item]).ok_or("re-export lost the ABI item")?;
    abi.binding_paths = public_paths;
    abi.declarations = std::collections::BTreeMap::from([(PATH.to_owned(), declaration)]);
    manifest.rust_abi = Some(abi);
    let native = manifest.prepare_native_records()?;
    let record = TypeChecker::new().loaf_install_record("indexed", &manifest);
    let sidecar = manifest.prepare_install_record(&record, true)?;
    let encoded = manifest.publication_header()?;
    let facts = manifest.prepare_loaf_publication_facts(&encoded, Some(sidecar), None, None, native)?;
    fs::write(directory.join("indexed.incnlib"), &encoded)?;
    fs::write(directory.join("indexed.incnfacts"), facts.receipt)?;
    fs::write(directory.join("indexed.incnrecords"), facts.records)?;
    Ok(LoafIndex::deferred([(
        "indexed".to_owned(),
        "indexed".to_owned(),
        directory.to_owned(),
        false,
    )])?)
}

/// Native declarations reproduce across ordinary body edits and independent extractions of macro-local types.
#[test]
fn rust_extraction_preserves_reproducible_declaration_bytes() -> TestResult {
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
    macro_local_definitions_have_independent_reproducible_facts()?;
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

    let cache = RustAbiCache::from_facts("provider_native", &facts)?;
    for path in ["provider_native::symbol", "provider_native::compile_time_helper"] {
        let selected = cache
            .get_with_origin(path, &NoAdmittedSets)?
            .ok_or_else(|| format!("the private item {path} is not in the cache, so its fence is not checked"))?;
        assert_eq!(
            selected.item.visibility,
            incan_lang::interop::RustVisibility::Restricted
        );
        assert!(
            selected.declaration.is_none(),
            "visibility fence {path} grants declaration access"
        );
    }
    Ok(())
}

/// Two scoped siblings may both enter the API, both remain source-only, or split those reachability routes.
const MACRO_LOCAL: &str = r#"
unsafe extern "C" { pub fn foreign(); }
pub struct Root;
pub trait Bridge<T> {}
pub trait Evidence<T> {}
pub trait PartialEvidence<T> {}
macro_rules! partial {
    (first, $ty:ident) => { impl Root { pub const SCOPED: u8 = 1; pub fn partial() -> $ty { $ty } } };
    (second, $ty:ident) => {};
}
pub struct Dual { pub value: u8 }
pub fn Dual() -> u8 { 1 }
pub mod left { pub struct Shared; }
pub mod right { pub struct Shared; }
pub use left::*;
pub use right::*;
macro_rules! hidden {
    ($carrier:ty, $method:ident) => {
        const _: () = {
            pub struct Twin;
            impl Root { pub fn $method() -> Twin { Twin } }
            impl Bridge<Twin> for Root {}
            impl Evidence<$carrier> for Twin {}
            pub trait Local {}
            impl Local for Twin {}
            impl dyn Local { pub fn native_value(&self) -> $carrier { 0 } }
            pub struct Partial;
            impl PartialEvidence<$carrier> for Partial {}
            partial!($method, Partial);
            pub struct Unreached;
            pub trait OnlySource<T> {}
            impl OnlySource<$carrier> for Unreached {}
        };
    };
}
hidden!(u8, first);
hidden!(u16, second);
"#;

/// Macro-local definitions with one printed path retain both implementation lists and reproduce every stored byte.
fn macro_local_definitions_have_independent_reproducible_facts() -> TestResult {
    // ---- Compiled Rust declarations ----
    let root = tempfile::tempdir()?;
    let sysroot = crate::identity::loaded_test_sysroot()?;
    let artifact = compile(&sysroot, root.path(), "provider_native", MACRO_LOCAL, &[])?;
    let first = provider_facts(&sysroot, artifact.clone(), None)?;
    let reader = super::RustcFacts {
        sysroot: sysroot.clone(),
        target: None,
        externs: vec![("provider_native".into(), artifact.clone())],
        search: Vec::new(),
    };
    let paths = BTreeSet::from([
        "provider_native::foreign".to_owned(),
        "provider_native::Root::SCOPED".to_owned(),
    ]);
    let index = LoafIndex::new([])?;
    let bounded = reader.extract_paths(&paths, &paths, routes_without_names(&index))?;
    assert!(matches!(
        bounded.items.get("provider_native::foreign").map(|item| &item.kind),
        Some(RustItemKind::Function(_))
    ));
    assert!(
        !bounded
            .declarations
            .get("provider_native::foreign")
            .ok_or("missing foreign function declaration")?
            .definition
            .identity
            .contains("|native:")
    );
    assert!(matches!(
        bounded
            .items
            .get("provider_native::Root::SCOPED")
            .map(|item| &item.kind),
        Some(RustItemKind::Constant { .. })
    ));
    let second = provider_facts(&sysroot, artifact, None)?;

    // ---- Declaration identities and lookup authority ----
    for facts in [&first, &second] {
        assert!(!facts.items.contains_key("provider_native::Shared"));
        assert!(matches!(
            facts.items.get("provider_native::Dual").map(|item| &item.kind),
            Some(RustItemKind::Type(_))
        ));
        assert!(!facts.items.contains_key("provider_native::_::Twin"));
        assert!(!facts.items.contains_key("provider_native::_::Partial"));
        assert!(!facts.items.contains_key("provider_native::_::Local"));
        assert!(!facts.items.contains_key("dyn provider_native::_::Local"));
        assert!(facts.declarations.values().any(|declaration| {
            declaration.definition.kind == LibraryDeclarationKind::Function
                && declaration.definition.identity.starts_with("provider_native::Dual|")
        }));
        let twins = facts
            .declarations
            .iter()
            .filter(|(path, declaration)| {
                declaration.definition.kind == LibraryDeclarationKind::Class
                    && declaration.definition.identity.contains("::Twin")
                    && matches!(
                        facts.items.get(*path).map(|item| &item.kind),
                        Some(RustItemKind::Type(_))
                    )
            })
            .collect::<Vec<_>>();
        assert_eq!(twins.len(), 2, "both macro-local definitions must survive");
        assert_ne!(twins[0].1.definition, twins[1].1.definition);
        for (path, _) in &twins {
            assert!(facts.items.contains_key(&rust_thread_safety_key(path)));
        }
        let object_returns = facts
            .items
            .values()
            .filter_map(|item| {
                let RustItemKind::Type(info) = &item.kind else {
                    return None;
                };
                info.methods
                    .iter()
                    .find(|method| method.name == "native_value")
                    .map(|method| method.signature.return_type.as_str())
            })
            .collect::<BTreeSet<_>>();
        assert_eq!(object_returns, BTreeSet::from(["u8", "u16"]));
        let carriers = twins
            .iter()
            .filter_map(|(path, _)| {
                let RustItemKind::Type(info) = &facts.items.get(*path)?.kind else {
                    return None;
                };
                info.implemented_traits
                    .iter()
                    .find(|implementation| implementation.path.ends_with("::Evidence"))
                    .map(|implementation| implementation.type_arguments.clone())
            })
            .collect::<BTreeSet<_>>();
        assert_eq!(
            carriers,
            BTreeSet::from([vec!["u8".to_owned()], vec!["u16".to_owned()]])
        );
    }

    // ---- Reproducible publication bytes ----
    assert!(
        prepare_rust_fact_set("provider_native", &first)? == prepare_rust_fact_set("provider_native", &second)?,
        "repeated extraction must reproduce every publication byte",
    );
    macro_compile_and_analysis_bytes(root.path(), &sysroot)?;
    Ok(())
}

/// The ordinary compile observer and analysis-only observer publish identical bytes from the same source invocation.
fn macro_compile_and_analysis_bytes(root: &Path, sysroot: &Path) -> TestResult {
    let mut expected: Option<Vec<Vec<u8>>> = None;
    for (index, compile) in [true, true, false].into_iter().enumerate() {
        let graph = root.join(format!("macro-{index}.incngraph"));

        // ---- Matched source invocation ----
        let arguments = [
            graph.display().to_string(),
            root.display().to_string(),
            "--sysroot".into(),
            sysroot.display().to_string(),
            "--crate-name=provider_native".into(),
            "--crate-type=rlib".into(),
            "--edition=2024".into(),
            "--out-dir".into(),
            root.display().to_string(),
            root.join("lib.rs").display().to_string(),
        ];
        if compile {
            crate::rust_codegraph::compile(&arguments)?;
        } else {
            crate::rust_codegraph::export(&arguments)?;
        }

        // ---- Lookup authority and retained implementations ----
        let marker = incan_frontend::rust_abi_cache::graph_fact_set(&graph);
        let cache = RustAbiCache::open(&marker)?;
        for path in [
            "provider_native::Shared",
            "provider_native::_::Twin",
            "provider_native::_::Partial",
            "provider_native::_::Local",
            "dyn provider_native::_::Local",
        ] {
            assert!(cache.get(path, &NoAdmittedSets)?.is_none(), "ambiguous lookup: {path}");
        }
        let items = cache.into_items(&NoAdmittedSets)?;
        let full_descriptors = items
            .values()
            .filter(|item| {
                let RustItemKind::Type(info) = &item.kind else {
                    return false;
                };
                info.implemented_traits
                    .iter()
                    .any(|implementation| implementation.path.ends_with("::Evidence"))
            })
            .count();
        assert_eq!(full_descriptors, 2, "one full descriptor per native definition");
        let source_only = items
            .values()
            .filter_map(|item| {
                let RustItemKind::Type(info) = &item.kind else {
                    return None;
                };
                info.implemented_traits
                    .iter()
                    .find(|implementation| implementation.path.ends_with("::OnlySource"))
                    .map(|implementation| implementation.type_arguments.clone())
            })
            .collect::<BTreeSet<_>>();
        assert_eq!(
            source_only,
            BTreeSet::from([vec!["u8".to_owned()], vec!["u16".to_owned()]])
        );
        let partial = items
            .values()
            .filter_map(|item| {
                let RustItemKind::Type(info) = &item.kind else {
                    return None;
                };
                info.implemented_traits
                    .iter()
                    .find(|implementation| implementation.path.ends_with("::PartialEvidence"))
                    .map(|implementation| implementation.type_arguments.clone())
            })
            .collect::<BTreeSet<_>>();
        assert_eq!(partial, BTreeSet::from([vec!["u8".to_owned()], vec!["u16".to_owned()]]));
        let carriers = items
            .values()
            .filter_map(|item| {
                let RustItemKind::Type(info) = &item.kind else {
                    return None;
                };
                info.implemented_traits
                    .iter()
                    .find(|implementation| implementation.path.ends_with("::Evidence"))
                    .map(|implementation| implementation.type_arguments.clone())
            })
            .collect::<BTreeSet<_>>();
        assert_eq!(
            carriers,
            BTreeSet::from([vec!["u8".to_owned()], vec!["u16".to_owned()]])
        );

        // ---- Publication bytes ----
        let bytes = RustFactSetFiles::paths(&marker)
            .iter()
            .map(fs::read)
            .collect::<Result<Vec<_>, _>>()?;
        if let Some(expected) = &expected {
            assert!(*expected == bytes, "compile and analysis must publish the same bytes");
        } else {
            expected = Some(bytes);
        }
    }
    Ok(())
}
