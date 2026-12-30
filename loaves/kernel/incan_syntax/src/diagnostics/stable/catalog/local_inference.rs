//! The annotation refusal for payloads left undetermined by their body.

use super::super::DiagnosticCatalogEntry;

/// An empty value has no checked use that determines its payload type.
pub(super) const LOCAL_TYPE_NOT_INFERRED: DiagnosticCatalogEntry = DiagnosticCatalogEntry {
    code: "INCAN-T0156",
    title: "Type needs an annotation",
    severity: "error",
    phase: "typecheck",
    summary: "An expression or empty local initializer leaves a payload type undetermined.",
    explanation: "A local initialized with None or an empty list, dict or set takes its payload types from compatible uses in the same body, including later assignments, declared returns and typed arguments. Match arms also share their determined payloads, and an expected Result gives its transformed channel to a map callback. When no context determines those types, annotate the declaration or callback result. The compiler does not choose an arbitrary payload type.",
    examples: &["def main() -> None:\n    mut found = None"],
    common_causes: &["An absent value or empty collection has no use that fixes its payload types."],
    fixes: &["Add a type annotation, such as `mut found: Option[str] = None` or `mut items: list[int] = []`."],
    docs_url: None,
};

/// Stable code shared by payload inference diagnostics and their catalog explanation.
pub const LOCAL_TYPE_NOT_INFERRED_CODE: &str = LOCAL_TYPE_NOT_INFERRED.code;
