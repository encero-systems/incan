//! Graph-backed code actions: an import for an unknown name that exactly one public declaration of a project module
//! has, as the engine's export records it. The candidate comes from the export, never from searching source text.

use tower_lsp::lsp_types::{
    CodeAction, CodeActionKind, CodeActionOrCommand, Diagnostic, Position, Range, TextEdit, Url, WorkspaceEdit,
};

use super::live_documents::{file_path, resolved};
use super::{Declaration, HashMap, Program, span_to_range};

/// The name an unknown-symbol diagnostic reports.
pub(super) fn unknown_symbol(diagnostic: &Diagnostic) -> Option<&str> {
    let reported = diagnostic.message.strip_prefix("Unknown symbol '")?;
    let (name, _) = reported.split_once('\'')?;
    (!name.is_empty()).then_some(name)
}

/// The edit importing `name` from `module`: a line after the document's last top-level import, or at its top.
pub(super) fn import_edit(source: &str, ast: Option<&Program>, module: &str, name: &str) -> TextEdit {
    let line = ast
        .and_then(|ast| {
            ast.declarations
                .iter()
                .filter(|declaration| matches!(declaration.node, Declaration::Import(_)))
                .map(|declaration| declaration.span.end)
                .max()
        })
        .map_or(0, |end| {
            let last = end.saturating_sub(1);
            span_to_range(source, last, last).start.line + 1
        });
    TextEdit {
        range: Range::new(Position::new(line, 0), Position::new(line, 0)),
        new_text: format!("from {module} import {name}\n"),
    }
}

/// The quick fix importing the one public declaration a named ask answered outside the document, or none when the
/// answer has no candidate there or more than one.
pub(super) fn import_action(
    uri: &Url,
    diagnostic: &Diagnostic,
    name: &str,
    hits: &[serde_json::Value],
    edit: impl FnOnce(&str) -> TextEdit,
) -> Option<CodeActionOrCommand> {
    let document = resolved(&file_path(uri)?);
    let mut candidates = hits.iter().filter(|hit| {
        hit["path"]
            .as_str()
            .is_some_and(|path| resolved(std::path::Path::new(path)) != document)
    });
    let candidate = candidates.next()?;
    if candidates.next().is_some() {
        return None;
    }
    let module = candidate["module"].as_str().filter(|module| !module.is_empty())?;
    Some(CodeActionOrCommand::CodeAction(CodeAction {
        title: format!("Import `{name}` from `{module}`"),
        kind: Some(CodeActionKind::QUICKFIX),
        diagnostics: Some(vec![diagnostic.clone()]),
        edit: Some(WorkspaceEdit {
            changes: Some(HashMap::from([(uri.clone(), vec![edit(module)])])),
            ..WorkspaceEdit::default()
        }),
        command: None,
        is_preferred: Some(true),
        disabled: None,
        data: None,
    }))
}

#[cfg(test)]
mod tests {
    use super::{import_action, import_edit, unknown_symbol};
    use tower_lsp::lsp_types::{CodeActionOrCommand, Diagnostic, Position, Url};

    /// An unknown-symbol diagnostic names its symbol; another diagnostic names none.
    #[test]
    fn unknown_symbol_diagnostics_name_their_symbol() {
        let diagnostic = |message: &str| Diagnostic {
            message: message.into(),
            ..Diagnostic::default()
        };
        assert_eq!(unknown_symbol(&diagnostic("Unknown symbol 'helper'")), Some("helper"));
        assert_eq!(unknown_symbol(&diagnostic("Type mismatch")), None);
    }

    /// The import goes after the last top-level import, or at the top of a document without one, and is offered only
    /// for exactly one candidate outside the document.
    #[test]
    fn the_import_lands_after_the_imports_for_one_outside_candidate() -> Result<(), Box<dyn std::error::Error>> {
        let source = "from a import b\nfrom c import d\n\ndef main() -> None:\n    helper()\n";
        let tokens = incan_syntax::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        let ast = incan_syntax::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let edit = import_edit(source, Some(&ast), "provider", "helper");
        assert_eq!(edit.range.start, Position::new(2, 0));
        assert_eq!(edit.new_text, "from provider import helper\n");
        assert_eq!(import_edit("x = 1\n", None, "p", "n").range.start, Position::new(0, 0));

        let document = std::env::temp_dir().join("incan-lsp-actions-main.incn");
        let uri = Url::from_file_path(&document).map_err(|()| "the fixture path is not absolute")?;
        let elsewhere = serde_json::json!({"path": "/program/provider.incn", "module": "provider"});
        let here = serde_json::json!({"path": document, "module": "main"});
        // The export names the document by its physical path, whatever spelling the client's address has.
        let physical = std::fs::canonicalize(std::env::temp_dir())?.join("incan-lsp-actions-main.incn");
        let also_here = serde_json::json!({"path": physical, "module": "main"});
        let diagnostic = Diagnostic::default();
        let hits = [elsewhere.clone(), here, also_here];
        let offered = import_action(&uri, &diagnostic, "helper", &hits, |module| {
            import_edit(source, Some(&ast), module, "helper")
        });
        assert!(
            matches!(offered, Some(CodeActionOrCommand::CodeAction(action)) if action.title == "Import `helper` from `provider`")
        );
        let twice = [elsewhere.clone(), elsewhere];
        assert!(
            import_action(&uri, &diagnostic, "helper", &twice, |module| import_edit(
                source, None, module, "x"
            ))
            .is_none()
        );
        Ok(())
    }
}
