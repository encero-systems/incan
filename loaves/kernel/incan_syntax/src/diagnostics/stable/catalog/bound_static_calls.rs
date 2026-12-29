//! A static native call needs a declaring trait or a concrete native owner.

use super::super::DiagnosticCatalogEntry;

/// Static lookup on an open type parameter has no selected native associated-function declaration.
pub(super) const RUST_BOUND_STATIC_CALL: DiagnosticCatalogEntry = DiagnosticCatalogEntry {
    code: "INCAN-T0158",
    title: "Rust-bound static call requires qualification",
    severity: "error",
    phase: "typecheck",
    summary: "A type parameter's Rust bound does not select a static native function through the type parameter name.",
    explanation: "Value methods use the parameter's checked trait bounds. Static calls instead name the declaring Rust trait, with an expected result that fixes Self, or a concrete native type. A call such as T.default() has no supported type-parameter static lookup and is refused at its source call.",
    examples: &["def make[T with Default]() -> T:\n    return T.default()"],
    common_causes: &[
        "A static trait function is called through an open type parameter rather than its declaring trait.",
    ],
    fixes: &["Name the declaring Rust trait and annotate the result, such as value: T = Default.default()."],
    docs_url: None,
};

/// Stable code shared by the call-site refusal and its public catalog entry.
pub const RUST_BOUND_STATIC_CALL_CODE: &str = RUST_BOUND_STATIC_CALL.code;
