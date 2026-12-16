//! The Loaves a document's compilation reaches, as the engine's Loaf index presents them: module and member completion
//! in `from pub::<key>…` and `from std.…` imports, and hover over imported modules and items.
//!
//! Every Loaf takes this one route (DD-0007): a standard package is a Loaf like a dependency, and the compiler built
//! the index from each one's checked API.

use super::{
    BTreeMap, CompletionItem, CompletionItemKind, Declaration, EditorLoaves, MemberKind, Program, Span,
    identifier_at_offset, stdlib,
};

/// Complete the public modules and declarations of the Loaf module a `from <module> import …` line names.
pub(super) fn import_item_completions(line_prefix: &str, loaves: &EditorLoaves) -> Option<Vec<CompletionItem>> {
    let after_from = line_prefix.trim_start().strip_prefix("from ")?;
    let (module_text, _after_import) = after_from.split_once(" import ")?;
    let module = module_segments(module_text);
    let loaf = loaves.owner_of(&module)?;
    let path = &module[loaf.binding_root.len()..];

    let mut completions = BTreeMap::new();
    if path.is_empty() {
        for root in loaf.children(&[]) {
            completions.insert(
                root.clone(),
                completion(root, CompletionItemKind::MODULE, "public module"),
            );
        }
        for member in &loaf.flat_exports {
            completions
                .entry(member.name.clone())
                .or_insert_with(|| member_completion(member));
        }
    } else {
        for member in loaf
            .module(path)
            .map(|module| module.members.as_slice())
            .unwrap_or_default()
        {
            completions.insert(member.name.clone(), member_completion(member));
        }
        for child in loaf.children(path) {
            completions
                .entry(child.clone())
                .or_insert_with(|| completion(child, CompletionItemKind::MODULE, "public module"));
        }
    }
    (!completions.is_empty()).then(|| completions.into_values().collect())
}

/// Complete the module path of a `from`/`import` line that names a Loaf: dependency keys after `pub::`, standard
/// roots after `std.`, and each Loaf's public modules below them.
pub(super) fn module_completions(line_prefix: &str, loaves: &EditorLoaves) -> Option<Vec<CompletionItem>> {
    let trimmed = line_prefix.trim_start();
    let remainder = trimmed
        .strip_prefix("from ")
        .or_else(|| trimmed.strip_prefix("import "))?;
    if remainder.contains(" import ") {
        return None;
    }
    // The segments before the one being typed.
    let typed = module_segments(remainder);
    let completed = if remainder.ends_with('.') || remainder.ends_with("::") {
        typed
    } else {
        typed[..typed.len().saturating_sub(1)].to_vec()
    };
    let names = match completed.as_slice() {
        [] => return None,
        [root] if root == "pub" => loaves.dependency_keys(),
        [root] if root == stdlib::STDLIB_ROOT => loaves.standard_roots(),
        _ => {
            let loaf = loaves.owner_of(&completed)?;
            loaf.children(&completed[loaf.binding_root.len()..])
        }
    };
    let items = names
        .into_iter()
        .map(|name| completion(name, CompletionItemKind::MODULE, "Loaf module"))
        .collect::<Vec<_>>();
    (!items.is_empty()).then_some(items)
}

/// Hover over an import of a Loaf module: the module and the Loaf that owns it.
pub(super) fn import_module_hover(ast: &Program, offset: usize, loaves: &EditorLoaves) -> Option<String> {
    let module = import_at(ast, offset)?.0;
    let loaf = loaves.owner_of(&module)?;
    Some(format!(
        "```incan\n{}\n```\n\n*module of the Loaf `{}` {}*",
        module_display(&module),
        loaf.name,
        loaf.version
    ))
}

/// Hover over a name a `from <Loaf module> import …` line imports: its checked public API.
pub(super) fn import_item_hover(
    ast: &Program,
    source: &str,
    offset: usize,
    loaves: &EditorLoaves,
) -> Option<(String, Span)> {
    let (ident, ident_span) = identifier_at_offset(source, offset)?;
    let (module, items) = import_at(ast, ident_span.start)?;
    let item = items
        .iter()
        .find(|item| item.alias.as_deref().unwrap_or(item.name.as_str()) == ident || item.name == ident)?;
    let loaf = loaves.owner_of(&module)?;
    let path = &module[loaf.binding_root.len()..];
    let members = if path.is_empty() {
        &loaf.flat_exports
    } else {
        &loaf.module(path)?.members
    };
    let markdown = members
        .iter()
        .find(|member| member.name == item.name)?
        .markdown
        .clone()?;
    Some((markdown, ident_span))
}

/// The import declaration containing `offset` whose module is a Loaf's (`pub::…` or `std.…`), with the items a
/// `from` import names.
fn import_at(ast: &Program, offset: usize) -> Option<(Vec<String>, &[incan_syntax::ast::ImportItem])> {
    ast.declarations.iter().find_map(|declaration| {
        let Declaration::Import(import) = &declaration.node else {
            return None;
        };
        if !(declaration.span.start <= offset && offset < declaration.span.end) {
            return None;
        }
        let (path, items): (_, &[incan_syntax::ast::ImportItem]) = match &import.kind {
            incan_syntax::ast::ImportKind::Module(path) => (path, &[]),
            incan_syntax::ast::ImportKind::From { module, items } => (module, items),
            _ => return None,
        };
        if path.is_absolute || path.parent_levels > 0 {
            return None;
        }
        matches!(
            path.segments.first().map(String::as_str),
            Some("pub") | Some(stdlib::STDLIB_ROOT)
        )
        .then(|| (path.segments.clone(), items))
    })
}

/// Split a typed module path (`pub::key.a`, `std.json`, `std::json`) into its segments.
fn module_segments(text: &str) -> Vec<String> {
    text.trim()
        .replace("::", ".")
        .split('.')
        .filter(|segment| !segment.is_empty())
        .map(str::to_string)
        .collect()
}

/// A module path as source spells it: `pub::key.a.b` or `std.a.b`.
fn module_display(module: &[String]) -> String {
    match module {
        [root, rest @ ..] if root == "pub" => format!("pub::{}", rest.join(".")),
        _ => module.join("."),
    }
}

/// The completion kind the editor shows for a Loaf member.
fn item_kind(kind: MemberKind) -> CompletionItemKind {
    match kind {
        MemberKind::Module => CompletionItemKind::MODULE,
        MemberKind::Function => CompletionItemKind::FUNCTION,
        MemberKind::Class => CompletionItemKind::CLASS,
        MemberKind::Interface => CompletionItemKind::INTERFACE,
        MemberKind::Enum => CompletionItemKind::ENUM,
        MemberKind::TypeParameter => CompletionItemKind::TYPE_PARAMETER,
        MemberKind::Constant => CompletionItemKind::CONSTANT,
        MemberKind::Reference => CompletionItemKind::REFERENCE,
    }
}

/// Attach checked callable documentation to the same member offered in the import list.
fn member_completion(member: &incan_syntax::editor_loaves::LoafMember) -> CompletionItem {
    let mut item = completion(member.name.clone(), item_kind(member.kind), &member.detail);
    item.documentation = member.markdown.as_ref().map(|markdown| {
        tower_lsp::lsp_types::Documentation::MarkupContent(tower_lsp::lsp_types::MarkupContent {
            kind: tower_lsp::lsp_types::MarkupKind::Markdown,
            value: markdown.clone(),
        })
    });
    item
}

/// One compact completion item for a Loaf's public surface.
fn completion(label: String, kind: CompletionItemKind, detail: &str) -> CompletionItem {
    CompletionItem {
        label,
        kind: Some(kind),
        detail: Some(detail.to_string()),
        ..Default::default()
    }
}
