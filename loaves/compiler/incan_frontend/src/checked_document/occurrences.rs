//! Every source token the checker bound to a declaration, placed on the exact token the author wrote.
//!
//! The editor finds the identity under its cursor by taking the lowest-priority occurrence at that token, so the
//! priorities here keep the order its lookup always used: a resolved reference, then a top-level binding, then a write
//! target, then a declaration's own name.

use std::collections::{BTreeMap, BTreeSet};

use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind, SymbolNamespace, SymbolOrigin};
use incan_syntax::editor_document::Occurrence;
use incan_syntax::source_tokens::{declaration_binding_span, first_identifier_span_named, reference_token_span};

use crate::ast::{Declaration, Span, Visibility};
use crate::parsed_module::ParsedModule;
use crate::typechecker::TypeCheckInfo;

/// A resolved reference.
const REFERENCE: u8 = 0;
/// A top-level binding: a declaration's or an import's name.
const BINDING: u8 = 1;
/// The target of a write.
const WRITE: u8 = 2;
/// A declaration's own name, for identities no other fact places.
const DECLARATION: u8 = 3;

/// Every occurrence in the module, sorted by span, then identity, then priority, without duplicates.
pub fn occurrences(module: &ParsedModule, type_info: &TypeCheckInfo) -> Vec<Occurrence> {
    let source = module.source.as_str();
    let ast = &module.ast;
    let own_origin = SymbolOrigin::Module(module.path_segments.clone());
    let private_functions = private_function_names(module);
    let mut private_tokens = BTreeMap::new();
    let mut found = BTreeSet::new();
    let mut add = |span: Option<Span>, identity: &CanonicalSymbolId, priority: u8| {
        if let Some(span) = span {
            found.insert(Occurrence {
                span,
                identity: identity.clone(),
                priority,
                private_function: false,
            });
        }
    };
    for (span, identity) in &type_info.references.resolved_identities {
        add(
            reference_token_span(source, *span, &identity.declaration_name),
            identity,
            REFERENCE,
        );
    }
    for (&declaration_span, bindings) in &type_info.declarations.hir_bindings_by_span {
        for binding in bindings {
            if let Some(identity) = &binding.canonical {
                let span = declaration_binding_span(ast, source, declaration_span, &binding.local_name);
                add(span, identity, BINDING);
                if let Some(token) = span
                    && identity.kind == SemanticSourceTargetKind::Function
                    && identity.namespace == SymbolNamespace::OrdinaryLexical
                    && identity.scope_discriminant.is_none()
                    && identity.origin == own_origin
                    && identity.declaration_span == declaration_span
                    && identity.declaration_name == binding.local_name
                    && private_functions
                        .get(&declaration_span)
                        .is_some_and(|names| names.contains(&binding.local_name.as_str()))
                {
                    private_tokens.insert(identity, token);
                }
            }
        }
    }
    for ((span, name), identity) in &type_info.references.resolved_write_identities {
        add(first_identifier_span_named(source, *span, name), identity, WRITE);
    }
    for identity in known_identities(type_info) {
        if identity.origin == own_origin {
            let span = first_identifier_span_named(source, identity.declaration_span, &identity.declaration_name);
            add(span, identity, DECLARATION);
        }
    }
    found
        .into_iter()
        .map(|mut occurrence| {
            occurrence.private_function = private_tokens.get(&occurrence.identity) == Some(&occurrence.span);
            occurrence
        })
        .collect()
}

/// Every distinct identity the checker retained.
fn known_identities(type_info: &TypeCheckInfo) -> BTreeSet<&CanonicalSymbolId> {
    type_info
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
        )
        .collect()
}

/// Index the exact identities a checked binding may mark as private, including expanded declaration spans.
fn private_function_names(module: &ParsedModule) -> BTreeMap<Span, BTreeSet<&str>> {
    let mut names = BTreeMap::<_, BTreeSet<_>>::new();
    for declaration in &module.ast.declarations {
        if let Declaration::Function(function) = &declaration.node
            && function.visibility == Visibility::Private
        {
            names
                .entry(declaration.span)
                .or_default()
                .insert(function.name.as_str());
        }
    }
    names
}
