//! Explain the launch refusal for a capability grant needing its full package name.

use super::super::DiagnosticCatalogEntry;

/// One declared capability has a full name the unrecognized grant must use.
pub(super) const UNQUALIFIED_CAPABILITY: DiagnosticCatalogEntry = DiagnosticCatalogEntry {
    code: incan_semantics_core::authority::UNQUALIFIED_CAPABILITY_CODE,
    title: "Capability grant needs its full name",
    severity: "error",
    phase: "tooling",
    summary: "A grant names an unknown capability whose full declared name is available.",
    explanation: "The launch is refused. The diagnostic names the declared capability and the one full grant name to write. A name ending in the written name is shown only when no other declared capability ends in it. An ambiguous or absent correction leaves the plain unknown-capability diagnostic.",
    examples: &["A grant of main.inspect is refused when the program declares app.main.inspect."],
    common_causes: &["A program-owned capability grant uses a shorter name."],
    fixes: &["Replace the capability name in the grant with the full name shown by the diagnostic."],
    docs_url: None,
};
