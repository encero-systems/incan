use miette::{Diagnostic, LabeledSpan, SourceSpan};

use super::{CompileError, ErrorKind};

// ============================================================================
// miette Integration
// ============================================================================

/// Rich diagnostic for miette integration
///
/// Wraps a `CompileError` with source code to provide rich terminal output with highlighted source spans, hints,
/// and related diagnostics.
#[derive(Debug)]
pub struct IncanDiagnostic {
    /// The error message
    pub message: String,
    /// Error code for documentation lookup
    pub code: Option<String>,
    /// The source code where the error occurred
    pub source: miette::NamedSource<String>,
    /// Primary span highlighting the error location
    pub span: SourceSpan,
    /// Label text for the primary span
    pub label: String,
    /// Help text displayed after the error
    pub help: Option<String>,
    /// Related spans (for secondary labels)
    pub related: Vec<LabeledSpan>,
}

impl std::fmt::Display for IncanDiagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for IncanDiagnostic {}

impl Diagnostic for IncanDiagnostic {
    fn code<'a>(&'a self) -> Option<Box<dyn std::fmt::Display + 'a>> {
        self.code
            .as_ref()
            .map(|c| Box::new(c.clone()) as Box<dyn std::fmt::Display>)
    }

    fn labels(&self) -> Option<Box<dyn Iterator<Item = LabeledSpan> + '_>> {
        let mut labels = vec![LabeledSpan::new(
            Some(self.label.clone()),
            self.span.offset(),
            self.span.len(),
        )];
        labels.extend(self.related.iter().cloned());
        Some(Box::new(labels.into_iter()))
    }

    fn help<'a>(&'a self) -> Option<Box<dyn std::fmt::Display + 'a>> {
        self.help
            .as_ref()
            .map(|h| Box::new(h.clone()) as Box<dyn std::fmt::Display>)
    }

    fn source_code(&self) -> Option<&dyn miette::SourceCode> {
        Some(&self.source)
    }
}

impl IncanDiagnostic {
    /// Create a new diagnostic from a CompileError and source code
    pub fn from_error(error: &CompileError, file_name: &str, source: &str) -> Self {
        let span_start = crate::source_security::escaped_offset(source, error.span.start);
        let span_end = crate::source_security::escaped_offset(source, error.span.end);
        let span_len = span_end.saturating_sub(span_start).max(1);

        // Combine hints into help text
        let help = if error.hints().is_empty() && error.notes().is_empty() {
            if error.related_declarations().is_empty() {
                None
            } else {
                Some(
                    error
                        .related_declarations()
                        .iter()
                        .map(|related| format!("note: {}: {}", related.label, related.identity.render_compact()))
                        .collect::<Vec<_>>()
                        .join("\n"),
                )
            }
        } else {
            let mut help_text = String::new();
            for note in error.notes() {
                help_text.push_str("note: ");
                help_text.push_str(note);
                help_text.push('\n');
            }
            for related in error.related_declarations() {
                help_text.push_str("note: ");
                help_text.push_str(&related.label);
                help_text.push_str(": ");
                help_text.push_str(&related.identity.render_compact());
                help_text.push('\n');
            }
            for hint in error.hints() {
                help_text.push_str("hint: ");
                help_text.push_str(hint);
                help_text.push('\n');
            }
            Some(help_text.trim_end().to_string())
        };

        // Generate error code based on kind
        let code = match error.kind {
            ErrorKind::Type => Some("E0001".to_string()),
            ErrorKind::Syntax => Some("E0002".to_string()),
            ErrorKind::Error => Some("E0000".to_string()),
            ErrorKind::Warning => Some("W0001".to_string()),
            ErrorKind::Lint => Some("L0001".to_string()),
        };

        Self {
            message: crate::source_security::escape_controls(&error.message).into_owned(),
            code,
            source: miette::NamedSource::new(
                crate::source_security::escape_controls(file_name),
                crate::source_security::escape_controls(source).into_owned(),
            ),
            span: SourceSpan::new(span_start.into(), span_len),
            label: error
                .primary_label()
                .map(|label| crate::source_security::escape_controls(label).into_owned())
                .unwrap_or_else(|| error.kind.to_string()),
            help: help.map(|text| crate::source_security::escape_controls(&text).into_owned()),
            related: vec![],
        }
    }

    /// Add a related span (for multi-location errors)
    pub fn with_related(mut self, message: impl Into<String>, start: usize, len: usize) -> Self {
        self.related.push(LabeledSpan::new(Some(message.into()), start, len));
        self
    }
}
