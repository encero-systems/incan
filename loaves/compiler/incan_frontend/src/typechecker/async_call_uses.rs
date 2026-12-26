//! Invocation-local validation of the consumers of direct async calls.

use std::collections::{HashMap, HashSet};

use crate::ast::{Expr, Span, Spanned};
use crate::diagnostics::{CompileError, ErrorKind, errors};

use super::TypeChecker;

/// Pending calls belong to the current declaration activation, never to its published semantic tables.
#[derive(Default)]
pub(super) struct AsyncCallUses {
    calls: HashMap<Span, String>,
    consumed: HashSet<Span>,
    discarded: HashSet<Span>,
}

impl TypeChecker {
    /// Record a direct async call until its enclosing expression selects a future consumer.
    pub(in crate::typechecker) fn record_async_call_use(&mut self, callable: &str, span: Span) {
        if self.async_call_uses.calls.contains_key(&span) {
            return;
        }
        self.candidate_map_write(|checker| &mut checker.async_call_uses.calls, &span);
        self.async_call_uses.calls.insert(span, callable.to_owned());
    }

    /// Admit the exact future expression consumed by await, a task parameter, or a realized generic argument.
    /// Nested async calls are independent: accepting an outer call never accepts an inner scalar argument.
    pub(in crate::typechecker) fn consume_async_call(&mut self, expression: &Spanned<Expr>) {
        let span = async_call_span(expression);
        if self.async_call_uses.calls.contains_key(&span) && !self.async_call_uses.consumed.contains(&span) {
            self.candidate_set_write(|checker| &mut checker.async_call_uses.consumed, &span);
            self.async_call_uses.consumed.insert(span);
        }
    }

    /// A discarded root future retains the established missing-await warning and executes no deferred body.
    pub(in crate::typechecker) fn discard_async_call(&mut self, expression: &Spanned<Expr>) {
        let span = async_call_span(expression);
        if self.async_call_uses.calls.contains_key(&span) && !self.async_call_uses.discarded.contains(&span) {
            self.candidate_set_write(|checker| &mut checker.async_call_uses.discarded, &span);
            self.async_call_uses.discarded.insert(span);
        }
    }

    /// Settle each direct call once before the declaration captures its diagnostics for replay.
    /// Source async expression types describe eventual outputs; they must never authorize storing a future as that
    /// output. An already reported enclosing error owns the failure instead of receiving a second diagnostic.
    pub(in crate::typechecker) fn finish_async_call_uses(&mut self, diagnostic_start: usize) {
        let uses = std::mem::take(&mut self.async_call_uses);
        if uses.calls.is_empty() {
            return;
        }
        let mut calls: Vec<_> = uses.calls.into_iter().collect();
        calls.sort_by_key(|(span, _)| (span.start, span.end));
        let mut denials: Vec<_> = self.errors[diagnostic_start..]
            .iter()
            .filter(|error| !matches!(error.kind, ErrorKind::Warning | ErrorKind::Lint))
            .map(|error| (error.span.start, error.span.end))
            .collect();
        denials.sort_unstable();
        let mut denials = denials.into_iter().peekable();
        let mut covered_until = 0;
        for (span, callable) in calls {
            if uses.consumed.contains(&span) {
                continue;
            }
            if uses.discarded.contains(&span) {
                self.errors.push(errors::async_call_without_await(&callable, span));
                continue;
            }
            while denials.peek().is_some_and(|(start, _)| *start <= span.start) {
                if let Some((_, end)) = denials.next() {
                    covered_until = covered_until.max(end);
                }
            }
            if covered_until >= span.end {
                continue;
            }
            self.errors.push(CompileError::type_error(
                format!("The async call `{callable}` creates a future, not its eventual output value"), span,
            ).with_stable_code("INCAN-T0001").with_hint("Await the call before storing or using its output, or pass the call directly to a future consumer such as spawn(...)."));
        }
    }
}

/// Grouping and propagation preserve the same direct-call identity used by await and task admission.
fn async_call_span(expression: &Spanned<Expr>) -> Span {
    match &expression.node {
        Expr::Paren(inner) | Expr::Try(inner) => async_call_span(inner),
        _ => expression.span,
    }
}

/// Losing overload trials release their deferred call uses and their diagnostic deduplication marks.
#[cfg(test)]
pub(super) fn assert_tentative_call_uses_are_isolated() {
    use super::overload_candidate::CandidateFrame;
    let span = Span::new(0, 6);
    let expression = Spanned::new(
        Expr::Call(
            Box::new(Spanned::new(Expr::Ident("work".into()), Span::new(0, 4))),
            Vec::new(),
            Vec::new(),
        ),
        span,
    );
    let mut checker = TypeChecker::new();
    let frame = CandidateFrame::enter(&mut checker);
    checker.record_async_call_use("work", span);
    drop(frame.finish(&mut checker, Vec::new()));
    checker.finish_async_call_uses(0);
    assert!(checker.errors.is_empty(), "{:?}", checker.errors);

    checker.record_async_call_use("work", span);
    let frame = CandidateFrame::enter(&mut checker);
    checker.consume_async_call(&expression);
    drop(frame.finish(&mut checker, Vec::new()));
    checker.finish_async_call_uses(0);
    assert_eq!(
        checker.errors.len(),
        1,
        "a losing candidate consumed the parent's future"
    );
    checker.errors.clear();

    checker.record_async_call_use("work", span);
    let frame = CandidateFrame::enter(&mut checker);
    checker.discard_async_call(&expression);
    drop(frame.finish(&mut checker, Vec::new()));
    checker.finish_async_call_uses(0);
    assert_eq!(checker.errors.len(), 1);
    assert_eq!(checker.errors[0].kind, ErrorKind::Type);
    checker.errors.clear();

    let frame = CandidateFrame::enter(&mut checker);
    checker.record_async_call_use("work", span);
    let selected = frame.finish(&mut checker, Vec::new());
    selected.publish(&mut checker);
    checker.finish_async_call_uses(0);
    assert_eq!(checker.errors.len(), 1, "the selected candidate lost its future use");
}
