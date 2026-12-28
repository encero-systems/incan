//! The check's last word on a module: every value expression and binding it accepts has a type (#3918).

use std::collections::HashSet;

use crate::ast::Span;
use crate::diagnostics::{CompileError, ErrorKind, errors};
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

        // ---- Settlement: effective expression and binding facts ----
        let expressions = &self.type_info.expressions;
        // The executable fact can close a provisional source type or retain a hole its source snapshot no longer
        // shows. Inspect each effective expression once, after all body destinations have settled.
        let spans: HashSet<_> = expressions
            .expr_types
            .keys()
            .chain(expressions.body_ir_expr_types.keys())
            .chain(self.type_info.calls.body_ir_constructor_types.keys())
            .chain(self.type_info.calls.body_ir_call_result_types.keys())
            .chain(self.type_info.rust.checked_calls.keys())
            .copied()
            .collect();
        let mut unknown: Vec<_> = spans
            .into_iter()
            .filter(|span| {
                !expressions.namespace_name_spans.contains(span)
                    && !expressions.unchecked_vocabulary_spans.contains(span)
                    && self.unsettled_expression_type(*span).is_some()
            })
            .collect();
        self.coalesce_open_match_values(&mut unknown);
        let unknown = SourceRanges::new(unknown);
        let bindings = untyped_value_bindings(&self.type_info, &unknown);
        let binding_writes = if bindings.is_empty() || unknown.spans.is_empty() {
            SourceRanges::default()
        } else {
            let refused_identities: HashSet<_> = bindings.iter().map(|(identity, _)| *identity).collect();
            SourceRanges::new(
                self.type_info
                    .references
                    .resolved_write_identities
                    .iter()
                    .filter_map(|((span, _), identity)| refused_identities.contains(identity).then_some(*span))
                    .collect(),
            )
        };

        // ---- Diagnostics: independent causes in source order ----
        // A read inherits its binding's type. A containing expression inherits its untyped child's refusal.
        let mut refusals: Vec<_> = unknown
            .spans
            .iter()
            .filter(|span| {
                self.type_info.ident_kind(**span) != Some(IdentKind::Value)
                    && !binding_writes.has_child(**span, None)
                    && !unknown.has_child(**span, Some(**span))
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
                None => self.expression_inference_refusal(span),
            });
        }
    }

    /// A native call emits its selected signature's result, even when a contextual source snapshot is closed.
    /// Both are expression facts; neither may conceal an unresolved carrier in the other at publication.
    fn unsettled_expression_type(&self, span: Span) -> Option<&ResolvedType> {
        self.body_ir_checked_value_type(span)
            .filter(|ty| ty.has_inference_hole())
            .or_else(|| {
                self.type_info
                    .rust
                    .checked_calls
                    .get(&span)
                    .map(|call| &call.return_type)
                    .filter(|ty| ty.has_inference_hole())
            })
    }

    /// One unresolved match is one annotation site, even when several empty arms supply the same open channel.
    /// A source-ordered sweep groups its descendants without comparing each expression with every match.
    fn coalesce_open_match_values(&self, spans: &mut Vec<Span>) {
        if self.open_match_values.is_empty() {
            return;
        }
        spans.sort_unstable_by_key(|span| (span.expansion, span.start, std::cmp::Reverse(span.end)));
        let mut containing: Option<Span> = None;
        spans.retain(|span| {
            if containing.is_some_and(|outer| {
                outer.expansion == span.expansion && outer.start <= span.start && outer.end >= span.end
            }) {
                return false;
            }
            if self.open_match_values.contains(span) {
                containing = Some(*span);
            }
            true
        });
    }

    /// A structural value with a missing payload needs an annotation, rather than a backend failure. A naked unknown
    /// keeps the existing compiler-gap refusal; both identify the innermost source expression that supplied the hole.
    fn expression_inference_refusal(&self, span: Span) -> CompileError {
        let Some(ty) = self
            .unsettled_expression_type(span)
            .filter(|ty| !matches!(ty, ResolvedType::Unknown))
        else {
            return errors::expression_without_type(span);
        };
        let example = if ty.option_inner_type().is_some() {
            "value: Option[T] = None"
        } else if matches!(ty, ResolvedType::Generic(name, _) if super::helpers::collection_type_id(name) == Some(incan_lang::lang::types::collections::CollectionTypeId::List))
        {
            "values: list[T] = []"
        } else {
            "value: T = expression"
        };
        errors::expression_type_not_inferred(&ty.to_string(), example, span)
    }
}

/// Read source declarations from the same checked write facts on fresh and restored bodies. A use-constrained
/// parameter can have a closed executable binding even when its lexical type was provisional. An assignment with an
/// untyped initializer inherits that initializer's refusal.
fn untyped_value_bindings<'facts>(
    info: &'facts TypeCheckInfo,
    unknown: &SourceRanges,
) -> Vec<(&'facts CanonicalSymbolId, &'facts str)> {
    let expressions = &info.expressions;
    let references = &info.references;
    let mut bindings: Vec<_> = references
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
            Some((identity, name.as_str()))
        })
        .collect();
    if !unknown.spans.is_empty() && !bindings.is_empty() {
        retain_independent_bindings(&mut bindings, info, unknown);
    }
    bindings
}

/// One missing assignment with a causal unknown. When it contains exactly one unknown span, that span cannot
/// justify suppressing its own binding diagnostic.
#[derive(Clone, Copy)]
struct AssignmentCause {
    span: Span,
    only_unknown: Option<Span>,
}

/// Sweep relevant assignments and binding declarations by expansion and start. Keep the two furthest-ending
/// assignments with distinct exclusions: one can be disqualified by an unknown at the binding's own span.
fn retain_independent_bindings(
    bindings: &mut Vec<(&CanonicalSymbolId, &str)>,
    info: &TypeCheckInfo,
    unknown: &SourceRanges,
) {
    let mut assignments: Vec<_> = info
        .expressions
        .assignment_binding_types
        .iter()
        .filter(|(_, ty)| missing_binding_type(ty))
        .filter_map(|(&span, _)| match unknown.smallest_children(span) {
            [Some(first), second] => Some(AssignmentCause {
                span,
                only_unknown: second.is_none().then_some(first),
            }),
            _ => None,
        })
        .collect();
    if assignments.is_empty() {
        return;
    }
    assignments.sort_unstable_by_key(|assignment| (assignment.span.expansion, assignment.span.start));
    bindings
        .sort_unstable_by_key(|(identity, _)| (identity.declaration_span.expansion, identity.declaration_span.start));
    let mut assignments = assignments.into_iter().peekable();
    let mut expansion = None;
    let mut best = [None; 2];
    bindings.retain(|(identity, _)| {
        let span = identity.declaration_span;
        if expansion != Some(span.expansion) {
            expansion = Some(span.expansion);
            best = [None; 2];
        }
        while assignments.peek().is_some_and(|assignment| {
            (assignment.span.expansion, assignment.span.start) <= (span.expansion, span.start)
        }) {
            if let Some(assignment) = assignments.next()
                && assignment.span.expansion == span.expansion
            {
                retain_longest_causes(&mut best, assignment);
            }
        }
        !best
            .iter()
            .flatten()
            .any(|cause| cause.span.end >= span.end && cause.only_unknown != Some(span))
    });
}

/// Retain the longest two candidates with different exclusions. Ties may use either end-equivalent candidate.
fn retain_longest_causes(best: &mut [Option<AssignmentCause>; 2], candidate: AssignmentCause) {
    if best[0].is_none_or(|first| candidate.span.end >= first.span.end) {
        if best[0].is_some_and(|first| first.only_unknown != candidate.only_unknown) {
            best[1] = best[0];
        }
        best[0] = Some(candidate);
    } else if best[0].is_some_and(|first| first.only_unknown != candidate.only_unknown)
        && best[1].is_none_or(|second| candidate.span.end >= second.span.end)
    {
        best[1] = Some(candidate);
    }
}

/// An expansion-aware containment index over the spans selected by the final publication guard.
#[derive(Default)]
struct SourceRanges {
    spans: Vec<Span>,
    /// Two distinct minimum-end span indices per expansion suffix. The second permits one excluded span.
    by_end: Vec<[usize; 2]>,
}

impl SourceRanges {
    /// Index the selected ranges once. A suffix ends at the next expansion boundary.
    fn new(mut spans: Vec<Span>) -> Self {
        spans.sort_unstable_by_key(|span| (span.expansion, span.start, span.end));
        spans.dedup();
        let absent = spans.len();
        let mut by_end = vec![[absent; 2]; spans.len()];
        let mut smallest = [absent; 2];
        for (index, span) in spans.iter().enumerate().rev() {
            if spans.get(index + 1).is_none_or(|next| span.expansion != next.expansion) {
                smallest = [absent; 2];
            }
            if spans.get(smallest[0]).is_none_or(|first| span.end <= first.end) {
                smallest = [index, smallest[0]];
            } else if spans.get(smallest[1]).is_none_or(|second| span.end <= second.end) {
                smallest[1] = index;
            }
            by_end[index] = smallest;
        }
        Self { spans, by_end }
    }

    /// Return the two contained ranges with smallest ends. A missing second range means the first is unique.
    fn smallest_children(&self, outer: Span) -> [Option<Span>; 2] {
        let start = self
            .spans
            .partition_point(|span| (span.expansion, span.start) < (outer.expansion, outer.start));
        self.by_end.get(start).map_or([None; 2], |indices| {
            indices.map(|index| {
                self.spans
                    .get(index)
                    .copied()
                    .filter(|span| span.expansion == outer.expansion && span.end <= outer.end)
            })
        })
    }

    /// Check for an inner range, optionally excluding the range of the expression being diagnosed.
    fn has_child(&self, outer: Span, excluded: Option<Span>) -> bool {
        self.smallest_children(outer)
            .into_iter()
            .flatten()
            .any(|span| Some(span) != excluded)
    }
}

/// A naked inference hole supplies no binding type. An authored type parameter is a type in its own body.
fn missing_binding_type(ty: &ResolvedType) -> bool {
    matches!(ty, ResolvedType::Unknown | ResolvedType::CallSiteInfer)
        || matches!(ty, ResolvedType::TypeVar(name) if name == "_")
}

#[cfg(test)]
#[path = "untyped_expressions_tests.rs"]
mod tests;
