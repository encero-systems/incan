//! Every source token the checker bound to a declaration, placed on the exact token the author wrote.
//!
//! The editor finds the identity under its cursor by taking the lowest-priority occurrence at that token, so the
//! priorities here keep the order its lookup always used: a resolved reference, then a top-level binding, then a write
//! target, then a declaration's own name.

use std::collections::BTreeSet;

use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind, SymbolNamespace, SymbolOrigin};
use incan_syntax::editor_document::Occurrence;
use incan_syntax::lexer::Token;
use incan_syntax::source_tokens::{DeclarationTokenIndex, first_identifier_span_named, reference_token_span};

use crate::ast::{Declaration, Program, Span, Visibility};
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
pub fn occurrences(module: &ParsedModule, type_info: &TypeCheckInfo, tokens: &[Token]) -> Vec<Occurrence> {
    let source = module.source.as_str();
    let own_origin = SymbolOrigin::Module(module.path_segments.clone());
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
            }
        }
    }
    for ((span, name), identity) in &type_info.references.resolved_write_identities {
        add(first_identifier_span_named(source, *span, name), identity, WRITE);
    }
    for identity in known_identities(type_info) {
        if identity.origin == own_origin {
            let span = declarations.declaration_token(identity.declaration_span, &identity.declaration_name);
            add(span, identity, DECLARATION);
        }
    }
    found
        .into_iter()
        .map(|mut occurrence| {
            occurrence.private_function = names_private_function(ast, source, type_info, &own_origin, &occurrence);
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

/// Whether an occurrence is the name token of a private top-level function this module declares, which the editor
/// can say is unused when nothing references it.
fn names_private_function(
    ast: &Program,
    source: &str,
    type_info: &TypeCheckInfo,
    own_origin: &SymbolOrigin,
    occurrence: &Occurrence,
) -> bool {
    let identity = &occurrence.identity;
    if identity.kind != SemanticSourceTargetKind::Function
        || identity.namespace != SymbolNamespace::OrdinaryLexical
        || identity.scope_discriminant.is_some()
        || &identity.origin != own_origin
    {
        return false;
    }
    let span = identity.declaration_span;
    let name = &identity.declaration_name;
    ast.declarations.iter().any(|declaration| {
        declaration.span == span
            && matches!(&declaration.node, Declaration::Function(function)
                if function.visibility == Visibility::Private && &function.name == name)
    }) && type_info
        .declarations
        .hir_bindings_by_span
        .get(&span)
        .is_some_and(|bindings| {
            bindings
                .iter()
                .any(|binding| &binding.local_name == name && binding.canonical.as_ref() == Some(identity))
        })
        && declaration_binding_span(ast, source, span, name) == Some(occurrence.span)
}
