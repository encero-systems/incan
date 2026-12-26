//! Core error types for the Incan compiler diagnostics pipeline.
//!
//! This module defines [`CompileError`] — the single error type threaded through the lexer, parser, and typechecker —
//! along with its severity ([`ErrorKind`]) and plain-text rendering helpers.

use incan_semantics_core::{CanonicalSymbolId, SymbolOrigin};
use serde::{Deserialize, Serialize};

use super::terminal::{blank_as_wide, shown_width, standard_error_takes_color};
use crate::ast::Span;

/// A secondary source location that explains one compiler diagnostic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelatedSpan {
    /// Source range associated with the diagnostic.
    pub span: Span,
    /// Compiler-owned explanation of why this location is related.
    pub label: String,
}

/// A declaration related to a diagnostic, identified in its own source coordinate system.
///
/// Unlike [`RelatedSpan`], this never implies that the declaration's byte offsets belong to the diagnostic's
/// primary file. Tooling may project it to another file only after resolving [`CanonicalSymbolId::origin`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelatedDeclaration {
    /// Canonical identity carrying the declaration origin and provider-local source span.
    pub identity: CanonicalSymbolId,
    /// A more specific source site inside the declaring file, when the annotation is about a use.
    pub site_span: Option<Span>,
    /// Compiler-owned explanation of why this declaration is related.
    pub label: String,
}

/// Optional prose and structured detail carried only by diagnostics that supply supplementary context.
///
/// Keeping this payload out of the common [`CompileError`] layout matters because parser APIs return `Result<_,
/// CompileError>` pervasively. The indirection preserves a compact error variant for ordinary syntax and type errors
/// while still retaining rich facts when a producer supplies them.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
struct StructuredDiagnosticDetails {
    primary_label: Option<String>,
    notes: Vec<String>,
    hints: Vec<String>,
    related_spans: Vec<RelatedSpan>,
    related_declarations: Vec<RelatedDeclaration>,
    expected: Option<String>,
    actual: Option<String>,
    stable_code: Option<DiagnosticCode>,
}

/// A catalog-owned code whose serialized string has no lifetime relationship with the catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(transparent)]
struct DiagnosticCode(&'static str);

impl<'de> Deserialize<'de> for DiagnosticCode {
    /// Resolve a stored code through the same catalog selection used by live diagnostics.
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let code = String::deserialize(deserializer)?;
        super::explain(&code)
            .map(|entry| Self(entry.code))
            .ok_or_else(|| serde::de::Error::custom(format!("unknown diagnostic code {code}")))
    }
}

/// A compile-time error with location information.
///
/// Every diagnostic produced by the Incan compiler is represented as a `CompileError`. The [`errors`](super::errors)
/// and [`lints`](super::lints) catalog modules provide constructor functions that build well-formatted instances with
/// appropriate hints and notes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompileError {
    /// Human-readable error message (the main line shown to the user).
    pub message: String,
    /// Source location where the error was detected.
    pub span: Span,
    /// Severity / category of the diagnostic.
    pub kind: ErrorKind,
    /// Supplementary prose and structured tooling facts, allocated only when a producer adds them.
    details: Option<Box<StructuredDiagnosticDetails>>,
}

impl CompileError {
    /// Create a generic error (kind = [`ErrorKind::Error`]).
    pub fn new(message: String, span: Span) -> Self {
        Self {
            message,
            span,
            kind: ErrorKind::Error,
            details: None,
        }
    }

    /// Create a syntax error (kind = [`ErrorKind::Syntax`]).
    pub fn syntax(message: String, span: Span) -> Self {
        Self {
            message,
            span,
            kind: ErrorKind::Syntax,
            details: None,
        }
    }

    /// Create a type error (kind = [`ErrorKind::Type`]).
    pub fn type_error(message: String, span: Span) -> Self {
        Self {
            message,
            span,
            kind: ErrorKind::Type,
            details: None,
        }
    }

    /// Create a non-fatal warning (kind = [`ErrorKind::Warning`]).
    ///
    /// Warnings do not prevent compilation. They surface in the CLI output and LSP diagnostics as yellow squiggles /
    /// `warning:` labels.
    pub fn warning(message: String, span: Span) -> Self {
        Self {
            message,
            span,
            kind: ErrorKind::Warning,
            details: None,
        }
    }

    /// Create a non-fatal lint advisory.
    pub fn lint(message: String, span: Span) -> Self {
        Self {
            message,
            span,
            kind: ErrorKind::Lint,
            details: None,
        }
    }

    /// Append a contextual note ("= note: …") to this error.
    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.structured_details_mut().notes.push(note.into());
        self
    }

    /// Label the primary source range with the role it plays in this diagnostic.
    pub fn with_primary_label(mut self, label: impl Into<String>) -> Self {
        self.structured_details_mut().primary_label = Some(label.into());
        self
    }

    /// Append an actionable hint ("= hint: …") to this error.
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.structured_details_mut().hints.push(hint.into());
        self
    }

    /// Attach a second compiler-owned source location to this diagnostic.
    pub fn with_related_span(mut self, span: Span, label: impl Into<String>) -> Self {
        self.structured_details_mut().related_spans.push(RelatedSpan {
            span,
            label: label.into(),
        });
        self
    }

    /// Attach a declaration whose source offsets belong to its canonical origin rather than the primary file.
    pub fn with_related_declaration(mut self, identity: CanonicalSymbolId, label: impl Into<String>) -> Self {
        self.structured_details_mut()
            .related_declarations
            .push(RelatedDeclaration {
                identity,
                site_span: None,
                label: label.into(),
            });
        self
    }

    /// Attach a checked site in the file that owns the supplied declaration without changing its identity.
    pub fn with_related_declaration_at(
        mut self,
        identity: CanonicalSymbolId,
        site_span: Span,
        label: impl Into<String>,
    ) -> Self {
        self.structured_details_mut()
            .related_declarations
            .push(RelatedDeclaration {
                identity,
                site_span: Some(site_span),
                label: label.into(),
            });
        self
    }

    /// Attach structured expected and actual values without requiring tooling to parse prose.
    pub fn with_expected_actual(mut self, expected: impl Into<String>, actual: impl Into<String>) -> Self {
        let details = self.structured_details_mut();
        details.expected = Some(expected.into());
        details.actual = Some(actual.into());
        self
    }

    /// Select a narrow catalog code for a diagnostic with a stable public problem class.
    pub fn with_stable_code(mut self, code: &'static str) -> Self {
        self.structured_details_mut().stable_code = Some(DiagnosticCode(code));
        self
    }

    /// Return contextual notes in insertion order, borrowing an empty slice when none were supplied.
    pub fn notes(&self) -> &[String] {
        self.details.as_deref().map_or(&[], |details| details.notes.as_slice())
    }

    /// Return the compiler-owned label for the primary source range, when one was supplied.
    pub fn primary_label(&self) -> Option<&str> {
        self.details
            .as_deref()
            .and_then(|details| details.primary_label.as_deref())
    }

    /// Return actionable hints in insertion order, borrowing an empty slice when none were supplied.
    pub fn hints(&self) -> &[String] {
        self.details.as_deref().map_or(&[], |details| details.hints.as_slice())
    }

    /// Return compiler-owned secondary locations for structured tooling projections.
    pub fn related_spans(&self) -> &[RelatedSpan] {
        self.details
            .as_deref()
            .map_or(&[], |details| details.related_spans.as_slice())
    }

    /// Return compiler-owned declarations whose offsets belong to their canonical source origins.
    pub fn related_declarations(&self) -> &[RelatedDeclaration] {
        self.details
            .as_deref()
            .map_or(&[], |details| details.related_declarations.as_slice())
    }

    /// Return the structured expected value or type, when the diagnostic provides one.
    pub fn expected(&self) -> Option<&str> {
        self.details.as_deref().and_then(|details| details.expected.as_deref())
    }

    /// Return the structured actual value or type, when the diagnostic provides one.
    pub fn actual(&self) -> Option<&str> {
        self.details.as_deref().and_then(|details| details.actual.as_deref())
    }

    /// Return the narrow stable catalog code selected by the diagnostic producer, when present.
    pub fn stable_code(&self) -> Option<&'static str> {
        self.details
            .as_deref()
            .and_then(|details| details.stable_code.map(|code| code.0))
    }

    /// Return the optional structured payload, allocating it only for a rich diagnostic.
    fn structured_details_mut(&mut self) -> &mut StructuredDiagnosticDetails {
        self.details
            .get_or_insert_with(|| Box::new(StructuredDiagnosticDetails::default()))
    }

    /// Separate the position-free recipe from the source ranges of the revision that produced this diagnostic.
    /// Related declarations keep their canonical identity in the recipe; only their declaration sites move to the
    /// ranges, so a caller can bind each one to its own origin.
    pub fn into_recipe(self) -> (DiagnosticRecipe, DiagnosticRanges) {
        let mut ranges = DiagnosticRanges {
            primary: self.span,
            related: Vec::new(),
            declarations: Vec::new(),
        };
        let details = self.details.map(|details| {
            let details = *details;
            ranges.related = details.related_spans.iter().map(|related| related.span).collect();
            ranges.declarations = details
                .related_declarations
                .iter()
                .map(|related| related.identity.declaration_span)
                .collect();
            Box::new(RecipeDetails {
                primary_label: details.primary_label,
                notes: details.notes,
                hints: details.hints,
                related_labels: details.related_spans.into_iter().map(|related| related.label).collect(),
                related_declarations: details
                    .related_declarations
                    .into_iter()
                    .map(|mut related| {
                        related.identity.declaration_span = Span::default();
                        related
                    })
                    .collect(),
                expected: details.expected,
                actual: details.actual,
                stable_code: details.stable_code,
            })
        });
        let recipe = DiagnosticRecipe {
            message: self.message,
            kind: self.kind,
            details,
        };
        (recipe, ranges)
    }
}

/// Position-free content of one diagnostic: its category, catalog wording, supplements and stable code choice.
///
/// [`CompileError::into_recipe`] produces it, and [`DiagnosticRecipe::diagnostic`] binds it to the source ranges of
/// the current revision again. The value holds no source coordinate of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticRecipe {
    message: String,
    kind: ErrorKind,
    details: Option<Box<RecipeDetails>>,
}

/// Supplementary prose and structured facts of a recipe; related locations keep only their labels.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RecipeDetails {
    primary_label: Option<String>,
    notes: Vec<String>,
    hints: Vec<String>,
    related_labels: Vec<String>,
    related_declarations: Vec<RelatedDeclaration>,
    expected: Option<String>,
    actual: Option<String>,
    stable_code: Option<DiagnosticCode>,
}

/// The source ranges of one diagnostic in one revision, in the order its producer attached them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticRanges {
    /// Primary location.
    pub primary: Span,
    /// Secondary locations, one per related-span label.
    pub related: Vec<Span>,
    /// Declaration sites, one per related declaration, each in its own origin's coordinates.
    pub declarations: Vec<Span>,
}

impl DiagnosticRecipe {
    /// Severity and category, readable without binding the recipe to a revision.
    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// The canonical declarations this recipe relates to, without their declaration sites.
    pub fn related_declarations(&self) -> &[RelatedDeclaration] {
        self.details
            .as_deref()
            .map_or(&[], |details| details.related_declarations.as_slice())
    }

    /// Rebuild the complete diagnostic at the given ranges. Returns `None` when the ranges do not supply exactly one
    /// location per related label and declaration, so a binding can never drop or invent a supplement.
    pub fn diagnostic(&self, ranges: &DiagnosticRanges) -> Option<CompileError> {
        let details = match self.details.as_deref() {
            None => {
                if !ranges.related.is_empty() || !ranges.declarations.is_empty() {
                    return None;
                }
                None
            }
            Some(details) => {
                if details.related_labels.len() != ranges.related.len()
                    || details.related_declarations.len() != ranges.declarations.len()
                {
                    return None;
                }
                Some(Box::new(StructuredDiagnosticDetails {
                    primary_label: details.primary_label.clone(),
                    notes: details.notes.clone(),
                    hints: details.hints.clone(),
                    related_spans: details
                        .related_labels
                        .iter()
                        .zip(&ranges.related)
                        .map(|(label, span)| RelatedSpan {
                            span: *span,
                            label: label.clone(),
                        })
                        .collect(),
                    related_declarations: details
                        .related_declarations
                        .iter()
                        .zip(&ranges.declarations)
                        .map(|(related, span)| {
                            let mut related = related.clone();
                            related.identity.declaration_span = *span;
                            related
                        })
                        .collect(),
                    expected: details.expected.clone(),
                    actual: details.actual.clone(),
                    stable_code: details.stable_code,
                }))
            }
        };
        Some(CompileError {
            message: self.message.clone(),
            span: ranges.primary,
            kind: self.kind,
            details,
        })
    }
}

/// Severity level for a [`CompileError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ErrorKind {
    /// General compilation error.
    Error,
    /// Syntax / parse error.
    Syntax,
    /// Type-checking error.
    Type,
    /// Non-fatal warning.
    Warning,
    /// Style / lint advisory.
    Lint,
}

impl std::fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ErrorKind::Error => write!(f, "error"),
            ErrorKind::Syntax => write!(f, "syntax error"),
            ErrorKind::Type => write!(f, "type error"),
            ErrorKind::Warning => write!(f, "warning"),
            ErrorKind::Lint => write!(f, "lint"),
        }
    }
}

/// Format an error with source context and return as a `String`.
///
/// Produces a rustc-style diagnostic with a header, source line, underline caret, notes and hints. Useful for
/// CLI error handling where errors are collected into a `Result` instead of printed immediately.
pub fn format_error(file_name: &str, source: &str, error: &CompileError) -> String {
    format_error_with_related_sources(file_name, source, error, |_| None)
}

/// Format a diagnostic while resolving related declarations into the source files their canonical origins own.
///
/// A declaration whose source is unavailable remains a named package/module note; its provider-local byte offsets
/// are never interpreted in the primary file's coordinate system.
pub fn format_error_with_related_sources<'a>(
    file_name: &str,
    source: &str,
    error: &CompileError,
    source_for_origin: impl FnMut(&SymbolOrigin) -> Option<(&'a str, &'a str)>,
) -> String {
    format_error_at_sources(file_name, source, error, source_for_origin, None)
}

/// One external annotation, in its own source coordinate system.
pub enum SourceExcerpt<'a> {
    /// Checked offsets and available text from the same file.
    Text {
        /// Display name of the related file.
        file: &'a str,
        /// Exact authored text.
        source: &'a str,
        /// Checked byte range in that text.
        span: Span,
        /// Reader-facing role of the related location.
        label: &'a str,
    },
    /// Recorded producer coordinates when the source itself is unavailable.
    Coordinates {
        /// Display name of the unavailable related file.
        file: &'a str,
        /// Recorded one-based line.
        line: i64,
        /// Recorded one-based column.
        column: i64,
        /// Reader-facing role of the related location.
        label: &'a str,
    },
}

/// Render a diagnostic with a related source place beside the checked use, using the same gutter as check.
pub fn format_error_with_excerpt(
    file_name: &str,
    source: &str,
    error: &CompileError,
    excerpt: Option<SourceExcerpt<'_>>,
) -> String {
    format_error_at_sources(file_name, source, error, |_| None, excerpt)
}

/// Use the same heading, annotations and help for every diagnostic, including cross-file and coordinate-only sites.
fn format_error_at_sources<'a>(
    file_name: &str,
    source: &str,
    error: &CompileError,
    mut source_for_origin: impl FnMut(&SymbolOrigin) -> Option<(&'a str, &'a str)>,
    excerpt: Option<SourceExcerpt<'_>>,
) -> String {
    let style = if standard_error_takes_color() {
        ["\x1b[31m", "\x1b[36m", "\x1b[33m", "\x1b[1m", "\x1b[0m"]
    } else {
        [""; 5]
    };
    let [red, cyan, yellow, bold, reset] = style;
    let kind_color = match error.kind {
        ErrorKind::Error | ErrorKind::Syntax | ErrorKind::Type => red,
        ErrorKind::Warning | ErrorKind::Lint => yellow,
    };
    let heading = match error.stable_code() {
        Some(code) => format!("{}[{code}]", severity_name(error.kind)),
        None => error.kind.to_string(),
    };
    let mut out = format!(
        "{bold}{kind_color}{heading}{reset}{bold}: {message}{reset}\n",
        message = crate::source_security::escape_controls(&error.message),
    );
    let primary_label = error.primary_label().or_else(|| {
        error
            .related_spans()
            .iter()
            .find(|related| related.span == error.span)
            .map(|related| related.label.as_str())
    });
    let mut annotations = vec![SourceAnnotation {
        span: error.span,
        label: primary_label,
        style: SourceAnnotationStyle::Primary,
    }];
    annotations.extend(
        error
            .related_spans()
            .iter()
            .filter(|related| related.span != error.span)
            .map(|related| SourceAnnotation {
                span: related.span,
                label: Some(related.label.as_str()),
                style: SourceAnnotationStyle::Related,
            }),
    );
    render_source_annotations(&mut out, file_name, source, &mut annotations, kind_color, cyan, reset);
    if let Some(excerpt) = excerpt {
        match excerpt {
            SourceExcerpt::Text {
                file,
                source,
                span,
                label,
            } => render_source_annotations(
                &mut out,
                file,
                source,
                &mut [SourceAnnotation {
                    span,
                    label: Some(label),
                    style: SourceAnnotationStyle::Related,
                }],
                kind_color,
                cyan,
                reset,
            ),
            SourceExcerpt::Coordinates {
                file,
                line,
                column,
                label,
            } => {
                let place = format!("{file}:{line}:{column}: {label}");
                out.push_str(&format!(
                    "  {cyan}-->{reset} {}\n",
                    crate::source_security::escape_controls(&place)
                ));
            }
        }
    }
    let mut unresolved = Vec::new();
    for related in error.related_declarations() {
        match source_for_origin(&related.identity.origin) {
            Some((related_file, related_source)) => render_source_annotations(
                &mut out,
                related_file,
                related_source,
                &mut [SourceAnnotation {
                    span: related.site_span.unwrap_or(related.identity.declaration_span),
                    label: Some(&related.label),
                    style: SourceAnnotationStyle::Related,
                }],
                kind_color,
                cyan,
                reset,
            ),
            None => unresolved.push(related),
        }
    }
    for note in error.notes() {
        out.push_str(&format!(
            "  {cyan}= note:{reset} {}\n",
            crate::source_security::escape_controls(note)
        ));
    }
    for related in unresolved {
        let origin = display_origin(&related.identity.origin);
        let location = match related.site_span {
            Some(span) => format!("{origin}, bytes {}..{}", span.start, span.end),
            None => origin,
        };
        let note = format!("{} ({location})", related.label);
        out.push_str(&format!(
            "  {cyan}= note:{reset} {}\n",
            crate::source_security::escape_controls(&note)
        ));
    }
    for hint in error.hints() {
        out.push_str(&format!(
            "  {cyan}= hint:{reset} {}\n",
            crate::source_security::escape_controls(hint)
        ));
    }
    out
}

/// The visual role of one source annotation.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SourceAnnotationStyle {
    /// The source range at which the diagnostic is reported.
    Primary,
    /// Compiler-owned evidence related to the primary range.
    Related,
}

/// One labeled source range rendered by the shared diagnostic gutter.
#[derive(Clone, Copy)]
struct SourceAnnotation<'a> {
    span: Span,
    label: Option<&'a str>,
    style: SourceAnnotationStyle,
}

/// Render labeled ranges from one source through the established rustc-style gutter.
///
/// Primary diagnostics and cross-file declarations use this same renderer. The location header points at the primary
/// annotation when the block has one, while the labeled ranges remain in source order.
fn render_source_annotations(
    out: &mut String,
    file_name: &str,
    source: &str,
    annotations: &mut [SourceAnnotation<'_>],
    kind_color: &str,
    cyan: &str,
    reset: &str,
) {
    let Some(location) = annotations
        .iter()
        .find(|annotation| annotation.style == SourceAnnotationStyle::Primary)
        .or_else(|| annotations.first())
        .map(|annotation| annotation.span)
    else {
        return;
    };
    let (line, start, text) = get_line_info(source, location.start);
    // A reader counts characters, as the JSON report does.
    // `start` begins a character inside the line's text, so it always has a column.
    let column = i64::try_from(start + 1)
        .ok()
        .and_then(|bytes| incan_semantics_core::native_positions::scalar_column(text, bytes))
        .map_or(1, |column| usize::try_from(column).unwrap_or(usize::MAX));
    let file_name = crate::source_security::escape_controls(file_name);
    out.push_str(&format!("  {cyan}-->{reset} {file_name}:{line}:{column}\n"));
    annotations.sort_by_key(|annotation| {
        (
            annotation.span.start,
            annotation.style == SourceAnnotationStyle::Related,
        )
    });
    let width = annotations
        .iter()
        .map(|annotation| get_line_info(source, annotation.span.start).0)
        .max()
        .unwrap_or(1)
        .to_string()
        .len();
    out.push_str(&format!("  {cyan}{:>width$} |{reset}\n", ""));
    let mut shown_line = None;
    for annotation in annotations {
        let (line, start, text) = get_line_info(source, annotation.span.start);
        let before = crate::source_security::escape_controls(&text[..start]);
        let visible_text = crate::source_security::escape_controls(text);
        if shown_line != Some(line) {
            out.push_str(&format!("  {cyan}{line:>width$} |{reset} {visible_text}\n"));
            shown_line = Some(line);
        }
        let (color, marker) = match annotation.style {
            SourceAnnotationStyle::Primary => (kind_color, '^'),
            SourceAnnotationStyle::Related => (cyan, '-'),
        };
        let underline = marker
            .to_string()
            .repeat(visible_underline_len(annotation.span, start, text));
        let label = annotation.label.map_or(String::new(), |label| {
            format!(" {}", crate::source_security::escape_controls(label))
        });
        out.push_str(&format!(
            "  {cyan}{:>width$} |{reset} {}{color}{underline}{reset}{label}\n",
            "",
            blank_as_wide(&before),
        ));
    }
}

/// Collapse type and syntax subclasses to the user-facing severity used beside a stable catalog code.
fn severity_name(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::Error | ErrorKind::Syntax | ErrorKind::Type => "error",
        ErrorKind::Warning => "warning",
        ErrorKind::Lint => "lint",
    }
}

/// Name an unavailable source by its semantic owner without leaking meaningless provider-local byte offsets.
fn display_origin(origin: &SymbolOrigin) -> String {
    match origin {
        SymbolOrigin::Module(path) => format!("module `{}`", path.join(".")),
        SymbolOrigin::Package { library, module_path } => {
            format!("package `{library}`, module `{}`", module_path.join("."))
        }
        SymbolOrigin::RustCrate(path) => format!("Rust item `{}`", path.join("::")),
        SymbolOrigin::Builtin => "compiler builtin".to_string(),
    }
}

/// Measure the underline of a range that starts at byte `start` of its first line, in the cells that the range fills
/// once every control character is shown as its source escape. A range over several lines ends with that line.
fn visible_underline_len(span: Span, start: usize, line_text: &str) -> usize {
    let length = span.end.saturating_sub(span.start);
    let end = line_text.floor_char_boundary(start.saturating_add(length));
    line_text.get(start..end).map_or(1, |text| {
        shown_width(&crate::source_security::escape_controls(text)).max(1)
    })
}

/// Print an error with source context (simple implementation)
pub fn print_error(file_name: &str, source: &str, error: &CompileError) {
    eprint!("{}", format_error(file_name, source, error));
}

/// Get the line number of a byte offset, the offset within the line's text, and that text. The text has neither the
/// line's break, LF or CRLF, nor a byte-order mark. The offset within it is where a character starts, at most the
/// text's length.
fn get_line_info(source: &str, offset: usize) -> (usize, usize, &str) {
    let offset = offset.min(source.len());
    let mut line_num = 1;
    let mut line_start = incan_semantics_core::native_positions::first_line_start(source);

    for (i, c) in source.char_indices() {
        if i >= offset {
            break;
        }
        if c == '\n' {
            line_num += 1;
            line_start = i + 1;
        }
    }

    let line_end = source[line_start..]
        .find('\n')
        .map(|i| line_start + i)
        .unwrap_or(source.len());

    let line_text = source[line_start..line_end].trim_end_matches('\r');
    let start = line_text.floor_char_boundary(offset.saturating_sub(line_start));

    (line_num, start, line_text)
}

#[cfg(test)]
mod tests {
    use super::{CompileError, DiagnosticRanges, Span, format_error, get_line_info};

    /// A message about a file with CRLF line breaks and a byte-order mark is the one about the same file without them:
    /// no carriage return and no mark is printed, and lines, columns and underlines are the same.
    #[test]
    fn crlf_and_a_byte_order_mark_leave_the_message() -> Result<(), Box<dyn std::error::Error>> {
        let lf = "x = 1\n  value = other\n";
        for (text, whole_line) in [("x", false), ("other", false), ("value", true)] {
            let message = |source: &str| -> Result<String, Box<dyn std::error::Error>> {
                let start = source.find(text).ok_or("missing text")?;
                let end = if whole_line { source.len() } else { start + text.len() };
                let error = CompileError::type_error("wrong".to_string(), Span::new(start, end));
                Ok(format_error("main.incn", source, &error))
            };
            let crlf = lf.replace('\n', "\r\n");
            let expected = message(lf)?;
            assert_eq!(message(&crlf)?, expected);
            assert_eq!(message(&format!("\u{FEFF}{lf}"))?, expected);
            assert_eq!(message(&format!("\u{FEFF}{crlf}"))?, expected);
        }
        Ok(())
    }

    /// Columns count characters, and an underline stands below its text as a terminal shows it, after accented, wide
    /// and combining characters and tabs.
    #[test]
    fn an_underline_stands_below_text_that_is_not_ascii() -> Result<(), Box<dyn std::error::Error>> {
        for (line, column, blank, cells) in [
            ("ab = other", 6, "     ", 5),
            ("é = \"ü\" + other", 11, "          ", 5),
            ("n = \"日本\" + other", 12, "             ", 5),
            ("e\u{301} = other", 6, "    ", 5),
            ("\tif é: other", 8, "\t      ", 5),
        ] {
            let start = line.find("other").ok_or("missing text")?;
            let error = CompileError::type_error("wrong".to_string(), Span::new(start, start + 5));
            let message = without_color(&format_error("main.incn", &format!("{line}\n"), &error));
            assert!(message.contains(&format!("main.incn:1:{column}\n")), "{message}");
            assert!(
                message.contains(&format!(" | {blank}{}\n", "^".repeat(cells))),
                "{message}"
            );
        }
        // The range itself is wide, and one that ends inside a character underlines whole ones.
        for (end, cells) in [(6, 4), (5, 2)] {
            let error = CompileError::type_error("wrong".to_string(), Span::new(0, end));
            let message = without_color(&format_error("main.incn", "日本 = 1\n", &error));
            assert!(message.contains(&format!(" | {}\n", "^".repeat(cells))), "{message}");
        }
        Ok(())
    }

    /// Supplementary text and tooling facts preserve diagnostic content without growing the common error carrier.
    #[test]
    fn structured_details_stay_out_of_the_common_error_layout() -> Result<(), Box<dyn std::error::Error>> {
        let bare = CompileError::type_error("type mismatch".to_string(), Span::new(8, 11));
        assert!(bare.notes().is_empty());
        assert!(bare.hints().is_empty());
        assert!(bare.details.is_none());
        let error = bare
            .with_primary_label("used here")
            .with_note("the operand is text")
            .with_hint("convert the operand")
            .with_expected_actual("int", "str")
            .with_related_span(Span::new(0, 3), "value declared here");

        assert_eq!(error.expected(), Some("int"));
        assert_eq!(error.primary_label(), Some("used here"));
        assert_eq!(error.notes(), ["the operand is text"]);
        assert_eq!(error.hints(), ["convert the operand"]);
        assert_eq!(error.actual(), Some("str"));
        assert_eq!(error.related_spans().len(), 1);

        // The recipe holds every supplement without a coordinate, and binds to moved ranges exactly.
        let (recipe, ranges) = error.clone().into_recipe();
        assert_eq!(ranges.primary, Span::new(8, 11));
        assert_eq!(ranges.related, [Span::new(0, 3)]);
        assert_eq!(recipe.diagnostic(&ranges), Some(error.clone()));
        let moved = DiagnosticRanges {
            primary: Span::new(20, 23),
            related: vec![Span::new(12, 15)],
            declarations: Vec::new(),
        };
        let rebound = recipe.diagnostic(&moved).ok_or("one range per related label")?;
        assert_eq!(rebound.into_recipe(), (recipe.clone(), moved));
        let missing = DiagnosticRanges {
            primary: Span::new(20, 23),
            related: Vec::new(),
            declarations: Vec::new(),
        };
        assert_eq!(recipe.diagnostic(&missing), None, "a binding never drops a supplement");
        assert!(
            std::mem::size_of::<CompileError>() <= 128,
            "CompileError must remain small enough for pervasive Result<_, CompileError> parser APIs: error={}, span={}",
            std::mem::size_of::<CompileError>(),
            std::mem::size_of::<Span>()
        );
        Ok(())
    }

    #[test]
    fn test_get_line_info() {
        let source = "line 1\nline 2\nline 3";

        let (line, start, text) = get_line_info(source, 0);
        assert_eq!(line, 1);
        assert_eq!(start, 0);
        assert_eq!(text, "line 1");

        let (line, start, text) = get_line_info(source, 7);
        assert_eq!(line, 2);
        assert_eq!(start, 0);
        assert_eq!(text, "line 2");

        let (line, start, text) = get_line_info(source, 10);
        assert_eq!(line, 2);
        assert_eq!(start, 3);
        assert_eq!(text, "line 2");

        let error = CompileError::type_error("conflict".into(), Span::new(14, 16))
            .with_stable_code("INCAN-T0001")
            .with_related_span(Span::new(0, 6), "reader starts here")
            .with_related_span(Span::new(14, 16), "source changes here");
        let rendered = format_error("sample.incn", source, &error);
        assert!(rendered.contains("error[INCAN-T0001]"));
        assert!(rendered.contains("reader starts here"));
        assert!(rendered.contains("source changes here"));
    }

    /// Terminal diagnostics never reproduce a raw bidirectional control from source, labels, notes or hints.
    #[test]
    fn rendered_diagnostics_escape_bidirectional_controls() {
        let source = "left\u{202e}right";
        let error = CompileError::syntax("raw \u{202e} control".to_string(), Span::new(4, 7))
            .with_primary_label("control \u{202e} here")
            .with_note("note \u{202e}")
            .with_hint("hint \u{202e}");
        let rendered = format_error("sample.incn", source, &error);
        assert!(rendered.contains("left\\u{202e}right"));
        assert!(rendered.contains("raw \\u{202e} control"));
        assert!(!rendered.contains('\u{202e}'));
    }

    /// Take the renderer's own color codes out, which it writes when the tests run in a terminal.
    fn without_color(rendered: &str) -> String {
        ["\x1b[31m", "\x1b[36m", "\x1b[33m", "\x1b[1m", "\x1b[0m"]
            .iter()
            .fold(rendered.to_owned(), |text, code| text.replace(code, ""))
    }

    /// A source file cannot drive the terminal that shows a diagnostic about it, by its text, its name or a message
    /// that quotes it, and the underline still stands below the refused character.
    #[test]
    fn rendered_diagnostics_show_control_characters() -> Result<(), String> {
        for control in ['\0', '\u{7}', '\u{8}', '\u{1b}', '\u{7f}', '\u{9b}'] {
            let source = format!("x = 1 {control}[31m\n");
            let Err(refused) = crate::lexer::lex(&source) else {
                return Err(format!("{control:?} was accepted in code"));
            };
            let error = refused
                .first()
                .ok_or("a refusal without an error")?
                .clone()
                .with_primary_label(format!("label {control}"))
                .with_note(format!("note {control}"))
                .with_hint(format!("hint {control}"));
            let rendered = without_color(&format_error(&format!("sample{control}.incn"), &source, &error));
            let shown = crate::source_security::unicode_scalar_escape(control);
            assert!(!rendered.contains(control), "{rendered:?}");
            assert!(rendered.contains(&format!("1 | x = 1 {shown}[31m\n")), "{rendered}");
            let underline = format!("  |       {} label {shown}\n", "^".repeat(shown.len()));
            assert!(rendered.contains(&underline), "{rendered}");
        }
        Ok(())
    }
}
