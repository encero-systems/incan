//! Import aliases, classmethod contexts, identifiers, checked identities and value-type facts at an offset.

use super::{
    CanonicalSymbolId, CheckedIdentityOccurrence, CheckedIdentitySnapshot, ClassmethodContext, Declaration,
    DocumentState, HashMap, HashSet, Hover, HoverContents, Location, MarkupContent, MarkupKind, MethodDecl, Program,
    RelatedDeclarationSources, ResolvedType, Span, SymbolOrigin, TypeCheckInfo, TypeParam, Url, ValueTypeFact,
    ValueTypeKind, decorators, keywords, span_to_range,
};

pub(super) use incan_syntax::source_tokens::identifier_at_offset;
use incan_syntax::source_tokens::{declaration_binding_span, first_identifier_span_named, reference_token_span};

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

/// Resolve the canonical identity under a cursor without guessing from its spelling.
pub(super) fn checked_identity_at_offset(
    document_uri: &Url,
    ast: &Program,
    source: &str,
    snapshot: &CheckedIdentitySnapshot,
    offset: usize,
) -> Option<CheckedIdentityOccurrence> {
    let (identifier, token_span) = identifier_at_offset(source, offset)?;

    if let Some((identity, reference_span)) = snapshot
        .type_info
        .references
        .resolved_identities
        .iter()
        .filter_map(|(span, identity)| {
            let reference_span = reference_token_span(source, *span, &identity.declaration_name)?;
            (reference_span == token_span).then_some((identity, reference_span))
        })
        .min_by_key(|(_, span)| span.end.saturating_sub(span.start))
    {
        return Some(CheckedIdentityOccurrence {
            identity: identity.clone(),
            span: reference_span,
        });
    }

    for (&declaration_span, bindings) in &snapshot.type_info.declarations.hir_bindings_by_span {
        for binding in bindings {
            if binding.local_name != identifier {
                continue;
            }
            let Some(binding_span) = declaration_binding_span(ast, source, declaration_span, &identifier) else {
                continue;
            };
            if binding_span == token_span
                && let Some(identity) = &binding.canonical
            {
                return Some(CheckedIdentityOccurrence {
                    identity: identity.clone(),
                    span: token_span,
                });
            }
        }
    }

    for ((span, name), identity) in &snapshot.type_info.references.resolved_write_identities {
        if name != &identifier {
            continue;
        }
        let statement_span = *span;
        if first_identifier_span_named(source, statement_span, name) == Some(token_span) {
            return Some(CheckedIdentityOccurrence {
                identity: identity.clone(),
                span: token_span,
            });
        }
    }

    known_checked_identities(&snapshot.type_info)
        .into_iter()
        .find(|identity| {
            identity.declaration_name == identifier
                && snapshot
                    .declaration_sources
                    .get(&identity.origin)
                    .is_some_and(|declaration_source| &declaration_source.uri == document_uri)
                && first_identifier_span_named(source, identity.declaration_span, &identifier) == Some(token_span)
        })
        .map(|identity| CheckedIdentityOccurrence {
            identity,
            span: token_span,
        })
}

/// Return every distinct identity retained by the checked snapshot.
pub(super) fn known_checked_identities(type_info: &TypeCheckInfo) -> Vec<CanonicalSymbolId> {
    let mut seen = HashSet::new();
    let mut identities = Vec::new();
    let candidates = type_info
        .references
        .resolved_identities
        .values()
        .chain(type_info.references.resolved_write_identities.values())
        .chain(type_info.declarations.declaration_identities.values())
        .chain(type_info.declarations.member_declaration_identities.values())
        .chain(
            type_info
                .declarations
                .hir_bindings_by_span
                .values()
                .flatten()
                .filter_map(|binding| binding.canonical.as_ref()),
        );
    for identity in candidates {
        if seen.insert(identity.clone()) {
            identities.push(identity.clone());
        }
    }
    identities
}

/// Project a canonical identity to its genuine source file, if that exact source was retained by the analysis.
pub(super) fn definition_location_for_identity(
    identity: &CanonicalSymbolId,
    declaration_sources: &RelatedDeclarationSources,
) -> Option<Location> {
    let declaration_source = declaration_sources.get(&identity.origin)?;
    let span = identity.declaration_span;
    if span.start >= span.end || declaration_source.source.get(span.start..span.end).is_none() {
        return None;
    }
    Some(Location {
        uri: declaration_source.uri.clone(),
        range: span_to_range(&declaration_source.source, span.start, span.end),
    })
}

/// Recognize the exact name token of a private checked module function in this document.
pub(super) fn is_private_function_binding(
    uri: &Url,
    doc: &DocumentState,
    ast: &Program,
    occurrence: &CheckedIdentityOccurrence,
) -> bool {
    use incan_semantics_core::{SemanticSourceTargetKind, SymbolNamespace};
    use incan_syntax::ast::Visibility;

    let identity = &occurrence.identity;
    if identity.kind != SemanticSourceTargetKind::Function
        || identity.namespace != SymbolNamespace::OrdinaryLexical
        || identity.scope_discriminant.is_some()
        || !matches!(&identity.origin, SymbolOrigin::Module(_))
    {
        return false;
    }

    let span = identity.declaration_span;
    let name = &identity.declaration_name;
    let snapshot = &doc.checked_identities;
    snapshot
        .declaration_sources
        .get(&identity.origin)
        .is_some_and(|origin| &origin.uri == uri && origin.source == doc.source)
        && ast.declarations.iter().any(|declaration| {
            declaration.span == span
                && matches!(&declaration.node, Declaration::Function(function)
                if function.visibility == Visibility::Private && &function.name == name)
        })
        && snapshot
            .type_info
            .declarations
            .hir_bindings_by_span
            .get(&span)
            .is_some_and(|bindings| {
                bindings
                    .iter()
                    .any(|binding| &binding.local_name == name && binding.canonical.as_ref() == Some(identity))
            })
        && declaration_binding_span(ast, &doc.source, span, name) == Some(occurrence.span)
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

/// Classify a resolved local binding type for LSP affordances that need semantic type shape.
pub(super) fn value_type_kind(ty: &ResolvedType) -> ValueTypeKind {
    match ty {
        ResolvedType::Generic(name, _) if is_ordinal_map_type_name(name) => ValueTypeKind::OrdinalMap,
        _ => ValueTypeKind::Other,
    }
}

/// Return whether a resolved generic type name refers to `OrdinalMap`.
pub(super) fn is_ordinal_map_type_name(name: &str) -> bool {
    name == "OrdinalMap" || name.ends_with(".OrdinalMap")
}

/// Return the nearest known type fact for a value before the given source offset.
pub(super) fn value_type_kind_at(facts: &[ValueTypeFact], name: &str, offset: usize) -> Option<ValueTypeKind> {
    facts
        .iter()
        .filter(|fact| fact.name == name && fact.span.start <= offset)
        .max_by_key(|fact| fact.span.start)
        .map(|fact| fact.kind)
}

/// Return warning hover markdown for explicit unchecked `OrdinalMap` lookup methods.
pub(super) fn unchecked_lookup_hover(
    source: &str,
    value_types: &[ValueTypeFact],
    ident: &str,
    span: Span,
) -> Option<String> {
    let signature = match ident {
        "get_unchecked" => "get_unchecked(...)",
        "get_many_unchecked" => "get_many_unchecked(...)",
        _ => return None,
    };
    let (receiver, receiver_span) = receiver_identifier_before_method(source, span)?;
    if value_type_kind_at(value_types, receiver, receiver_span.start) != Some(ValueTypeKind::OrdinalMap) {
        return None;
    }
    Some(format!(
        "```incan\n{signature}\n```\n\n*unchecked lookup* — only use when every queried key is known to be present. Missing-key behavior is implementation-specific."
    ))
}
