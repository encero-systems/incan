//! Errors about assignment compatibility and replacement of borrowed iteration storage.

use crate::ast::Span;
use crate::diagnostics::CompileError;

/// Report a chained assignment whose targets have different types and whose value's type is not fully known (#1806).
///
/// A value such as `make_empty()` returning `list[_]` would have to take one type for every target, and targets of
/// different types (`list[int]` and `list[str]`; `list[int]` and `list[i64]` are one type) leave none to give it. A
/// value built only from literals and builtin empty constructors is evaluated once per target instead and never
/// reaches this refusal.
pub fn chained_assignment_value_has_no_one_type(
    first_target_ty: &str,
    other_target_ty: &str,
    value_ty: &str,
    span: Span,
) -> CompileError {
    CompileError::type_error(
        format!(
            "The targets of this chained assignment have different types ('{first_target_ty}' and \
             '{other_target_ty}'), and the value's type '{value_ty}' is not fully known, so it has no one type to take"
        ),
        span,
    )
    .with_hint("Assign each target in its own statement")
}

/// Refuse invalidating storage a list loop still borrows, before native borrowing could observe a dangling iterator.
/// The checker words its dict and set refusals under the same code.
pub fn iterated_place_replacement(place: &str, span: Span) -> CompileError {
    CompileError::type_error(
        format!("Cannot replace '{place}' or its parent while iterating '{place}'"),
        span,
    )
    .with_stable_code("INCAN-T0121")
    .with_hint("Finish the borrowed iteration before replacing the collection, or iterate an explicit clone")
}
