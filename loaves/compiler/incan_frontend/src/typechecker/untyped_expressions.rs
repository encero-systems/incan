//! The check's last word on a module: every value expression and binding it accepts has a type (#3918).

use crate::ast::Span;
use crate::diagnostics::{ErrorKind, errors};
use crate::symbols::ResolvedType;
use incan_semantics_core::CanonicalSymbolId;

use super::{IdentKind, TypeCheckInfo, TypeChecker};

impl TypeChecker {
    /// Refuse each unresolved value at its source, once per cause, only after an otherwise successful check.
    /// Namespace names and vocabulary expressions that checking leaves to the vocabulary have separate contracts.
    pub(super) fn refuse_untyped_values(&mut self) {
        if self
            .errors
            .iter()
            .any(|error| !matches!(error.kind, ErrorKind::Warning | ErrorKind::Lint))
        {
            return;
        }
        let expressions = &self.type_info.expressions;
        let unknown: Vec<Span> = expressions
            .expr_types
            .iter()
            .filter(|(span, ty)| {
                matches!(ty, ResolvedType::Unknown)
                    && !expressions.namespace_name_spans.contains(*span)
                    && !expressions.unchecked_vocabulary_spans.contains(*span)
            })
            .map(|(span, _)| *span)
            .collect();
        let bindings = untyped_value_bindings(&self.type_info, &unknown);
        let binding_writes = if bindings.is_empty() || unknown.is_empty() {
            Vec::new()
        } else {
            self.type_info
                .references
                .resolved_write_identities
                .iter()
                .filter_map(|((span, _), identity)| {
                    bindings
                        .iter()
                        .any(|(binding, _)| *binding == identity)
                        .then_some(*span)
                })
                .collect()
        };
        // A read inherits its binding's type. A containing expression inherits its untyped child's refusal.
        let mut refusals: Vec<_> = unknown
            .iter()
            .filter(|span| {
                self.type_info.ident_kind(**span) != Some(IdentKind::Value)
                    && !binding_writes.iter().any(|binding| contains(**span, *binding))
                    && !unknown.iter().any(|inner| inner != *span && contains(**span, *inner))
            })
            .map(|&span| (span, None))
            .collect();
        refusals.extend(
            bindings
                .into_iter()
                .map(|(identity, name)| (identity.declaration_span, Some(name))),
        );
        refusals.sort_unstable_by_key(|(span, binding)| (span.start, span.end, *binding));
        for (span, binding) in refusals {
            self.errors.push(match binding {
                Some(name) => errors::binding_without_type(name, span),
                None => errors::expression_without_type(span),
            });
        }
    }
}

/// Read source declarations from the same checked write facts on fresh and restored bodies. A use-constrained
/// parameter can have a closed executable binding even when its lexical type was provisional. An assignment with an
/// untyped initializer inherits that initializer's refusal.
fn untyped_value_bindings<'facts>(
    info: &'facts TypeCheckInfo,
    unknown: &[Span],
) -> Vec<(&'facts CanonicalSymbolId, &'facts str)> {
    let expressions = &info.expressions;
    let references = &info.references;
    references
        .resolved_write_types
        .iter()
        .filter(|(_, ty)| missing_binding_type(ty))
        .filter_map(|(key @ (span, name), _)| {
            let identity = references.resolved_write_identities.get(key)?;
            if *span != identity.declaration_span
                || expressions
                    .body_ir_binding_types
                    .get(identity)
                    .is_some_and(|ty| !missing_binding_type(ty))
            {
                return None;
            }
            let initializer_refused = !unknown.is_empty()
                && expressions.assignment_binding_types.iter().any(|(statement, ty)| {
                    missing_binding_type(ty)
                        && contains(*statement, *span)
                        && unknown
                            .iter()
                            .any(|inner| inner != span && contains(*statement, *inner))
                });
            (!initializer_refused).then_some((identity, name.as_str()))
        })
        .collect()
}

/// A naked inference hole supplies no binding type. An authored type parameter is a type in its own body.
fn missing_binding_type(ty: &ResolvedType) -> bool {
    matches!(ty, ResolvedType::Unknown | ResolvedType::CallSiteInfer)
        || matches!(ty, ResolvedType::TypeVar(name) if name == "_")
}

/// Whether one fact occupies the same written expression or encloses it.
fn contains(outer: Span, inner: Span) -> bool {
    outer.expansion == inner.expansion && outer.start <= inner.start && inner.end <= outer.end
}

#[cfg(test)]
#[path = "untyped_expressions_tests.rs"]
mod tests;
