//! The editor document a checker yields: each occurrence priority on its exact token, the private-function flag, the
//! checked previews and their withholding, and the same document for the same bytes.

use std::path::PathBuf;

use incan_syntax::editor_document::{DocumentState, EditorDocument, Occurrence, PreviewKind};

use super::editor_document;
use crate::diagnostics::SourcePositionIndex;
use crate::parsed_module::ParsedModule;
use crate::typechecker::TypeChecker;
use crate::{lexer, parser};

/// A private function, its call, a local's declaration, a write to it and a read of it, and a public function.
const SOURCE: &str = "def private_helper() -> int:\n    return 1\n\npub def total() -> int:\n    mut count = \
                      private_helper()\n    count = count + 1\n    return count\n";

/// Check `source` as the module `main`: its document, and whether the check passed.
fn document_of(source: &str) -> Result<(EditorDocument, bool), String> {
    let tokens = lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let ast = parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let module = ParsedModule {
        name: "main".into(),
        path_segments: vec!["main".into()],
        file_path: PathBuf::from("main.incn"),
        source_positions: SourcePositionIndex::new(source),
        source: source.to_string(),
        ast,
        gated_exports: Vec::new(),
    };
    let mut checker = TypeChecker::new();
    checker.set_current_module_path(Some(vec!["main".into()]));
    let passed = checker.check_program(&module.ast).is_ok();
    Ok((editor_document(&module, &checker), passed))
}

/// The occurrences exactly on the `nth` appearance of `token` in `source`.
fn on<'a>(document: &'a EditorDocument, source: &str, token: &str, nth: usize) -> Vec<&'a Occurrence> {
    let Some((start, _)) = source.match_indices(token).nth(nth) else {
        return Vec::new();
    };
    document
        .occurrences
        .iter()
        .filter(|occurrence| occurrence.span.start == start && occurrence.span.end == start + token.len())
        .collect()
}

/// A reference, a top-level binding, a write target and a declaration's name each sit on their own token with the
/// priority the editor's lookup order gives them, and only the private function's name is flagged.
#[test]
fn occurrences_keep_the_editor_lookup_order() -> Result<(), String> {
    let (document, passed) = document_of(SOURCE)?;
    assert!(passed);
    assert_eq!(document.state, DocumentState::Checked);
    let declared = on(&document, SOURCE, "private_helper", 0);
    let helper = declared
        .iter()
        .find(|occurrence| occurrence.priority == 1)
        .ok_or_else(|| format!("no binding on the private function's name: {declared:?}"))?;
    assert!(helper.private_function);
    assert_eq!(helper.identity.declaration_name, "private_helper");
    let call = on(&document, SOURCE, "private_helper", 1);
    assert!(
        call.iter()
            .any(|occurrence| occurrence.priority == 0 && occurrence.identity == helper.identity),
        "{call:?}"
    );
    assert!(call.iter().all(|occurrence| !occurrence.private_function));
    let written = on(&document, SOURCE, "count", 1);
    let local = written
        .iter()
        .find(|occurrence| occurrence.priority == 2)
        .ok_or_else(|| format!("no write target on the assignment: {written:?}"))?;
    let read = on(&document, SOURCE, "count", 2);
    assert!(
        read.iter()
            .any(|occurrence| occurrence.priority == 0 && occurrence.identity == local.identity),
        "{read:?}"
    );
    let total = on(&document, SOURCE, "total", 0);
    assert!(!total.is_empty());
    assert!(total.iter().all(|occurrence| !occurrence.private_function));
    assert!(
        document
            .previews
            .iter()
            .any(|preview| preview.kind == PreviewKind::Api && preview.markdown.contains("total"))
    );
    Ok(())
}

/// A module whose check failed keeps the failing checker's occurrences and withholds every checked preview.
#[test]
fn an_authored_document_keeps_facts_and_withholds_previews() -> Result<(), String> {
    let source = "pub def overlay_wrong_type() -> int:\n    return \"wrong\"\n";
    let (document, passed) = document_of(source)?;
    assert!(!passed);
    let authored = document.into_authored();
    assert_eq!(authored.state, DocumentState::Authored);
    assert!(authored.previews.is_empty());
    assert!(!on(&authored, source, "overlay_wrong_type", 0).is_empty());
    Ok(())
}

/// Two checks of the same bytes give byte-identical documents, which read back unchanged.
#[test]
fn the_same_bytes_give_the_same_document() -> Result<(), String> {
    let encode = |document: &EditorDocument| serde_json::to_string(document).map_err(|error| error.to_string());
    let first = encode(&document_of(SOURCE)?.0)?;
    assert_eq!(first, encode(&document_of(SOURCE)?.0)?);
    let decoded: EditorDocument = serde_json::from_str(&first).map_err(|error| error.to_string())?;
    assert_eq!(encode(&decoded)?, first);
    Ok(())
}
