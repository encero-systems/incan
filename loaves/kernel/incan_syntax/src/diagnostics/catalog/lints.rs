//! Advisory diagnostics (non-fatal).
//!
//! Nothing here stops compilation. Style suggestions use `ErrorKind::Lint` and render as hints; diagnostics that
//! report genuinely wrong-but-compilable code use `ErrorKind::Warning` so tooling shows them as warnings rather
//! than downgrading them to a hint.

use crate::ast::Span;

use super::super::CompileError;

/// Build the lint warning emitted for an unused local binding.
pub fn unused_variable(name: &str, span: Span) -> CompileError {
    CompileError::lint(format!("Unused variable '{}'", name), span)
        .with_hint("Prefix with underscore to silence: _".to_string() + name)
}

/// Build the lint warning emitted for an unused import.
pub fn unused_import(name: &str, span: Span) -> CompileError {
    CompileError::lint(format!("Unused import '{}'", name), span).with_hint("Remove the import or use it")
}

/// Build the lint warning emitted for a wildcard match arm.
pub fn wildcard_match(span: Span) -> CompileError {
    CompileError::lint(
        "Using wildcard '_' in match - consider handling all cases explicitly".to_string(),
        span,
    )
}

/// Build the warning emitted for statements that can never run because their block already returned.
///
/// `unreachable` covers the whole dead tail of one block so a long dead region reports once instead of once per
/// statement, and `return_span` points at the `return` that ended the block. This is deliberately block-local: it
/// follows a `return` statement within a single block and does not model divergence through `if`/`else`, `match`,
/// loops, or `break`, which would need a real control-flow graph and risks false positives on reachable code.
pub fn unreachable_code_after_return(unreachable: Span, return_span: Span) -> CompileError {
    CompileError::warning("Unreachable code after `return`".to_string(), unreachable)
        .with_stable_code("INCAN-T0101")
        .with_related_span(return_span, "This `return` always exits the block first")
        .with_hint("Remove the unreachable statements, or move them above the `return`")
}

/// Warn that a later branch cannot be selected because an earlier pattern matches every value of its subject.
pub fn unreachable_branch_after_pattern(branch: Span, pattern: Span) -> CompileError {
    CompileError::warning("Unreachable branch after a covering pattern".to_string(), branch)
        .with_stable_code("INCAN-T0101")
        .with_related_span(pattern, "This pattern matches every value of its subject")
}

/// Warn when two different names in one source scope have the same UTS #39 skeleton.
pub fn confusable_identifier(name: &str, earlier: &str, span: Span, earlier_span: Span) -> CompileError {
    CompileError::warning(
        format!("Identifier `{name}` looks like `{earlier}` in the same scope"),
        span,
    )
    .with_stable_code("INCAN-T0136")
    .with_related_span(earlier_span, format!("`{earlier}` was declared here"))
    .with_hint(format!(
        "Rename `{name}` or `{earlier}` so the two names are visually distinct"
    ))
}

/// Warn that an explicit local declaration hides another local or parameter in the same callable.
pub fn local_binding_shadowed(name: &str, span: Span, hidden: Span) -> CompileError {
    CompileError::warning(
        format!("Local declaration of '{name}' shadows an existing binding"),
        span,
    )
    .with_stable_code("INCAN-T0145")
    .with_related_span(hidden, "The shadowed binding was declared here")
}

/// Preview lint: a `key not in table` test guards an insert of the same key, which `setdefault` does in one call.
pub fn map_entry_insert(table: &str, key: &str, test: Span, insert: Span) -> CompileError {
    CompileError::lint(
        format!("`{key} not in {table}` guards `{table}[{key}] = ...`; one dict method does both"),
        test,
    )
    .with_stable_code("INCAN-T0152")
    .with_related_span(insert, "The insert of the tested key")
    .with_hint(format!("Write `{table}.setdefault({key}, default)`"))
}

/// Preview lint: a `key in table` test guards an index of the same key, which `get` answers in one call.
pub fn map_entry_index(table: &str, key: &str, test: Span) -> CompileError {
    CompileError::lint(
        format!("`{key} in {table}` guards an index of `{table}[{key}]`; one dict method does both"),
        test,
    )
    .with_stable_code("INCAN-T0152")
    .with_hint(format!(
        "Write `match {table}.get({key})`, or `{table}.setdefault({key}, default)` to change the stored value"
    ))
}
