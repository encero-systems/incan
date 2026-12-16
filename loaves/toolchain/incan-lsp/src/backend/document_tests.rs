//! The editor reads the engine's answer: a document only for the bytes the answer checked, the identity under a
//! token by the lowest occurrence priority there, and Loaf completion and hover from the engine's Loaf index.

use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, SemanticSourceTargetKind};
use incan_syntax::editor_document::Occurrence;
use incan_syntax::editor_loaves::{EditorLoaf, EditorLoaves, LoafMember, LoafModule, MemberKind};

use super::{CheckedIdentitySnapshot, checked_identity_at_offset, engine_overlay, loaves};

/// A checked identity of `main`, declared at `start..end`.
fn identity(name: &str, start: usize, end: usize) -> CanonicalSymbolId {
    CanonicalSymbolId::module_declaration(
        vec!["main".into()],
        name,
        SemanticSourceTargetKind::Function,
        HirSourceSpan::new(start, end),
    )
}

/// An answer's document is the editor's only when it describes the bytes the answer's diagnostics were checked from.
#[test]
fn a_document_of_other_bytes_is_not_installed() {
    let document = serde_json::json!({
        "schema": "incan.editor-document/1", "state": "authored", "module_path": ["main"], "source_sha256": "ab12",
        "active_features": [], "parse_context": {"vocab": {}, "dsl_surfaces": {}}, "sources": [],
        "loaves_digest": "d", "occurrences": [], "values": [], "consts": {}, "rusttypes": {}, "rust_symbols": [],
        "rust_calls": [], "previews": [],
    });
    let answer = |digest: &str| serde_json::json!({"source_sha256": digest, "document": document.clone()});
    assert!(engine_overlay::answered_document(&answer("ab12")).is_some());
    assert!(engine_overlay::answered_document(&answer("cd34")).is_none());
    assert!(
        engine_overlay::answered_document(&serde_json::json!({"source_sha256": "ab12", "document": null})).is_none()
    );
}

/// The token under the cursor takes its lowest-priority occurrence; a token without one has no identity.
#[test]
fn the_lowest_occurrence_priority_names_the_token() {
    let source = "x = helper()";
    let token = HirSourceSpan::new(4, 10);
    let occurrence = |priority: u8, name: &str| Occurrence {
        span: token,
        identity: identity(name, 20, 30),
        priority,
        private_function: name == "written",
    };
    let snapshot = CheckedIdentitySnapshot {
        occurrences: vec![occurrence(2, "written"), occurrence(0, "helper")],
        ..CheckedIdentitySnapshot::default()
    };
    let found = checked_identity_at_offset(source, &snapshot, 6)
        .map(|found| (found.identity.declaration_name, found.private_function));
    assert_eq!(found, Some(("helper".to_string(), false)));
    assert!(checked_identity_at_offset(source, &snapshot, 0).is_none());
}

/// Import lines complete a Loaf's keys, modules and members from the engine's index, and hover a member's markdown.
#[test]
fn loaf_imports_complete_and_hover_from_the_engine_index() -> Result<(), Box<dyn std::error::Error>> {
    let member = LoafMember {
        name: "shout".into(),
        kind: MemberKind::Function,
        detail: "public declaration of pub::words.text".into(),
        markdown: Some("```incan\ndef shout(word: str) -> str\n```".into()),
    };
    let loaf = |key: &str, standard_roots: Vec<String>, binding_root: Vec<String>| EditorLoaf {
        key: key.into(),
        name: key.into(),
        version: "1.0.0".into(),
        standard_roots,
        binding_root,
        modules: vec![LoafModule {
            path: vec!["text".into()],
            members: vec![member.clone()],
        }],
        flat_exports: Vec::new(),
    };
    let index = EditorLoaves {
        schema: "incan.editor-loaves/1".into(),
        digest: "d".into(),
        loaves: vec![
            loaf("words", Vec::new(), vec!["pub".into(), "words".into()]),
            loaf("stdlib_text", vec!["text".into()], vec!["std".into()]),
        ],
    };
    let labels = |items: Option<Vec<tower_lsp::lsp_types::CompletionItem>>| {
        items
            .unwrap_or_default()
            .into_iter()
            .map(|item| item.label)
            .collect::<Vec<_>>()
    };
    assert_eq!(labels(loaves::module_completions("from pub::", &index)), ["words"]);
    assert_eq!(labels(loaves::module_completions("from pub::words.", &index)), ["text"]);
    assert_eq!(
        labels(loaves::import_item_completions("from pub::words.text import ", &index)),
        ["shout"]
    );
    assert_eq!(labels(loaves::module_completions("from std.", &index)), ["text"]);
    let source = "from std.text import shout\n";
    let tokens = incan_syntax::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let ast = incan_syntax::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let hover = loaves::import_item_hover(&ast, source, 23, &index).map(|(markdown, _)| markdown);
    assert!(hover.is_some_and(|markdown| markdown.contains("def shout")));
    let module = loaves::import_module_hover(&ast, 6, &index).unwrap_or_default();
    assert!(module.contains("`stdlib_text` 1.0.0"), "{module}");
    let source = "from loaf.std.text import shout\n";
    let tokens = incan_syntax::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let ast = incan_syntax::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    assert!(loaves::import_module_hover(&ast, 16, &index).is_none());
    Ok(())
}

/// Navigation answers map byte ranges to UTF-16 against the open buffer, and a call hierarchy item asks again only at
/// the document version it was prepared in.
#[test]
fn navigation_maps_ranges_and_refuses_stale_items() -> Result<(), Box<dyn std::error::Error>> {
    use super::graph_navigation::GraphRequest;
    use std::collections::HashMap;
    use tower_lsp::lsp_types::Url;

    let path = std::env::temp_dir().join("incan-lsp-navigation-fixture.incn");
    let uri = Url::from_file_path(&path).map_err(|()| "the fixture path is not absolute")?;
    let source = "é = helper()\n".to_string();
    let request = GraphRequest {
        path: path.clone(),
        uri: uri.clone(),
        source: source.clone(),
        version: 3,
        open_sources: HashMap::from([(path.clone(), source.clone())]),
    };
    let hit = serde_json::json!({"id": "d.helper", "name": "helper", "kind": "function", "path": path, "start": 5, "end": 11});
    let location = request
        .definition(std::slice::from_ref(&hit))
        .ok_or("the hit has no location")?;
    assert_eq!((location.range.start.character, location.range.end.character), (4, 10));
    let items = request.items(std::slice::from_ref(&hit));
    assert_eq!(items.len(), 1);
    assert!(request.item_ask("incoming", &items[0]).is_some());
    let edited = GraphRequest {
        path,
        uri,
        source,
        version: 4,
        open_sources: HashMap::new(),
    };
    assert!(edited.item_ask("incoming", &items[0]).is_none());
    Ok(())
}

/// An overload alias is shown with its source name and all checked token signatures.
#[test]
fn overload_hover_shows_token_signatures_and_alias() {
    let group = incan_syntax::editor_document::TypeDirectedCallable {
        name: "safe_cast".into(),
        source_name: "cast".into(),
        degraded: false,
        signatures: vec![
            "cast(target: Type[int]) -> str".into(),
            "cast(target: Type[Positive]) -> Positive".into(),
        ],
    };
    let markdown = super::hovers_and_symbols::type_directed_markdown(&group);
    assert!(markdown.contains("def cast(target: Type[int]) -> str"));
    assert!(markdown.contains("def cast(target: Type[Positive]) -> Positive"));
    assert!(markdown.contains("`safe_cast` is an alias of `cast`"));
}
