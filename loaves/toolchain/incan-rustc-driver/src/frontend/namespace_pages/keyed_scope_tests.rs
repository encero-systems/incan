//! A keyed namespace page is offered by what the request carries, never by an error turned into absence.

use super::{NamespacePages, RecordAdapterFault, read_legacy_namespace, reads_through_snapshot};
use incan_frontend::body_ir::{BodyIrContext, ContextModules, ProviderOperationCatalog, build_body_ir_module};
use incan_frontend::typechecker::executable_frames::{ExecutableScopeRecords, encode_graph_executable_namespace};
use incan_frontend::{lexer, parser, typechecker::TypeChecker};
use internal_models_native::checker_records::{decode_owned_namespace_view, encode_graph_namespace_value};

/// A function whose body names a nominal type, so its stored namespace names an executable scope.
const SCOPED: &str = "class Counter:\n    pub value: int\n\ndef total() -> int:\n    return Counter(value=2).value\n";
/// A function whose body names no nominal type: it names no scope, but its declaration is a body item.
const PLAIN: &str = "def total() -> int:\n    return 2\n";
/// A module that declares nothing, so its directory names neither a scope nor an item.
const EMPTY: &str = "\"\"\"Nothing declared.\"\"\"\n";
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
    let scopes = ExecutableScopeRecords::pack(FILE, &mut module, None)?;
    let graph = internal_models::GraphNamespaceValue {
        entry_exit_status_known: true,
        invalid_exit_status: None,
        package_paths: Vec::new(),
        module: FILE.into(),
        interface: vec![1],
        body_ir: encode_graph_executable_namespace(FILE, &mut module, &scopes.digests, &scopes.slots, None)?.directory,
        lowering_inputs: Vec::new(),
        package_roots: Vec::new(),
        call_reads: Vec::new(),
        call_reads_known: true,
        identity_proof: Vec::new(),
        stored_callable_evidence: Vec::new(),
    };
    Ok(encode_graph_namespace_value(&graph).map_err(|why| format!("{why:?}"))?)
}

/// The refusal admission gives the page's own interface, which a test page holds as one byte: the error a page that
/// reached admission is refused with, and no earlier step's.
fn admission_refusal(page: &[u8]) -> Result<RecordAdapterFault, Box<dyn std::error::Error>> {
    let view = decode_owned_namespace_view(page).map_err(|why| format!("{why:?}"))?;
    let Err(refusal) = super::namespace_crumb::admit(FILE, &view.identity_proof, view.interface) else {
        return Err("a one-byte interface was admitted".into());
    };
    Ok(RecordAdapterFault::InvalidField(refusal))
}

/// Stage one keyed page in a fresh request directory.
fn request_with(page: &[u8]) -> Result<tempfile::TempDir, Box<dyn std::error::Error>> {
    let request = tempfile::tempdir()?;
    let path = request.path().join(internal_models_native::keyed_namespace_page(FILE));
    std::fs::create_dir_all(path.parent().ok_or("keyed page has no directory")?)?;
    std::fs::write(path, page)?;
    Ok(request)
}

/// The scope and item directories are read without restoring the body: a namespace with a declaration names an item,
/// and one whose body names a nominal type also a scope; a module that declares nothing names neither.
#[test]
fn a_stored_namespace_says_whether_it_reads_through_a_snapshot() -> Result<(), Box<dyn std::error::Error>> {
    for (source, expected) in [(SCOPED, true), (PLAIN, true), (EMPTY, false)] {
        let page = keyed_page(source)?;
        let view = decode_owned_namespace_view(&page).map_err(|why| format!("{why:?}"))?;
        let reads = reads_through_snapshot(&view.body_ir).map_err(|why| format!("{why:?}"))?;
        assert_eq!(reads, expected, "{source}");
    }
    Ok(())
}

/// Without a snapshot in the request, a keyed page that names a scope or an item is not offered. With a snapshot
/// named, the same page goes on to admission and its faults surface as before; a page that names neither is never held
/// back.
#[test]
fn a_keyed_page_with_scopes_or_items_is_offered_only_to_a_request_that_carries_a_snapshot()
-> Result<(), Box<dyn std::error::Error>> {
    let pages = NamespacePages::default();
    for source in [SCOPED, PLAIN] {
        let page = keyed_page(source)?;
        let request = request_with(&page)?;
        let offered = read_legacy_namespace(&pages, request.path(), FILE).map_err(|why| format!("{why:?}"))?;
        assert!(
            offered.is_none(),
            "a keyed page was offered to a request without a snapshot: {source}"
        );
        std::fs::write(
            request.path().join(internal_models::reopen_selection_name()),
            b"not a snapshot",
        )?;
        assert_eq!(
            read_legacy_namespace(&pages, request.path(), FILE).err(),
            Some(admission_refusal(&page)?),
            "a request that names a snapshot must reach admission, not be told the page is absent: {source}"
        );
    }
    let page = keyed_page(EMPTY)?;
    let empty = request_with(&page)?;
    assert_eq!(
        read_legacy_namespace(&pages, empty.path(), FILE).err(),
        Some(admission_refusal(&page)?),
        "a keyed page naming neither a scope nor an item must reach admission without a snapshot"
    );
    Ok(())
}
