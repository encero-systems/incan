//! Rust origin symbols and diagnostics, document symbols, source hovers, and inactive-declaration notes.

use super::{
    BTreeSet, CheckedIdentityOccurrence, Declaration, DocumentState, HashMap, Hover, HoverContents, MarkupContent,
    MarkupKind, PreviewKind, Program, RustBinding, RustItemKind, RustSymbol, Span, Spanned, SymbolKind, SymbolOrigin,
    builtin_list_repeat_hover, checked_identity_at_offset, checked_identity_hover, classmethod_cls_detail,
    classmethod_context_at_offset, decorators, embedded_dsl_ownership_at_offset, embedded_dsl_ownership_hover_markdown,
    enum_completion_detail, find_decorator_at_position, format_function_signature, format_partial_decl_signature,
    format_type, identifier_at_offset, keywords, loaves, preview_at, rust_hover, span_to_range, unchecked_lookup_hover,
};

/// The first Rust import symbol whose span contains `offset`.
pub(super) fn rust_symbol_at_offset(symbols: &[RustSymbol], offset: usize) -> Option<&RustSymbol> {
    symbols
        .iter()
        .find(|symbol| symbol.span.start <= offset && offset < symbol.span.end)
}

/// Return the user-facing LSP label for one inspected Rust item category.
pub(super) fn rust_item_kind_label(kind: &RustItemKind) -> &'static str {
    match kind {
        RustItemKind::Module(_) => "module",
        RustItemKind::Type(_) => "type",
        RustItemKind::Function(_) => "function",
        RustItemKind::Constant { .. } => "constant",
        RustItemKind::Trait(_) => "trait",
        RustItemKind::Macro(_) => "macro",
        RustItemKind::Unsupported { .. } | RustItemKind::ThreadSafety(_) => "unsupported item",
    }
}

/// The hover wording for how a Rust name entered scope: a crate root, a rooted path or a `from` import.
pub(super) fn rust_binding_kind_label(binding: RustBinding) -> &'static str {
    match binding {
        RustBinding::CrateRoot => "crate root import",
        RustBinding::RootedPath => "path import",
        RustBinding::FromImport => "from-import binding",
    }
}

/// Return the LSP document-symbol kind for a top-level declaration.
pub(super) fn lsp_symbol_kind_for_decl(decl: &Declaration) -> Option<SymbolKind> {
    match decl {
        Declaration::Const(_) | Declaration::Static(_) => Some(SymbolKind::CONSTANT),
        Declaration::Function(_) | Declaration::Partial(_) => Some(SymbolKind::FUNCTION),
        Declaration::Model(_) => Some(SymbolKind::STRUCT),
        Declaration::Class(_) => Some(SymbolKind::CLASS),
        Declaration::Trait(_) => Some(SymbolKind::INTERFACE),
        Declaration::Enum(_) => Some(SymbolKind::ENUM),
        Declaration::TypeAlias(_) => Some(SymbolKind::TYPE_PARAMETER),
        Declaration::Newtype(_) => Some(SymbolKind::STRUCT),
        _ => None,
    }
}

/// Build the display name and detail string used for one LSP document symbol entry.
pub(super) fn lsp_document_symbol_name_and_detail(decl: &Declaration, source: &str) -> Option<(String, String)> {
    match decl {
        Declaration::Const(konst) => Some((
            konst.name.clone(),
            if let Some(ty) = &konst.ty {
                format!("const {}: {}", konst.name, format_type(&ty.node))
            } else {
                format!("const {}", konst.name)
            },
        )),
        Declaration::Static(static_decl) => Some((
            static_decl.name.clone(),
            format!("static {}: {}", static_decl.name, format_type(&static_decl.ty.node)),
        )),
        Declaration::Function(func) => Some((func.name.clone(), format_function_signature(func, source))),
        Declaration::Partial(partial) => Some((partial.name.clone(), format_partial_decl_signature(partial, source))),
        Declaration::Model(model) => Some((model.name.clone(), format!("model {}", model.name))),
        Declaration::Class(class) => Some((class.name.clone(), format!("class {}", class.name))),
        Declaration::Trait(tr) => Some((tr.name.clone(), format!("trait {}", tr.name))),
        Declaration::Enum(en) => Some((en.name.clone(), enum_completion_detail(en))),
        Declaration::TypeAlias(alias) => Some((
            alias.name.clone(),
            format!("type {} = {}", alias.name, format_type(&alias.target.node)),
        )),
        Declaration::Newtype(nt) => {
            let kind = if nt.is_rusttype { "rusttype" } else { "newtype" };
            Some((
                nt.name.clone(),
                format!("{} {} = {}", kind, nt.name, format_type(&nt.underlying.node)),
            ))
        }
        _ => None,
    }
}

/// Wrap already selected Markdown and its optional exact source span without performing another symbol lookup.
pub(super) fn source_markdown_hover(source: &str, markdown: String, span: Option<Span>) -> Hover {
    Hover {
        contents: HoverContents::Markup(MarkupContent {
            kind: MarkupKind::Markdown,
            value: markdown,
        }),
        range: span.map(|span| span_to_range(source, span.start, span.end)),
    }
}

/// Select ownership, registry, C binding, decorator and Loaf import hovers in their established priority. Embedded
/// DSL ownership must win before source-text name lookup; expression holes continue to ordinary Incan hover paths.
pub(super) fn source_surface_hover(
    doc: &DocumentState,
    ast: &Program,
    offset: usize,
    aliases: &HashMap<String, Vec<String>>,
) -> Option<Hover> {
    if let Some(ownership) = embedded_dsl_ownership_at_offset(ast, offset) {
        return Some(source_markdown_hover(
            &doc.source,
            embedded_dsl_ownership_hover_markdown(&ownership),
            Some(ownership.span),
        ));
    }
    if let Some(preview) = preview_at(&doc.previews, PreviewKind::Registry, offset) {
        return Some(source_markdown_hover(
            &doc.source,
            preview.markdown.clone(),
            Some(preview.span),
        ));
    }
    if let Some(preview) = preview_at(&doc.previews, PreviewKind::CBinding, offset) {
        return Some(source_markdown_hover(
            &doc.source,
            preview.markdown.clone(),
            Some(preview.span),
        ));
    }
    if let Some((id, _resolved)) = find_decorator_at_position(ast, offset, aliases) {
        let info = decorators::info_for(id);
        let markdown = format!("```incan\n@{}\n```\n\n{}", info.canonical, info.description);
        return Some(source_markdown_hover(&doc.source, markdown, None));
    }
    let loaves = doc.loaves.as_deref()?;
    if let Some((markdown, span)) = loaves::import_item_hover(ast, &doc.source, offset, loaves) {
        return Some(source_markdown_hover(&doc.source, markdown, Some(span)));
    }
    loaves::import_module_hover(ast, offset, loaves).map(|markdown| source_markdown_hover(&doc.source, markdown, None))
}

/// A locally rendered hover or the checked declaration to send through the authored overlay.
pub(super) enum ResolvedValueHover {
    Ready(Hover),
    PrivateFunction(CheckedIdentityOccurrence),
    /// A declaration's own name, whose hover the handler may extend with the declaration's impact.
    Declaration(Hover, CheckedIdentityOccurrence),
}

/// Whether an occurrence is the name token of a declaration this document's module declares.
fn names_own_declaration(doc: &DocumentState, occurrence: &CheckedIdentityOccurrence) -> bool {
    let identity = &occurrence.identity;
    let span = identity.declaration_span;
    identity.origin == SymbolOrigin::Module(doc.checked_identities.module_path.clone())
        && span.start <= occurrence.span.start
        && occurrence.span.end <= span.end
}

/// Prefer checked Rust calls and imports, then contextual receivers and retained Incan identities. The source
/// identifier is scanned once for the remaining immutable lookups; no declaration or document snapshot is needed.
pub(super) fn resolved_value_hover(
    doc: &DocumentState,
    ast: &Program,
    offset: usize,
    aliases: &HashMap<String, Vec<String>>,
) -> Option<ResolvedValueHover> {
    if let Some(hover) = rust_hover::checked_call_hover(doc, offset) {
        return Some(ResolvedValueHover::Ready(hover));
    }
    if let Some(rust_symbol) = rust_symbol_at_offset(&doc.rust_origin_symbols, offset) {
        let mut markdown = format!(
            "```incan\n{}\n```\n\n*rust import* (`{}`)\n\n`rust::{}`",
            rust_symbol.local_name,
            rust_binding_kind_label(rust_symbol.binding),
            rust_symbol.path
        );
        if let Some(metadata) = &rust_symbol.metadata {
            markdown.push_str(&format!(
                "\n\nresolved kind: `{}`",
                rust_item_kind_label(&metadata.kind)
            ));
        }
        return Some(ResolvedValueHover::Ready(source_markdown_hover(
            &doc.source,
            markdown,
            Some(rust_symbol.span),
        )));
    }
    let identifier = identifier_at_offset(&doc.source, offset);
    if let Some((ident, span)) = &identifier
        && keywords::from_str(ident.as_str()) == Some(keywords::KeywordId::Cls)
        && let Some(context) = classmethod_context_at_offset(ast, offset, aliases)
    {
        let detail = classmethod_cls_detail(&context);
        let markdown = format!(
            "```incan\n{detail}\n```\n\n*classmethod receiver* — callable constructor for `{}`.",
            context.owner_type
        );
        return Some(ResolvedValueHover::Ready(source_markdown_hover(
            &doc.source,
            markdown,
            Some(*span),
        )));
    }
    if let Some((ident, span)) = &identifier
        && let Some(markdown) = builtin_list_repeat_hover(&doc.source, ident, *span)
    {
        return Some(ResolvedValueHover::Ready(source_markdown_hover(
            &doc.source,
            markdown,
            Some(*span),
        )));
    }
    let callable = doc
        .checked_identities
        .callable_surfaces
        .iter()
        .filter(|site| site.token.start <= offset && offset < site.token.end)
        .min_by_key(|site| {
            (
                site.token.end.saturating_sub(site.token.start),
                site.arguments.is_some(),
            )
        });
    if let Some(preview) = preview_at(&doc.previews, PreviewKind::StoredCallable, offset) {
        let markdown = callable.map_or_else(
            || preview.markdown.clone(),
            |site| format!("```incan\n{}\n```\n\n{}", site.label, preview.markdown),
        );
        return Some(ResolvedValueHover::Ready(source_markdown_hover(
            &doc.source,
            markdown,
            Some(preview.span),
        )));
    }
    if let Some(site) = callable {
        let hover = checked_identity_at_offset(&doc.source, &doc.checked_identities, offset)
            .map(|occurrence| checked_identity_hover(&doc.source, &occurrence, Some(&site.label)))
            .unwrap_or_else(|| {
                source_markdown_hover(&doc.source, format!("```incan\n{}\n```", site.label), Some(site.token))
            });
        return Some(ResolvedValueHover::Ready(hover));
    }
    if let Some((name, span)) = &identifier
        && let Some(group) = doc
            .checked_identities
            .type_directed_callables
            .iter()
            .find(|group| group.name == *name)
        && checked_identity_at_offset(&doc.source, &doc.checked_identities, offset).is_none_or(|occurrence| {
            occurrence.identity.declaration_name == group.source_name
                || occurrence.identity.declaration_name == group.name
        })
    {
        return Some(ResolvedValueHover::Ready(source_markdown_hover(
            &doc.source,
            type_directed_markdown(group),
            Some(*span),
        )));
    }
    if let Some(occurrence) = checked_identity_at_offset(&doc.source, &doc.checked_identities, offset) {
        return Some(if occurrence.private_function {
            ResolvedValueHover::PrivateFunction(occurrence)
        } else {
            let hover = checked_identity_hover(&doc.source, &occurrence, None);
            if names_own_declaration(doc, &occurrence) {
                ResolvedValueHover::Declaration(hover, occurrence)
            } else {
                ResolvedValueHover::Ready(hover)
            }
        });
    }
    if let Some((ident, span)) = &identifier
        && let Some(markdown) = unchecked_lookup_hover(&doc.source, doc, ident, *span)
    {
        return Some(ResolvedValueHover::Ready(source_markdown_hover(
            &doc.source,
            markdown,
            Some(*span),
        )));
    }
    None
}

/// Render checked overload signatures and preserve the binding's relationship to its source callable.
pub(super) fn type_directed_markdown(group: &super::TypeDirectedCallable) -> String {
    let signatures = group
        .signatures
        .iter()
        .map(|signature| format!("def {signature}"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut markdown = format!("```incan\n{signatures}\n```");
    if group.name != group.source_name {
        markdown.push_str(&format!("\n\n`{}` is an alias of `{}`.", group.name, group.source_name));
    }
    if group.degraded {
        markdown.push_str("\n\nThe overload list may be incomplete while this document has errors.");
    }
    markdown
}

/// Return whether every positive package-feature condition on a declaration is active in the editor projection.
pub(super) fn declaration_active_for_lsp(
    declaration: &Spanned<Declaration>,
    active_features: &BTreeSet<String>,
) -> bool {
    declaration
        .required_features
        .iter()
        .all(|feature| active_features.contains(feature))
}

/// Explain the positive feature conjunction hiding the declaration at one source offset.
pub(super) fn inactive_declaration_note_at_offset(
    ast: &Program,
    offset: usize,
    active_features: &BTreeSet<String>,
) -> Option<String> {
    let declaration = ast
        .declarations
        .iter()
        .find(|declaration| declaration.span.start <= offset && offset <= declaration.span.end)?;
    if declaration_active_for_lsp(declaration, active_features) {
        return None;
    }
    Some(format!(
        "inactive; requires {}.",
        declaration
            .required_features
            .iter()
            .map(|feature| format!("`{feature}`"))
            .collect::<Vec<_>>()
            .join(" and ")
    ))
}
