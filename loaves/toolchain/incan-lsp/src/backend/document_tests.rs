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
fn the_lowest_occurrence_priority_names_the_token() -> Result<(), Box<dyn std::error::Error>> {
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

    // The compiler's retained label may differ from its semantic type without changing the selected identity.
    let source = "counted(int)\nrenamed(int)";
    let canonical = identity("counted", 30, 80);
    let mut snapshot = CheckedIdentitySnapshot::default();
    for (name, start) in [("counted", 0), ("renamed", 13)] {
        let token = HirSourceSpan::new(start, start + name.len());
        snapshot.occurrences.push(Occurrence {
            span: token,
            identity: canonical.clone(),
            priority: 0,
            private_function: false,
        });
        let occurrence = checked_identity_at_offset(source, &snapshot, start).ok_or("missing callable identity")?;
        let label = format!("{name}(target: Type[Count]) -> int");
        let hover = super::checked_identity_hover(source, &occurrence, Some(&label));
        let tower_lsp::lsp_types::HoverContents::Markup(markdown) = hover.contents else {
            return Err("the checked hover has no Markdown".into());
        };
        assert!(markdown.value.contains(&label), "{}", markdown.value);
        assert!(
            markdown.value.contains(&canonical.render_compact()),
            "{}",
            markdown.value
        );
        assert!(!markdown.value.contains("Type[int]"));
    }
    Ok(())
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
    use super::{
        graph_navigation::GraphRequest,
        live_documents::{LiveDocuments, resolved},
    };
    use tower_lsp::lsp_types::Url;

    let path = std::env::temp_dir().join("incan-lsp-navigation-fixture.incn");
    let uri = Url::from_file_path(&path).map_err(|()| "the fixture path is not absolute")?;
    let sibling_path = path.with_file_name("incan-lsp-navigation-sibling.incn");
    let sibling = Url::from_file_path(&sibling_path).map_err(|()| "the sibling path is not absolute")?;
    // A buffer is held under its resolved path, also when its file is not on disk.
    let sibling_path = resolved(&sibling_path);
    let mut live = LiveDocuments::default();
    let buffer = live
        .update(&uri, "é = helper()\n".into(), 3, true)
        .ok_or("open was ignored")?;
    live.update(&sibling, "old".into(), 1, true)
        .ok_or("sibling open was ignored")?;
    let snapshot = live.snapshot();
    let request = GraphRequest::for_document(uri.clone(), &buffer, &snapshot).ok_or("missing request")?;
    let hit = serde_json::json!({"id": "d.helper", "name": "helper", "kind": "function", "path": path, "start": 5, "end": 11});
    let location = request
        .definition(std::slice::from_ref(&hit))
        .ok_or("the hit has no location")?;
    assert_eq!((location.range.start.character, location.range.end.character), (4, 10));
    let references = request.references(&[hit.clone(), hit.clone()]);
    assert_eq!(references, [location]);
    let items = request.items(std::slice::from_ref(&hit));
    assert_eq!(items.len(), 1);
    assert!(request.item_ask("incoming", &items[0]).is_some());
    // The pending sibling edit invalidates a reply even before that sibling has any completed analysis.
    live.update(&sibling, "pending".into(), 2, false)
        .ok_or("sibling edit was ignored")?;
    assert!(!live.is_current(&snapshot));
    let pending = live.snapshot();
    let edited = GraphRequest::for_document(uri.clone(), &buffer, &pending).ok_or("missing edited request")?;
    assert_eq!(
        edited.open_sources.get(&sibling_path).map(AsRef::as_ref),
        Some("pending")
    );

    // Closing a pending edit withdraws its source. Delayed didChange and stale warnings cannot restore it.
    live.close(&sibling);
    assert!(!live.is_current(&pending));
    assert!(!live.snapshot().sources().contains_key(&sibling_path));
    assert!(live.update(&sibling, "delayed".into(), 3, false).is_none());
    assert!(!live.warn(&sibling, 3));
    assert!(live.warn(&uri, buffer.revision));
    assert!(!live.warn(&uri, buffer.revision));

    live.close(&uri);
    let reopened = live.update(&uri, "new".into(), 3, true).ok_or("reopen was ignored")?;
    let reopened = GraphRequest::for_document(uri, &reopened, &live.snapshot()).ok_or("missing reopened request")?;
    assert!(reopened.item_ask("incoming", &items[0]).is_none());
    Ok(())
}

/// The text before the cursor counts UTF-16 units, so a character of several bytes before the cursor is no reason to
/// stop, and it holds neither a carriage return nor a byte-order mark.
#[test]
fn the_text_before_the_cursor_follows_the_editor_position() {
    let source = "\u{FEFF}x = \"é😀\" + y\r\n@dec\r\n";
    for (line, character, text) in [
        (0, 1, "x"),
        (0, 6, "x = \"é"),
        (0, 8, "x = \"é😀"),
        (0, 99, "x = \"é😀\" + y"),
        (1, 4, "@dec"),
        (1, 9, "@dec"),
        (9, 0, ""),
    ] {
        let position = tower_lsp::lsp_types::Position::new(line, character);
        assert_eq!(
            super::line_text_before_cursor(source, position),
            text,
            "{line}:{character}"
        );
    }
}
