//! Diagnostics as a command outcome: the failure shape every driver stage returns when the program does not
//! check, and the warning renderers the stages share.
//!
//! `CliDiagnosticFailure` keeps the name it had while it lived under the CLI so its many constructors do not churn
//! in this move; it is the driver's type. The CLI renders it, the LSP maps it to publish-diagnostics, codegraph
//! records it — none of them shape it.

use std::cell::RefCell;
use std::collections::HashMap;

use crate::error::CliError;
use incan_frontend::ast::Span;
use incan_frontend::diagnostics;
use incan_frontend::parsed_module::ParsedModule;
use incan_semantics_core::SymbolOrigin;

/// One authored source file available for projecting a related declaration in another semantic origin.
#[derive(Debug, Clone)]
pub struct CliDiagnosticSource {
    /// Source path shown to the user.
    pub file_path: String,
    /// Authored source whose coordinates the declaration span uses.
    pub source: String,
}

impl CliDiagnosticSource {
    /// The module's source as a related file, named as every diagnostic names its module.
    pub fn of_module(module: &ParsedModule) -> Self {
        Self {
            file_path: module_file_name(module),
            source: module.source.clone(),
        }
    }
}

/// The name a diagnostic gives the file of `module`: the path the unit authors, which is what the developer typed and
/// what the editor matches. The unit's paths take the host's separator when the unit is read, so the name never mixes
/// separators.
pub fn module_file_name(module: &ParsedModule) -> String {
    module.file_path.to_string_lossy().into_owned()
}

/// Source files keyed by the semantic origins that own their declaration spans.
pub type CliDiagnosticSources = HashMap<SymbolOrigin, CliDiagnosticSource>;
/// One compiler diagnostic with enough source context for either human or machine-readable rendering.
#[derive(Debug, Clone)]
pub struct CliDiagnostic {
    pub file_path: String,
    pub source: String,
    pub error: diagnostics::CompileError,
    pub phase: diagnostics::DiagnosticPhase,
}

impl CliDiagnostic {
    /// One diagnostic at a span of `module`, which names the module's file and quotes its source.
    pub fn in_module(
        module: &ParsedModule,
        error: diagnostics::CompileError,
        phase: diagnostics::DiagnosticPhase,
    ) -> Self {
        Self {
            file_path: module_file_name(module),
            source: module.source.clone(),
            error,
            phase,
        }
    }
}

/// Structured failure produced by shared CLI collection/typechecking helpers.
#[derive(Debug, Clone)]
pub struct CliDiagnosticFailure {
    pub diagnostics: Vec<CliDiagnostic>,
    /// Sources available for rendering declarations outside a diagnostic's primary file.
    pub related_sources: CliDiagnosticSources,
    /// Non-fatal diagnostics gathered before the failure, reported but never re-rendered.
    ///
    /// Kept apart from `diagnostics` because these have already been printed to stderr as they were produced.
    /// Folding them in would print them twice for a human, while dropping them would make the machine-readable
    /// report inconsistent: a file with both a warning and an error would report only the error, even though the
    /// same file reports the warning fine when it compiles.
    pub warnings: Vec<CliDiagnostic>,
}

impl CliDiagnosticFailure {
    /// Build one structured diagnostic failure while preserving the source text needed for JSON span projection.
    pub fn single(
        file_path: impl Into<String>,
        source: impl Into<String>,
        error: diagnostics::CompileError,
        phase: diagnostics::DiagnosticPhase,
    ) -> Self {
        Self {
            diagnostics: vec![CliDiagnostic {
                file_path: file_path.into(),
                source: source.into(),
                error,
                phase,
            }],
            related_sources: HashMap::new(),
            warnings: Vec::new(),
        }
    }

    /// Build one structured failure from errors that all belong to `module`, named as every diagnostic names it.
    pub fn in_module(
        module: &ParsedModule,
        errors: Vec<diagnostics::CompileError>,
        phase: diagnostics::DiagnosticPhase,
    ) -> Self {
        Self::from_errors(module_file_name(module), module.source.as_str(), errors, phase)
    }

    /// Build one structured failure from parser or typechecker errors that all belong to the same source file.
    pub fn from_errors(
        file_path: impl Into<String>,
        source: impl Into<String>,
        errors: Vec<diagnostics::CompileError>,
        phase: diagnostics::DiagnosticPhase,
    ) -> Self {
        let file_path = file_path.into();
        let source = source.into();
        Self {
            diagnostics: errors
                .into_iter()
                .map(|error| CliDiagnostic {
                    file_path: file_path.clone(),
                    source: source.clone(),
                    error,
                    phase,
                })
                .collect(),
            related_sources: HashMap::new(),
            warnings: Vec::new(),
        }
    }

    /// Whether the failure consists only of source diagnostics (lexing, parsing, import resolution and typechecking),
    /// which unchanged inputs reproduce exactly. Resource, tooling and source-reading failures stay retryable, so no
    /// caller may retain them as a deterministic outcome.
    pub fn reproducible(&self) -> bool {
        !self.diagnostics.is_empty()
            && self.diagnostics.iter().all(|diagnostic| {
                matches!(
                    diagnostic.phase,
                    diagnostics::DiagnosticPhase::Lex
                        | diagnostics::DiagnosticPhase::Parse
                        | diagnostics::DiagnosticPhase::Typecheck
                        | diagnostics::DiagnosticPhase::Import
                )
            })
    }

    /// Render the failing diagnostics through the existing source-highlighted human diagnostic formatter.
    ///
    /// Warnings are deliberately excluded: they were already shown when they were produced.
    pub fn render_human(&self) -> String {
        let mut rendered = String::new();
        for diagnostic in &self.diagnostics {
            rendered.push_str(&diagnostics::format_error_with_related_sources(
                &diagnostic.file_path,
                &diagnostic.source,
                &diagnostic.error,
                |origin| {
                    self.related_sources
                        .get(origin)
                        .map(|source| (source.file_path.as_str(), source.source.as_str()))
                },
            ));
            rendered.push('\n');
        }
        rendered.trim_end().to_string()
    }
}

impl From<CliError> for CliDiagnosticFailure {
    fn from(error: CliError) -> Self {
        Self::single(
            "<command>",
            "",
            diagnostics::CompileError::new(error.message, Span::default()),
            diagnostics::DiagnosticPhase::Tooling,
        )
    }
}

/// Classify diagnostics emitted by the typechecker from their narrow catalog ownership or their authored span.
pub fn typecheck_diagnostic_phase(
    module: &ParsedModule,
    error: &diagnostics::CompileError,
) -> diagnostics::DiagnosticPhase {
    if error.stable_code().is_some_and(|code| code.starts_with("INCAN-I")) {
        diagnostics::DiagnosticPhase::Import
    } else {
        diagnostics::phase_for_typecheck_span(&module.ast, error.span)
    }
}

thread_local! {
    /// Request-local warning output for a service caller; ordinary commands continue writing directly to stderr.
    static WARNING_OUTPUT: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
}

/// Restore an enclosing request's warning sink even if the operation unwinds.
struct WarningOutputScope {
    previous: Option<Vec<String>>,
}

impl Drop for WarningOutputScope {
    /// Restore the previous scope without leaking one request's diagnostics into another request.
    fn drop(&mut self) {
        WARNING_OUTPUT.with(|output| output.replace(self.previous.take()));
    }
}

/// Capture the existing formatted warnings for one synchronous driver operation, preserving nested request scopes.
///
/// The operation's result is unchanged, including failures. Service clients replay the returned strings through
/// their request's stderr channel; direct callers that do not enter this scope retain immediate stderr output.
pub fn capture_warning_output<T>(operation: impl FnOnce() -> T) -> (T, Vec<String>) {
    let scope = WarningOutputScope {
        previous: WARNING_OUTPUT.with(|output| output.replace(Some(Vec::new()))),
    };
    let result = operation();
    let warnings = WARNING_OUTPUT
        .with(|output| output.borrow_mut().take())
        .unwrap_or_default();
    drop(scope);
    (result, warnings)
}

/// Deliver already formatted warning text to the current request or ordinary command stderr.
/// This also carries manifest diagnostics, which must not disappear into an owner's private log.
pub fn emit_warning_output(rendered: String) {
    WARNING_OUTPUT.with(|output| {
        if let Some(warnings) = output.borrow_mut().as_mut() {
            warnings.push(rendered);
        } else {
            eprint!("{rendered}");
        }
    });
}

/// Render one module's non-fatal diagnostics through the current request's warning sink.
///
/// Warnings never fail a command, so they are shown the moment they are produced rather than held until a
/// machine-readable report is assembled: `run`, `build`, and `fmt` invocations that never emit JSON must still
/// surface them.
pub fn render_module_warnings(file_path: &str, source: &str, warnings: &[diagnostics::CompileError]) {
    for warning in warnings {
        let rendered = diagnostics::format_error(file_path, source, warning);
        emit_warning_output(rendered);
    }
}

/// Project one module's non-fatal parser diagnostics into the structured shape machine-readable reports consume.
///
/// Parser warnings are read back off [`ParsedModule::ast`] rather than captured at parse time because the parse
/// pass is shared by commands that never typecheck; keeping collection here lets the report gather both warning
/// classes in one deterministic sweep without changing when the user first sees them.
pub fn parser_warning_diagnostics(module: &ParsedModule) -> Vec<CliDiagnostic> {
    module
        .ast
        .warnings
        .iter()
        .map(|warning| CliDiagnostic::in_module(module, warning.clone(), diagnostics::DiagnosticPhase::Parse))
        .collect()
}

/// Project one module's non-fatal typechecker diagnostics into the same structured shape.
///
/// Warnings and errors share [`CliDiagnostic`] deliberately: severity already travels on `CompileError::kind` and
/// survives into `StableDiagnostic::severity`, so which collection a diagnostic arrived in carries no information the
/// payload does not already hold.
pub fn typecheck_warning_diagnostics(
    module: &ParsedModule,
    warnings: &[diagnostics::CompileError],
) -> Vec<CliDiagnostic> {
    warnings
        .iter()
        .map(|warning| CliDiagnostic::in_module(module, warning.clone(), typecheck_diagnostic_phase(module, warning)))
        .collect()
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::{CliDiagnostic, CliDiagnosticFailure, CliDiagnosticSource, module_file_name};
    use incan_frontend::ast::Span;
    use incan_frontend::diagnostics::{CompileError, DiagnosticPhase, SourcePositionIndex};
    use incan_frontend::parsed_module::ParsedModule;
    use incan_frontend::{lexer, parser};
    use std::path::PathBuf;

    /// The module `main` with `source`, at the path the unit authors as `authored`.
    fn module(authored: &str, source: &str) -> Result<ParsedModule, String> {
        let tokens = lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        let ast = parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        Ok(ParsedModule {
            name: "main".into(),
            path_segments: vec!["main".into()],
            file_path: incan_loaf_names::authored(PathBuf::from(authored)),
            physical_import_path: None,
            native_trivia: Vec::new(),
            source_positions: SourcePositionIndex::new(source),
            source: source.to_string(),
            document_tokens: None,
            ast,
            gated_exports: Vec::new(),
        })
    }

    /// Every kind of diagnostic site names the module's file by the path the unit authors, on this host: a diagnostic,
    /// a related source, a failure and a rendered message.
    #[test]
    fn every_diagnostic_names_its_module_as_the_unit_authors_it() -> Result<(), String> {
        let source = "def main() -> None:\n    pass\n";
        let authored = ["project", "src", "main.incn"].join(std::path::MAIN_SEPARATOR_STR);
        let module = module(&authored, source)?;
        let error = || CompileError::new("refused".to_string(), Span::default());

        assert_eq!(module_file_name(&module), authored);
        let diagnostic = CliDiagnostic::in_module(&module, error(), DiagnosticPhase::Typecheck);
        assert_eq!(
            (diagnostic.file_path.as_str(), diagnostic.source.as_str()),
            (authored.as_str(), source)
        );
        let related = CliDiagnosticSource::of_module(&module);
        assert_eq!(
            (related.file_path.as_str(), related.source.as_str()),
            (authored.as_str(), source)
        );
        let failure = CliDiagnosticFailure::in_module(&module, vec![error(), error()], DiagnosticPhase::Parse);
        assert!(
            failure
                .diagnostics
                .iter()
                .all(|diagnostic| diagnostic.file_path == authored)
        );
        let rendered = incan_frontend::diagnostics::format_error(&module_file_name(&module), &module.source, &error());
        assert!(rendered.contains(&authored), "{rendered}");
        Ok(())
    }
}
