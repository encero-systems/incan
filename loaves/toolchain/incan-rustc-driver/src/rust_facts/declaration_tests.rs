//! Origin and reproducibility checks against compiled Rust fixtures.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use incan_frontend::library_manifest::{LibraryManifest, LibraryRustAbi};
use incan_frontend::loaf_index::LoafIndex;
use incan_frontend::rust_abi_cache::{LibraryDeclarationKind, NativeFacts, RustAbiCache, encode_native_facts};
use incan_frontend::typechecker::TypeChecker;
use sha2::{Digest, Sha256};

use super::{RustFactsRequest, RustFactsScope, extract};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
const PATH: &str = "provider_native::native_len";
const OWN: &str = "#[inline(never)] pub fn native_len(input: &str) -> i64 { input.len() as i64 }";
const REEXPORT: &str = "pub use other_native::native_len;";

/// Compile the actual metadata artifact used by the extractor, with the fixture's exact extern bindings.
fn compile(
    rustc: &Path,
    directory: &Path,
    name: &str,
    source: &str,
    externs: &[(String, PathBuf)],
) -> TestResult<PathBuf> {
    fs::create_dir_all(directory)?;
    let input = directory.join("lib.rs");
    let output = directory.join(format!("lib{name}.rlib"));
    fs::write(&input, source)?;
    let mut command = Command::new(rustc);
    command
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

/// Resolve the pinned rustc, which also owns the sysroot in a driver test invocation.
fn rustc_paths() -> TestResult<(PathBuf, PathBuf)> {
    let rustc = std::env::var_os("RUSTC")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("rustc"));
    let output = Command::new(&rustc).args(["--print", "sysroot"]).output()?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned().into());
    }
    Ok((rustc, PathBuf::from(String::from_utf8(output.stdout)?.trim())))
}

/// Identical exported function spellings can select different defining crates. An indexed Loaf's selected
/// re-export preserves its alias and defining crate even when the unit has a native item of its own.
#[test]
fn extracted_declarations_preserve_the_winning_rust_crate() -> TestResult {
    let root = tempfile::tempdir()?;
    let (rustc, sysroot) = rustc_paths()?;
    let own = compile(&rustc, &root.path().join("own"), "provider_native", OWN, &[])?;
    let other = compile(&rustc, &root.path().join("other"), "other_native", OWN, &[])?;
    let facade = compile(
        &rustc,
        &root.path().join("facade"),
        "provider_native",
        REEXPORT,
        &[("other_native".to_owned(), other.clone())],
    )?;
    let own_bytes = extract_provider(&sysroot, own, None)?;
    let indexed_bytes = extract_provider(&sysroot, facade.clone(), Some(other.clone()))?;
    assert_eq!(indexed_bytes, extract_provider(&sysroot, facade, Some(other))?);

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
    let mut abi = LibraryRustAbi::from_items(vec![item]).ok_or("re-export lost the ABI item")?;
    abi.cache_digest = Some(format!("sha256:{:x}", Sha256::digest(&bytes)));
    manifest.rust_abi = Some(abi);
    let record = TypeChecker::new().loaf_install_record("indexed", &manifest);
    let sidecar = manifest.prepare_install_record(&record, true)?;
    let encoded = manifest.to_json_string()?;
    fs::write(directory.join("indexed.incnlib"), &encoded)?;
    fs::write(directory.join("indexed.rustabi"), bytes)?;
    fs::write(
        directory.join("indexed.incnfacts"),
        manifest.encode_loaf_facts(&encoded, Some(sidecar))?,
    )?;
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
    let (rustc, sysroot) = rustc_paths()?;
    let first = compile(&rustc, root.path(), "provider_native", OWN, &[])?;
    let first = extract_provider(&sysroot, first, None)?;
    let second = compile(
        &rustc,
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
    let (rustc, sysroot) = rustc_paths()?;
    let artifact = compile(&rustc, root.path(), "provider_native", source, &[])?;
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
