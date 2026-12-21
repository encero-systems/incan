//! One parsed module and the provenance a later stage needs to talk about it.

use std::path::{Path, PathBuf};

use crate::ast::Program;
use crate::diagnostics::SourcePositionIndex;

/// A parsed module together with the source and location it came from.
///
/// This is the product of parsing, so it belongs to the frontend rather than to any one consumer. It was defined in
/// `cli::prelude` until the codegraph producer moved behind the compiler boundary, at which point a compiler-side
/// module would have had to import from `crate::cli` to name its own input — the "backend/oven/lsp -> cli" knot
/// that the workspace layout rewrite (#1478) lists as one of the four to cut before the crate split, pointing the
/// wrong way.
///
/// The crate root re-exports it, so callers that name `incan_frontend::ParsedModule` are unaffected.
#[derive(Clone)]
pub struct ParsedModule {
    /// The module's own name.
    pub name: String,
    /// Path segments for nested modules, such as `["db", "models"]` for `db::models`.
    pub path_segments: Vec<String>,
    /// The authored path used for module binding and compiler diagnostics.
    pub file_path: PathBuf,
    /// Physical source anchor when import resolution found this module through a different spelling.
    pub physical_import_path: Option<PathBuf>,
    /// Line starts built once with the source and shared by diagnostic and codegraph projections.
    pub source_positions: SourcePositionIndex,
    /// Comments and blank lines from the ordinary lexer, requested only for native library sources.
    pub native_trivia: Vec<crate::ast::Span>,
    /// The source text, retained so a diagnostic can quote the span it points at.
    pub source: String,
    /// Original lexer tokens retained only for an explicitly requested editor document.
    pub document_tokens: Option<std::sync::Arc<Vec<crate::lexer::Token>>>,
    /// The parsed program.
    pub ast: Program,
    /// Public feature-gated names from the unprojected module, retained only for missing-feature diagnostics.
    pub gated_exports: Vec<crate::library_manifest::ProviderFactRequirement>,
}

impl ParsedModule {
    /// Locate the source bytes for codegraph navigation using the target already observed during collection.
    pub fn source_anchor(&self) -> &Path {
        self.physical_import_path.as_deref().unwrap_or(&self.file_path)
    }
}
