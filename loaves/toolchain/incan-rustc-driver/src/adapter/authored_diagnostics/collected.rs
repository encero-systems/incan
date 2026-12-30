//! Request-local projection of the diagnostics delivered to the ordinary authored emitter.

use incan_frontend::diagnostics::{DiagnosticPosition, DiagnosticRelatedSpan, DiagnosticSpan, StableDiagnostic};
use rustc_errors::formatting::format_diag_messages;
use rustc_errors::{DiagInner, Level, MultiSpan, Suggestions, format_diag_message};
use rustc_span::source_map::SourceMap;
use rustc_span::{FileName, Pos, Span};
use std::sync::{Arc, Mutex};

/// One check owns the collection; its emitter shares only this handle until the native session finishes.
#[derive(Clone)]
pub(crate) struct CollectedDiagnostics {
    values: Arc<Mutex<Vec<StableDiagnostic>>>,
    root: Arc<str>,
}

impl CollectedDiagnostics {
    /// Start an empty collection for the Rust root named by this check, used for a diagnostic without a span.
    pub(crate) fn new(root: String) -> Self {
        Self {
            values: Arc::default(),
            root: root.into(),
        }
    }

    /// Transfer the projected payloads after rustc and its emitter have finished; no diagnostic payload is copied.
    pub(crate) fn take(&self) -> Vec<StableDiagnostic> {
        std::mem::take(&mut *self.values.lock().unwrap_or_else(|poisoned| poisoned.into_inner()))
    }

    /// Observe the remapped diagnostic by reference before the same diagnostic goes to rustc's console emitter.
    /// Diagnostics without a source span use the authored root at its start, as an invocation-wide diagnostic does.
    /// The lock can be recovered after unwinding: it contains only completed, owned public payloads.
    pub(super) fn observe(&self, diagnostic: &DiagInner, map: &SourceMap) {
        let severity = match diagnostic.level() {
            Level::Bug | Level::Fatal | Level::Error | Level::DelayedBug => "error",
            Level::Warning | Level::ForceWarning => "warning",
            _ => return,
        };
        let primary = diagnostic.span.primary_span().and_then(|span| source_span(map, span));
        let mut values = self.values.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let primary = primary.unwrap_or_else(|| DiagnosticSpan {
            file: self.root.to_string(),
            start: DiagnosticPosition {
                line: 1,
                column: 1,
                offset: 0,
            },
            end: DiagnosticPosition {
                line: 1,
                column: 1,
                offset: 0,
            },
        });
        let mut value = StableDiagnostic::from_rust(
            diagnostic.code.map(|code| code.to_string()),
            severity,
            format_diag_messages(&diagnostic.messages, &diagnostic.args).into_owned(),
            primary,
        );
        append_labels(&mut value, &diagnostic.span, diagnostic, map);
        for child in &diagnostic.children {
            let message = format_diag_messages(&child.messages, &diagnostic.args).into_owned();
            if matches!(child.level, Level::Help | Level::OnceHelp) {
                value.hints.push(message);
            } else {
                value.notes.push(message);
            }
            append_labels(&mut value, &child.span, diagnostic, map);
        }
        let suggestions: &[_] = match &diagnostic.suggestions {
            Suggestions::Enabled(values) => values.as_slice(),
            Suggestions::Sealed(values) => values.as_ref(),
            Suggestions::Disabled => &[],
        };
        value.hints.extend(
            suggestions
                .iter()
                .map(|suggestion| format_diag_message(&suggestion.msg, &diagnostic.args).into_owned()),
        );
        values.push(value);
    }
}

/// Preserve secondary authored locations and the compiler's labels in the existing related-span and note fields.
fn append_labels(value: &mut StableDiagnostic, spans: &MultiSpan, diagnostic: &DiagInner, map: &SourceMap) {
    for label in spans.span_labels() {
        let Some(span) = source_span(map, label.span) else {
            continue;
        };
        let label = label
            .label
            .as_ref()
            .map(|message| format_diag_message(message, &diagnostic.args).into_owned());
        if span == value.primary_span {
            if let Some(label) = label {
                value.notes.push(label);
            }
        } else {
            value.related_spans.push(DiagnosticRelatedSpan {
                span,
                label: label.unwrap_or_default(),
            });
        }
    }
}

/// Project a real authored file's span into byte offsets and one-based scalar coordinates, as StableDiagnostic uses.
fn source_span(map: &SourceMap, span: Span) -> Option<DiagnosticSpan> {
    if span.is_dummy() {
        return None;
    }
    let start = map.lookup_char_pos(span.lo());
    let end = map.lookup_char_pos(span.hi());
    let FileName::Real(file) = &start.file.name else {
        return None;
    };
    Some(DiagnosticSpan {
        file: incan_loaf_names::portable(file.local_path()?),
        start: DiagnosticPosition {
            line: start.line,
            column: start.col.to_usize() + 1,
            offset: start.file.original_relative_byte_pos(span.lo()).to_usize(),
        },
        end: DiagnosticPosition {
            line: end.line,
            column: end.col.to_usize() + 1,
            offset: end.file.original_relative_byte_pos(span.hi()).to_usize(),
        },
    })
}
