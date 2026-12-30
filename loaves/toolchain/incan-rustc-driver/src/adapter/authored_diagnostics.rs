//! Present authored spans to rustc's ordinary emitters, keeping native spans in analysis and code generation.

use rustc_errors::annotate_snippet_emitter_writer::AnnotateSnippetEmitter;
use rustc_errors::emitter::{DynEmitter, Emitter, OutputTheme, TimingEvent, stderr_destination};
use rustc_errors::json::JsonEmitter;
use rustc_errors::timings::TimingRecord;
use rustc_errors::{DiagInner, MultiSpan, Suggestions, TerminalUrl};
use rustc_interface::interface::Config;
use rustc_session::config::{ErrorOutputType, Options};
use rustc_span::source_map::SourceMap;
use std::io;
use std::path::Path;
use std::sync::Arc;

mod collected;
pub(crate) use collected::CollectedDiagnostics;

/// Install after rustc creates the session. Preserve the existing hook used to bind dependency observations.
pub(super) fn configure(config: &mut Config, collected: Option<CollectedDiagnostics>) {
    let track = config.track_state.take();
    config.track_state = Some(Box::new(move |session| {
        if let Some(track) = track {
            track(session);
        }
        let map = session.psess.clone_source_map();
        session.dcx().set_emitter(Box::new(AuthoredEmitter {
            inner: emitter(&session.opts, &map),
            map,
            collected,
        }));
    }));
}

/// Use the native session's selected output format and diagnostic options.
fn emitter(options: &Options, map: &Arc<SourceMap>) -> Box<DynEmitter> {
    let unstable = &options.unstable_opts;
    let terminal_url = if unstable.terminal_urls == TerminalUrl::Auto {
        match (std::env::var("COLORTERM").as_deref(), std::env::var("TERM").as_deref()) {
            (Ok("truecolor"), Ok("xterm-256color")) if options.unstable_features.is_nightly_build() => TerminalUrl::Yes,
            _ => TerminalUrl::No,
        }
    } else {
        unstable.terminal_urls
    };
    let source_map = (!unstable.link_only).then(|| Arc::clone(map));
    let ignored = || unstable.ignore_directory_in_diagnostics_source_blocks.clone();
    match options.error_format {
        ErrorOutputType::HumanReadable { kind, color_config } => Box::new(
            AnnotateSnippetEmitter::new(stderr_destination(color_config))
                .sm(source_map)
                .short_message(kind.short)
                .theme(if kind.unicode {
                    OutputTheme::Unicode
                } else {
                    OutputTheme::Ascii
                })
                .diagnostic_width(options.diagnostic_width)
                .macro_backtrace(unstable.macro_backtrace)
                .track_diagnostics(unstable.track_diagnostics)
                .terminal_url(terminal_url)
                .ignored_directories_in_source_blocks(ignored())
                .ui_testing(unstable.ui_testing),
        ),
        ErrorOutputType::Json {
            pretty,
            json_rendered,
            color_config,
        } => Box::new(
            JsonEmitter::new(
                Box::new(io::BufWriter::new(io::stderr())),
                source_map,
                pretty,
                json_rendered,
                color_config,
            )
            .diagnostic_width(options.diagnostic_width)
            .macro_backtrace(unstable.macro_backtrace)
            .track_diagnostics(unstable.track_diagnostics)
            .terminal_url(terminal_url)
            .ignored_directories_in_source_blocks(ignored())
            .ui_testing(unstable.ui_testing),
        ),
    }
}

/// Render with the pinned compiler's ordinary emitter after translating the diagnostic's structured spans.
struct AuthoredEmitter {
    map: Arc<SourceMap>,
    inner: Box<DynEmitter>,
    collected: Option<CollectedDiagnostics>,
}

impl AuthoredEmitter {
    /// Translate annotations, notes and machine-applicable replacement locations together.
    fn remap(&self, mut diagnostic: DiagInner) -> DiagInner {
        self.remap_multispan(&mut diagnostic.span);
        for child in &mut diagnostic.children {
            self.remap_multispan(&mut child.span);
        }
        let suggestions: &mut [_] = match &mut diagnostic.suggestions {
            Suggestions::Enabled(suggestions) => suggestions.as_mut_slice(),
            Suggestions::Sealed(suggestions) => suggestions.as_mut(),
            Suggestions::Disabled => &mut [],
        };
        for part in suggestions
            .iter_mut()
            .flat_map(|suggestion| &mut suggestion.substitutions)
            .flat_map(|substitution| &mut substitution.parts)
        {
            part.span = crate::spans::authored_span(&self.map, part.span);
        }
        diagnostic
    }

    /// Keep all labels attached to the same primary and secondary locations.
    fn remap_multispan(&self, spans: &mut MultiSpan) {
        for label in spans.span_labels() {
            let authored = crate::spans::authored_span(&self.map, label.span);
            if authored != label.span {
                spans.replace(label.span, authored);
            }
        }
    }
}

impl Emitter for AuthoredEmitter {
    /// Keep the compiler's ordinary source map for suggestion and output rendering.
    fn source_map(&self) -> Option<&SourceMap> {
        self.inner.source_map()
    }

    /// Emit one diagnostic after resolving the original line and excerpt.
    fn emit_diagnostic(&mut self, diagnostic: DiagInner) {
        let diagnostic = self.remap(diagnostic);
        if let Some(collected) = &self.collected {
            collected.observe(&diagnostic, &self.map);
        }
        self.inner.emit_diagnostic(diagnostic);
    }

    /// Forward artifact notifications without coordinate translation.
    fn emit_artifact_notification(&mut self, path: &Path, artifact_type: &str) {
        self.inner.emit_artifact_notification(path, artifact_type);
    }

    /// Preserve the chosen renderer's section notifications.
    fn emit_timing_section(&mut self, record: TimingRecord, event: TimingEvent) {
        self.inner.emit_timing_section(record, event);
    }

    /// Translate structured diagnostics emitted as part of a future-compatibility report.
    fn emit_future_breakage_report(&mut self, diagnostics: Vec<DiagInner>) {
        let diagnostics = diagnostics
            .into_iter()
            .map(|diagnostic| self.remap(diagnostic))
            .collect();
        self.inner.emit_future_breakage_report(diagnostics);
    }

    /// Preserve the chosen renderer's unused-extern output.
    fn emit_unused_externs(&mut self, level: rustc_session::lint::Level, unused: &[&str]) {
        self.inner.emit_unused_externs(level, unused);
    }

    /// Preserve the chosen renderer's explanation policy.
    fn should_show_explain(&self) -> bool {
        self.inner.should_show_explain()
    }

    /// Preserve the chosen renderer's color policy.
    fn supports_color(&self) -> bool {
        self.inner.supports_color()
    }
}
