//! A keyed namespace page is offered by what the request carries, never by an error turned into absence.

use super::{NamespacePages, SCOPE_SNAPSHOT, names_executable_scopes, read_legacy_namespace};
use incan_frontend::body_ir::{BodyIrContext, ContextModules, ProviderOperationCatalog, build_body_ir_module};
use incan_frontend::typechecker::executable_frames::{ExecutableScopeRecords, encode_graph_executable_namespace};
use incan_frontend::{lexer, parser, typechecker::TypeChecker};
use internal_models_native::checker_records::{decode_owned_namespace_view, encode_graph_namespace_value};

/// A function whose body names a nominal type, so its stored namespace names an executable scope.
const SCOPED: &str = "class Counter:\n    pub value: int\n\ndef total() -> int:\n    return Counter(value=2).value\n";
/// A function whose body names no nominal type.
const PLAIN: &str = "def total() -> int:\n    return 2\n";
const FILE: &str = "lease.incn";

/// Check one source and store its namespace the way the graph route publishes it.
fn keyed_page(source: &str) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let tokens = lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let parsed = parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let owner = vec!["lease".to_owned()];
    let mut checker = TypeChecker::new();
    checker.set_loaves(crate::adapter::fixture_prelude::selected()?);
    checker.set_current_module_path(Some(owner.clone()));
    checker.check_program(&parsed).map_err(|errors| format!("{errors:?}"))?;
    let providers = ProviderOperationCatalog::new();
    let mut module = build_body_ir_module(
        &parsed,
        &owner,
        checker.type_info(),
        &BodyIrContext {
            modules: ContextModules::default(),
            provider_operations: &providers,
            registry_package: None,
            library_package: None,
            include_inline_tests: false,
            stored_callable_contracts: None,
        },
    );
    let scopes = ExecutableScopeRecords::pack(FILE, &mut module)?;
    let graph = internal_models::GraphNamespaceValue {
        module: FILE.into(),
        interface: vec![1],
        body_ir: encode_graph_executable_namespace(FILE, &mut module, &scopes.digests, &scopes.slots)?,
        lowering_inputs: Vec::new(),
        package_roots: Vec::new(),
        call_reads: Vec::new(),
        call_reads_known: true,
        identity_proof: Vec::new(),
        stored_callable_evidence: Vec::new(),
    };
    Ok(encode_graph_namespace_value(&graph).map_err(|why| format!("{why:?}"))?)
}

/// Stage one keyed page in a fresh request directory.
fn request_with(page: &[u8]) -> Result<tempfile::TempDir, Box<dyn std::error::Error>> {
    let request = tempfile::tempdir()?;
    let path = request.path().join(internal_models_native::keyed_namespace_page(FILE));
    std::fs::create_dir_all(path.parent().ok_or("keyed page has no directory")?)?;
    std::fs::write(path, page)?;
    Ok(request)
}

/// The scope directory is read without restoring the body: a scoped namespace names a scope, a plain one none.
#[test]
fn a_stored_namespace_says_whether_it_names_an_executable_scope() -> Result<(), Box<dyn std::error::Error>> {
    for (source, expected) in [(SCOPED, true), (PLAIN, false)] {
        let page = keyed_page(source)?;
        let view = decode_owned_namespace_view(&page).map_err(|why| format!("{why:?}"))?;
        assert_eq!(
            names_executable_scopes(&view.body_ir).map_err(|why| format!("{why:?}"))?,
            expected
        );
    }
    Ok(())
}

/// Without a snapshot in the request, a keyed page that names a scope is not offered. With a snapshot named, the same
/// page goes on to admission and its faults surface as before; a page naming no scope is never held back.
#[test]
fn a_keyed_page_with_scopes_is_offered_only_to_a_request_that_carries_a_snapshot()
-> Result<(), Box<dyn std::error::Error>> {
    let pages = NamespacePages::default();
    let scoped = request_with(&keyed_page(SCOPED)?)?;
    let offered = read_legacy_namespace(&pages, scoped.path(), FILE).map_err(|why| format!("{why:?}"))?;
    assert!(
        offered.is_none(),
        "a scoped keyed page was offered to a request without a snapshot"
    );

    std::fs::write(scoped.path().join(SCOPE_SNAPSHOT), b"not a snapshot")?;
    assert!(
        read_legacy_namespace(&pages, scoped.path(), FILE).is_err(),
        "a request that names a snapshot must reach admission, not be told the page is absent"
    );

    let plain = request_with(&keyed_page(PLAIN)?)?;
    assert!(
        read_legacy_namespace(&pages, plain.path(), FILE).is_err(),
        "a keyed page naming no scope must reach admission without a snapshot"
    );
    Ok(())
}
