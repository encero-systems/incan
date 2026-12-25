//! Import aliases, classmethod contexts, identifiers, checked identities and value-type facts at an offset.

use super::{
    BTreeMap, CanonicalSymbolId, CheckedIdentityOccurrence, CheckedIdentitySnapshot, ClassmethodContext, Declaration,
    DocumentState, HashMap, Hover, HoverContents, Location, MarkupContent, MarkupKind, MethodDecl, PathBuf, Program,
    Span, SymbolOrigin, TypeParam, Url, ValueTypeKind, decorators, fs, keywords, span_to_range,
};

pub(super) use incan_syntax::source_tokens::identifier_at_offset;

/// Collect import aliases visible to LSP decorator resolution.
pub(super) fn collect_import_aliases(ast: &Program) -> HashMap<String, Vec<String>> {
    incan_syntax::decorator_paths::collect_import_aliases(ast)
}

/// Resolve a decorator path through visible import aliases.
pub(super) fn resolve_decorator_path(
    dec: &incan_syntax::ast::Decorator,
    aliases: &HashMap<String, Vec<String>>,
) -> Vec<String> {
    incan_syntax::decorator_paths::resolve_decorator_path(dec, aliases)
}

/// Return whether a method has the requested decorator after resolving import aliases.
pub(super) fn method_has_decorator(
    method: &MethodDecl,
    id: decorators::DecoratorId,
    aliases: &HashMap<String, Vec<String>>,
) -> bool {
    method
        .decorators
        .iter()
        .any(|decorator| decorators::from_segments(&resolve_decorator_path(&decorator.node, aliases)) == Some(id))
}

/// Format the owner type as it should appear in LSP details.
pub(super) fn owner_type_display(owner_name: &str, type_params: &[TypeParam]) -> String {
    if type_params.is_empty() {
        owner_name.to_string()
    } else {
        let params: Vec<&str> = type_params.iter().map(|param| param.name.as_str()).collect();
        format!("{owner_name}[{}]", params.join(", "))
    }
}

/// Return whether an offset falls inside a method body rather than its signature.
pub(super) fn method_body_contains_offset(method: &MethodDecl, method_span: Span, offset: usize) -> bool {
    let Some(body) = &method.body else {
        return false;
    };
    let Some(first) = body.first() else {
        return false;
    };
    first.span.start <= offset && offset < method_span.end
}

/// Build contextual classmethod receiver metadata when the offset is inside a classmethod body.
pub(super) fn classmethod_context_for_method(
    owner_name: &str,
    owner_type_params: &[TypeParam],
    method: &incan_syntax::ast::Spanned<MethodDecl>,
    offset: usize,
    aliases: &HashMap<String, Vec<String>>,
) -> Option<ClassmethodContext> {
    if !method_body_contains_offset(&method.node, method.span, offset) {
        return None;
    }
    if !method_has_decorator(&method.node, decorators::DecoratorId::ClassMethod, aliases) {
        return None;
    }
    Some(ClassmethodContext {
        owner_type: owner_type_display(owner_name, owner_type_params),
    })
}

/// Find the active classmethod receiver context for an offset in a parsed program.
pub(super) fn classmethod_context_at_offset(
    ast: &Program,
    offset: usize,
    aliases: &HashMap<String, Vec<String>>,
) -> Option<ClassmethodContext> {
    for decl in &ast.declarations {
        match &decl.node {
            Declaration::Model(model) => {
                for method in &model.methods {
                    if let Some(context) =
                        classmethod_context_for_method(&model.name, &model.type_params, method, offset, aliases)
                    {
                        return Some(context);
                    }
                }
            }
            Declaration::Class(class) => {
                for method in &class.methods {
                    if let Some(context) =
                        classmethod_context_for_method(&class.name, &class.type_params, method, offset, aliases)
                    {
                        return Some(context);
                    }
                }
            }
            Declaration::Newtype(newtype) => {
                for method in &newtype.methods {
                    if let Some(context) =
                        classmethod_context_for_method(&newtype.name, &newtype.type_params, method, offset, aliases)
                    {
                        return Some(context);
                    }
                }
            }
            _ => {}
        }
    }
    None
}

/// The canonical identity under a cursor: the lowest-priority occurrence the engine's document records on the exact
/// token under the offset. Nothing is resolved from the token's spelling.
pub(super) fn checked_identity_at_offset(
    source: &str,
    snapshot: &CheckedIdentitySnapshot,
    offset: usize,
) -> Option<CheckedIdentityOccurrence> {
    let (_, token) = identifier_at_offset(source, offset)?;
    snapshot
        .occurrences
        .iter()
        .filter(|occurrence| occurrence.span == token)
        .min_by_key(|occurrence| occurrence.priority)
        .map(|occurrence| CheckedIdentityOccurrence {
            identity: occurrence.identity.clone(),
            span: token,
            private_function: occurrence.private_function,
        })
}

/// Project a canonical identity to its declaring file, read when asked: an open document's buffer, else the file.
pub(super) fn definition_location_for_identity(
    identity: &CanonicalSymbolId,
    declaration_sources: &BTreeMap<SymbolOrigin, PathBuf>,
    documents: &HashMap<Url, DocumentState>,
) -> Option<Location> {
    let path = declaration_sources.get(&identity.origin)?;
    let uri = Url::from_file_path(path).ok()?;
    let source = match super::live_documents::open_document(documents, &uri) {
        Some(document) => document.source.clone(),
        None => std::sync::Arc::from(fs::read_to_string(path).ok()?),
    };
    let span = identity.declaration_span;
    if span.start >= span.end || source.get(span.start..span.end).is_none() {
        return None;
    }
    Some(Location {
        range: span_to_range(&source, span.start, span.end),
        uri,
    })
}

/// Render the compiler-owned identity and its authored signature when one was requested.
pub(super) fn checked_identity_hover(
    source: &str,
    occurrence: &CheckedIdentityOccurrence,
    signature: Option<&str>,
) -> Hover {
    let spelling = signature.unwrap_or_else(|| {
        source
            .get(occurrence.span.start..occurrence.span.end)
            .unwrap_or(&occurrence.identity.declaration_name)
    });
    let markdown = format!(
        "```incan\n{}\n```\n\n*resolved {}*\n\nCanonical declaration: `{}`",
        spelling,
        occurrence.identity.kind.as_str(),
        occurrence.identity.render_compact()
    );
    Hover {
        contents: HoverContents::Markup(MarkupContent {
            kind: MarkupKind::Markdown,
            value: markdown,
        }),
        range: Some(span_to_range(source, occurrence.span.start, occurrence.span.end)),
    }
}

/// Format the LSP detail string for the contextual `cls` receiver binding.
pub(super) fn classmethod_cls_detail(context: &ClassmethodContext) -> String {
    format!(
        "{}: type[{}]",
        keywords::as_str(keywords::KeywordId::Cls),
        context.owner_type
    )
}

/// Return the receiver identifier immediately before a method name span.
pub(super) fn receiver_identifier_before_method(source: &str, span: Span) -> Option<(&str, Span)> {
    let prefix = source.get(..span.start)?;
    let before_dot = prefix.strip_suffix('.')?.trim_end();
    let end = before_dot.len();
    let start = before_dot
        .char_indices()
        .rev()
        .find_map(|(idx, ch)| {
            if ch == '_' || ch.is_ascii_alphanumeric() {
                None
            } else {
                Some(idx + ch.len_utf8())
            }
        })
        .unwrap_or(0);
    let ident = &before_dot[start..end];
    if ident.is_empty() || before_dot[..start].trim_end().ends_with('.') {
        None
    } else {
        Some((ident, Span::new(start, end)))
    }
}

/// Return warning hover markdown for explicit unchecked `OrdinalMap` lookup methods.
pub(super) fn unchecked_lookup_hover(source: &str, doc: &DocumentState, ident: &str, span: Span) -> Option<String> {
    let signature = match ident {
        "get_unchecked" => "get_unchecked(...)",
        "get_many_unchecked" => "get_many_unchecked(...)",
        _ => return None,
    };
    let (_, receiver_span) = receiver_identifier_before_method(source, span)?;
    let receiver = checked_identity_at_offset(source, &doc.checked_identities, receiver_span.start)?;
    let declaration = receiver.identity.declaration_span;
    if receiver.identity.origin != SymbolOrigin::Module(doc.checked_identities.module_path.clone())
        || !doc.value_types.iter().any(|fact| {
            fact.span == declaration
                && fact.name == receiver.identity.declaration_name
                && fact.kind == ValueTypeKind::OrdinalMap
        })
    {
        return None;
    }
    Some(format!(
        "```incan\n{signature}\n```\n\n*unchecked lookup* — only use when every queried key is known to be present. Missing-key behavior is implementation-specific."
    ))
}
