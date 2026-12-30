//! The authored Rust source refusal without a native error code.

use super::DiagnosticCatalogEntry;

/// The catalog identity of an authored Rust diagnostic with no native error code.
pub const RUST_SOURCE_REFUSED_CODE: &str = "INCAN-R0001";

pub(super) const RUST_SOURCE_REFUSED: DiagnosticCatalogEntry = DiagnosticCatalogEntry {
    code: RUST_SOURCE_REFUSED_CODE,
    title: "The Rust compiler refused this source",
    severity: "error",
    phase: "rustc",
    summary: "The pinned Rust compiler reported a source diagnostic without a Rust error code.",
    explanation: "A Loaf's authored Rust facet is checked in the same native session as its Incan sources. Rust diagnostics that carry an E-code keep it. This code identifies a Rust source diagnostic that has no native code, including macro errors and lint warnings. The diagnostic instance retains its original severity, authored source location, message, notes and help.",
    examples: &["compile_error!(\"repair this Rust source\");"],
    common_causes: &["A Rust macro refused an input.", "A Rust lint reported a source issue."],
    fixes: &[
        "Read the Rust diagnostic at the reported file and line, including its notes and help.",
        "Correct the Rust source or macro input and run incan check again.",
    ],
    docs_url: None,
};
