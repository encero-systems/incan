//! The refusal of a lazy reader that leaves its body while it reads a local in place (`flow::lazy_escapes`).

use super::flow::{Graph, LoanId, Root};
use super::report::display_place;
use crate::diagnostics::CompileError;

/// Refuse a generator or iterator that is returned or yielded while it still reads a local of its body. The error
/// names the reader, the local it reads and where that local ends, points at the read and at the later use that kept
/// the local from moving into the reader, and gives both fixes in the program's words: build the reader after the
/// local's last use, so the local moves into it, or hand on the collected values.
pub(super) fn escaped_reader(graph: &Graph, node: usize, loan: LoanId, used: Option<usize>) -> CompileError {
    let escape = graph.lazy_escapes.iter().find(|escape| escape.node == node);
    let reader = escape.map_or_else(
        || "the generator".to_owned(),
        |escape| format!("`{}`", escape.holder.declaration_name),
    );
    let collected = escape.map_or_else(
        || "the collected values".to_owned(),
        |escape| format!("`{}.collect()`", escape.holder.declaration_name),
    );
    let yielded = escape.is_some_and(|escape| escape.yielded);
    let borrowed = &graph.loans[loan.0];
    let place = display_place(&borrowed.source);
    let function = &graph.owner.declaration_name;
    let (exit, ends, hand_on) = if yielded {
        ("yielded", format!("`{function}` finishes"), "yield")
    } else {
        ("returned", format!("`{function}` returns"), "return")
    };
    let span = graph.nodes[node].span;
    let mut error = CompileError::type_error(
        format!("{reader} cannot be {exit}: it reads `{place}`, which ends when {ends}"),
        span,
    )
    .with_stable_code("INCAN-T0001")
    .with_related_span(borrowed.span, format!("{reader} reads `{place}` in place from here"));
    let local = match &borrowed.source.root {
        Root::Binding(local) => Some(local),
        Root::Temporary { .. } | Root::DeferredEnvironment { .. } => None,
    };
    let hint = match used {
        Some(used) => {
            error = error.with_related_span(
                graph.nodes[used].span,
                format!("`{place}` is used again here, so {reader} borrows it instead of taking it"),
            );
            format!(
                "Build {reader} after the last use of `{place}`, so `{place}` moves into it, or {hand_on} {collected}"
            )
        }
        None => format!("{hand_on} {collected}, or build {reader} from a whole local list it can take"),
    };
    if let Some(local) = local {
        error = error.with_related_span(
            local.declaration_span,
            format!("`{}` ends when {ends}", local.declaration_name),
        );
    }
    error.with_hint(hint)
}
