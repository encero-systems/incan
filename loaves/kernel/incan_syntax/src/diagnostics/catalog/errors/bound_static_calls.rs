//! A native static trait call must name a selected associated-function declaration.

use crate::ast::Span;
use crate::diagnostics::CompileError;
use crate::diagnostics::stable::RUST_BOUND_STATIC_CALL_CODE;

/// Refuse unsupported static lookup through a type parameter, retaining its checked Rust bounds in the remedy.
pub fn rust_bound_static_call(parameter: &str, method: &str, bounds: &[&str], span: Span) -> CompileError {
    CompileError::type_error(
        format!(
            "Static call `{parameter}.{method}(...)` through Rust trait bound(s) `{}` is not supported",
            bounds.join(", "),
        ),
        span,
    )
    .with_stable_code(RUST_BOUND_STATIC_CALL_CODE)
    .with_hint(format!(
        "Import the Rust trait that declares `{method}` and call `Trait.{method}(...)` with an explicit result type, or call the associated function on a concrete native type",
    ))
}
