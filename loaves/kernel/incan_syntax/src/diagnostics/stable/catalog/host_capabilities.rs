//! The reserved policy namespace for bundled runtime capabilities.

use super::super::DiagnosticCatalogEntry;

/// A package or project module claims a capability policy path reserved to the runtime.
pub(super) const RESERVED_HOST_CAPABILITY: DiagnosticCatalogEntry = DiagnosticCatalogEntry {
    code: "INCAN-T0157",
    title: "Reserved host capability namespace",
    severity: "error",
    phase: "typecheck",
    summary: "A capability declaration claims the reserved host.* policy namespace.",
    explanation: "Only the bundled runtime owns host.* capabilities. A capability's policy path comes from its checked declaration owner and module path, never from an alias or import spelling. Package-defined capabilities must live under their own package identity; requiring a host capability does not grant it.",
    examples: &["A project capability read declared in host/fs.incn would claim host.fs.read."],
    common_causes: &["A project module or package declares a capability under the host policy root."],
    fixes: &[
        "Move the capability to your own package namespace and reference bundled host capabilities in requires when needed.",
    ],
    docs_url: None,
};

/// The stable code shared by the declaration refusal and its explanation.
pub const RESERVED_HOST_CAPABILITY_CODE: &str = RESERVED_HOST_CAPABILITY.code;
