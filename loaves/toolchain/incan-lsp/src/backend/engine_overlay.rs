//! Versioned diagnostics, checked signatures and saved builds through Incan's persistent editor overlay.

use std::borrow::Cow;
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use super::live_documents::resolved;
use super::overlay_transport::{OverlayTransport, Transaction};
use crate::diagnostics::LineIndex;
use incan_semantics_core::native_positions::first_line_start;
use incan_syntax::ast::Span;
use incan_syntax::editor_document::{EDITOR_DOCUMENT_SCHEMA, EditorDocument};
use incan_syntax::editor_loaves::EditorLoaves;
use serde::Serialize;
use serde_json::Value;
use tower_lsp::lsp_types::{Diagnostic, DiagnosticSeverity, NumberOrString, Position, Range, Url};

/// The document an overlay request answers with.
const OVERLAY_SCHEMA: &str = "incan.overlay-diagnostics/2";
const HOVER_SCHEMA: &str = "incan.overlay-hover/1";
const LOAVES_SCHEMA: &str = "incan.overlay-loaves/1";
const GRAPH_SCHEMA: &str = "incan.overlay-graph/1";
const MODEL_SCHEMA: &str = "incan.overlay-model/1";
const CALLER_SCHEMA: &str = "incan.overlay-caller/1";
const DOCUMENTS_SCHEMA: &str = "incan.overlay-documents/1";
/// The one Oven overlay selected for an editor connection.
pub(super) struct OverlaySession {
    profile: Arc<str>,
    transport: OverlayTransport,
    documents: Mutex<AcknowledgedDocuments>,
}

/// What one check of a buffer answered: the document's diagnostics and, when the check reached the document's
/// checker, the engine's editor document of that same check.
pub(super) struct CheckedAnswer {
    pub(super) diagnostics: Vec<Diagnostic>,
    pub(super) document: Option<EditorDocument>,
}

impl OverlaySession {
    /// Preserve the user's artifact profile for all requests on this connection.
    pub(super) fn new(profile: Arc<str>) -> Self {
        Self {
            profile,
            transport: OverlayTransport::default(),
            documents: Mutex::default(),
        }
    }

    /// End the served connection before confirming editor shutdown.
    pub(super) fn shutdown(&self) -> Result<(), String> {
        self.transport.shutdown()
    }

    /// Ask the engine for one document's diagnostics and editor document with `source` as its unsaved buffer.
    pub(super) fn diagnostics(
        &self,
        path: &Path,
        uri: &Url,
        source: &str,
        version: i32,
        open_sources: &OpenSources,
    ) -> Result<CheckedAnswer, String> {
        let version = version.max(0);
        let answer = self.serve(path, Some(source), version, Ask::Diagnostics(open_sources))?;
        Ok(CheckedAnswer {
            diagnostics: document_diagnostics(path, uri, source, &answer, version)?,
            document: answered_document(&answer),
        })
    }

    /// The hits of one navigation ask over the editor view's export of the document with `source` as its buffer: hits
    /// for a definition, references or prepare ask, and `{item, ranges}` calls for an incoming or outgoing one.
    pub(super) fn graph(
        &self,
        path: &Path,
        source: &str,
        version: i32,
        open_sources: &OpenSources,
        ask: serde_json::Value,
    ) -> Result<Vec<serde_json::Value>, String> {
        let version = version.max(0);
        let answer = self.serve(path, Some(source), version, Ask::Graph(open_sources, ask))?;
        if let Some(reason) = answer["error"].as_str() {
            return Err(reason.to_string());
        }
        if answer["schema"] != GRAPH_SCHEMA || answer["version"] != i64::from(version) {
            return Err("overlay graph answer names another schema or document version".into());
        }
        Ok(answer["hits"].as_array().cloned().unwrap_or_default())
    }

    /// The contract model the installed compiler selects at `path` (a project, a source in one, a bundle file or a
    /// `.incnlib`) by logical name or stable id, under the editor's profile: an `incan.overlay-model/1` answer.
    pub(super) fn model(&self, path: &Path, name: &str, format: &str) -> Result<serde_json::Value, String> {
        let answer = self.serve(&resolved(path), None, 0, Ask::Model { name, format })?;
        if let Some(reason) = answer["error"].as_str() {
            return Err(reason.to_string());
        }
        if answer["schema"] != MODEL_SCHEMA {
            return Err("overlay model answer names another schema".into());
        }
        Ok(answer)
    }

    /// Query the persistent Oven for a workspace library's checked caller surface.
    pub(super) fn caller(&self, path: &Path, library: &str) -> Result<Vec<String>, String> {
        let answer = self.serve(&resolved(path), None, 0, Ask::Caller(library))?;
        if let Some(reason) = answer["error"].as_str() {
            return Err(reason.to_owned());
        }
        if answer["schema"] != CALLER_SCHEMA {
            return Err("overlay caller answer names another schema".into());
        }
        let eligible = answer["eligible"]
            .as_object()
            .ok_or("overlay caller answer has no eligible exports")?;
        Ok(eligible.keys().cloned().collect())
    }

    /// The Loaf index of the program `path` belongs to, as the compiler reads it from the Loaf artifacts.
    pub(super) fn loaf_index(&self, path: &Path) -> Result<EditorLoaves, String> {
        let answer = self.serve(path, None, 0, Ask::Loaves)?;
        if let Some(reason) = answer["error"].as_str() {
            return Err(reason.to_string());
        }
        if answer["schema"] != LOAVES_SCHEMA {
            return Err("overlay Loaf answer names another schema".into());
        }
        serde_json::from_value(answer["loaves"].clone())
            .map_err(|error| format!("overlay Loaf answer is malformed: {error}"))
    }

    /// Ask the same served overlay for the signature at the checked declaration token.
    pub(super) fn private_function_signature(
        &self,
        path: &Path,
        source: &str,
        version: i32,
        span: Span,
    ) -> Result<Option<String>, String> {
        // Neither side counts a byte-order mark as a column.
        let prefix = source
            .get(first_line_start(source)..span.start)
            .ok_or("invalid declaration start")?;
        let token = source.get(span.start..span.end).ok_or("invalid declaration range")?;
        // The authored overlay reads Unicode scalar columns. The LSP response retains UTF-16 coordinates.
        let line = prefix.bytes().filter(|byte| *byte == b'\n').count() + 1;
        let column = prefix.rsplit('\n').next().map_or(0, |row| row.chars().count()) + 1;
        let end_column = column + token.chars().count();
        let answer = self.serve(
            path,
            Some(source),
            version,
            Ask::Hover {
                line,
                column,
                end_column,
            },
        )?;
        if let Some(reason) = answer["error"].as_str() {
            return Err(reason.to_string());
        }
        if answer["schema"] != HOVER_SCHEMA || answer["version"] != i64::from(version) {
            return Err("overlay hover answer names another schema or document version".into());
        }
        match answer.get("hover") {
            Some(serde_json::Value::Null) => Ok(None),
            Some(serde_json::Value::String(signature)) => Ok(Some(signature.clone())),
            _ => Err("overlay hover answer has no signature field".into()),
        }
    }

    /// Build the editor's saved bytes, under the path the document's checks name, so both use one editor view. Clients
    /// that supply only a path request the current disk source.
    pub(super) fn saved(&self, path: &Path, text: Option<&str>) -> Result<(), String> {
        let answered = self.serve(&resolved(path), text, 0, Ask::Build)?;
        if let Some(reason) = answered["error"].as_str() {
            return Err(reason.to_string());
        }
        if answered["ok"] != true {
            return Err("the saved document's build overlay did not build".into());
        }
        Ok(())
    }

    /// Keep publication and the query in one slot so the query sees the document set it names.
    fn serve(&self, path: &Path, source: Option<&str>, version: i32, ask: Ask<'_>) -> Result<Value, String> {
        let mut transaction = self.transport.transaction()?;
        let sources = ask.sources();
        let mut wire = OverlayRequest {
            source: path,
            buffer: None,
            documents_generation: None,
            version,
            ask: ask.wire(path),
        };
        if let (Some(sources), Some(source)) = (sources, source) {
            let sources = view_sources(sources, path, source);
            return self.serve_view(&mut transaction, &mut wire, &sources);
        }
        let staged = source.map(stage_buffer).transpose()?;
        wire.buffer = Some(staged.as_ref().map_or(path, tempfile::NamedTempFile::path));
        transaction.answer(&self.profile, encode_request(&wire)?)
    }

    /// Restore the complete set if the transport replays a request on a newly started Oven.
    fn serve_view(
        &self,
        transaction: &mut Transaction<'_>,
        wire: &mut OverlayRequest<'_>,
        sources: &OpenSources,
    ) -> Result<Value, String> {
        let mut documents = self
            .documents
            .lock()
            .map_err(|_| "overlay document state is poisoned")?;
        for retry in [false, true] {
            let attempt = (|| {
                if !documents.publish(transaction, &self.profile, sources)? {
                    return Ok(None);
                }
                wire.documents_generation = Some(documents.generation);
                let answer = transaction.answer(&self.profile, encode_request(wire)?)?;
                Ok((!documents_missing(&answer)).then_some(answer))
            })();
            match attempt {
                Ok(Some(answer)) => return Ok(answer),
                Ok(None) if !retry => *documents = AcknowledgedDocuments::default(),
                Ok(None) => {
                    *documents = AcknowledgedDocuments::default();
                    return Err("the overlay did not retain the acknowledged documents".into());
                }
                Err(reason) => {
                    *documents = AcknowledgedDocuments::default();
                    return Err(reason);
                }
            }
        }
        Err("the overlay did not settle the document request".into())
    }
}

/// The answer's editor document, only when it describes the very bytes the answer's diagnostics were checked from.
pub(super) fn answered_document(answer: &serde_json::Value) -> Option<EditorDocument> {
    let document: EditorDocument = serde_json::from_value(answer.get("document")?.clone()).ok()?;
    let same_bytes = answer["source_sha256"].as_str() == Some(document.source_sha256.as_str());
    (document.schema == EDITOR_DOCUMENT_SCHEMA && same_bytes).then_some(document)
}

/// What one overlay request asks the engine for.
enum Ask<'a> {
    Diagnostics(&'a OpenSources),
    Build,
    Loaves,
    Graph(&'a OpenSources, serde_json::Value),
    Caller(&'a str),
    Model {
        name: &'a str,
        format: &'a str,
    },
    Hover {
        line: usize,
        column: usize,
        end_column: usize,
    },
}

type OpenSources = HashMap<PathBuf, Arc<str>>;

/// The wire envelope borrows its buffer paths and request fields until serialization.
#[derive(Serialize)]
struct OverlayRequest<'a> {
    source: &'a Path,
    #[serde(skip_serializing_if = "Option::is_none")]
    buffer: Option<&'a Path>,
    #[serde(skip_serializing_if = "Option::is_none")]
    documents_generation: Option<i64>,
    version: i32,
    #[serde(flatten)]
    ask: WireAsk<'a>,
}

/// Existing Oven operation fields, kept as one active payload per request.
#[derive(Serialize)]
#[serde(untagged)]
enum WireAsk<'a> {
    View {
        #[serde(skip_serializing_if = "Option::is_none")]
        graph: Option<Value>,
    },
    Build {
        build: bool,
    },
    Loaves {
        loaves: bool,
    },
    Model {
        model: ModelAsk<'a>,
    },
    Caller {
        caller: &'a str,
    },
    Hover {
        hover: [usize; 2],
        declaration_end_column: usize,
    },
}

#[derive(Serialize)]
struct ModelAsk<'a> {
    path: &'a Path,
    name: &'a str,
    format: &'a str,
}

impl<'a> Ask<'a> {
    /// Borrow the complete editor view for diagnostics and navigation.
    fn sources(&self) -> Option<&'a OpenSources> {
        match self {
            Self::Diagnostics(sources) | Self::Graph(sources, _) => Some(sources),
            _ => None,
        }
    }

    /// Project the selected operation into the existing Oven request fields.
    fn wire(self, active: &'a Path) -> WireAsk<'a> {
        match self {
            Self::Diagnostics(_) => WireAsk::View { graph: None },
            Self::Graph(_, graph) => WireAsk::View { graph: Some(graph) },
            Self::Build => WireAsk::Build { build: true },
            Self::Loaves => WireAsk::Loaves { loaves: true },
            Self::Caller(caller) => WireAsk::Caller { caller },
            Self::Model { name, format } => WireAsk::Model {
                model: ModelAsk {
                    path: active,
                    name,
                    format,
                },
            },
            Self::Hover {
                line,
                column,
                end_column,
            } => WireAsk::Hover {
                hover: [line, column],
                declaration_end_column: end_column,
            },
        }
    }
}

/// Use the caller's exact active text if another URI selected a different buffer for the same path.
fn view_sources<'a>(sources: &'a OpenSources, active: &Path, text: &str) -> Cow<'a, OpenSources> {
    if sources
        .get(active)
        .is_some_and(|source| std::ptr::eq(source.as_ref(), text) || source.as_ref() == text)
    {
        return Cow::Borrowed(sources);
    }
    let mut selected = sources.clone();
    selected.insert(active.to_path_buf(), Arc::from(text));
    Cow::Owned(selected)
}

/// The full live set is published with base zero. Other publications apply to their acknowledged predecessor.
#[derive(Serialize)]
struct DocumentChanges<'a> {
    documents_base: i64,
    updates: HashMap<&'a Path, &'a str>,
    removals: Vec<&'a Path>,
}

/// The last document set acknowledged by this connection, holding shared text handles.
#[derive(Default)]
struct AcknowledgedDocuments {
    generation: i64,
    sources: OpenSources,
}

impl AcknowledgedDocuments {
    /// Select only changed text and withdrawn paths, using shared handle identity before comparing bytes.
    fn changes<'a>(&'a self, sources: &'a OpenSources) -> DocumentChanges<'a> {
        let updates = sources
            .iter()
            .filter(|(path, source)| {
                !self
                    .sources
                    .get(*path)
                    .is_some_and(|last| Arc::ptr_eq(last, source) || last == *source)
            })
            .map(|(path, source)| (path.as_path(), source.as_ref()))
            .collect();
        let removals = self
            .sources
            .keys()
            .filter(|path| !sources.contains_key(*path))
            .map(PathBuf::as_path)
            .collect();
        DocumentChanges {
            documents_base: self.generation,
            updates,
            removals,
        }
    }

    /// Advance the locally held generation only after Oven accepts the complete publication.
    fn publish(
        &mut self,
        transaction: &mut Transaction<'_>,
        profile: &str,
        sources: &OpenSources,
    ) -> Result<bool, String> {
        let changes = self.changes(sources);
        if self.generation != 0 && changes.updates.is_empty() && changes.removals.is_empty() {
            return Ok(true);
        }
        let generation = self
            .generation
            .checked_add(1)
            .ok_or("overlay document generations exhausted")?;
        let answer = transaction.answer(profile, encode_request(&changes)?)?;
        if documents_missing(&answer) {
            return Ok(false);
        }
        if answer["schema"] != DOCUMENTS_SCHEMA || answer["generation"] != generation {
            return Err(format!(
                "overlay did not acknowledge document generation {generation}: {answer}"
            ));
        }
        self.generation = generation;
        self.sources = sources.clone();
        Ok(true)
    }
}

/// A fresh or displaced receiver refuses the generation before it can answer a query.
fn documents_missing(answer: &Value) -> bool {
    answer["schema"] == DOCUMENTS_SCHEMA && answer["resync"] == true
}

/// Serialize a wire message while its borrowed paths and buffer text are live.
fn encode_request(request: &impl Serialize) -> Result<String, String> {
    serde_json::to_string(request).map_err(|error| format!("cannot encode the editor overlay request: {error}"))
}

/// Stage exactly one source file whose guard releases the path on every return.
fn stage_buffer(source: &str) -> Result<tempfile::NamedTempFile, String> {
    let mut buffer = tempfile::Builder::new()
        .prefix("incan-lsp-overlay-")
        .tempfile()
        .map_err(|error| format!("cannot create the overlay buffer: {error}"))?;
    buffer
        .write_all(source.as_bytes())
        .map_err(|error| format!("cannot write overlay buffer {}: {error}", buffer.path().display()))?;
    Ok(buffer)
}

/// The answer's diagnostics for `path`, when the answer is for the version asked about.
fn document_diagnostics(
    path: &Path,
    uri: &Url,
    source: &str,
    document: &serde_json::Value,
    version: i32,
) -> Result<Vec<Diagnostic>, String> {
    if let Some(reason) = document["error"].as_str() {
        return Err(reason.to_string());
    }
    if document["schema"] != OVERLAY_SCHEMA || document["version"] != i64::from(version) {
        return Err("overlay answer names another schema or document version".into());
    }
    let mut found = Vec::new();
    let mut matching_paths = HashMap::new();
    let lines = OnceLock::new();
    for entry in document["diagnostics"].as_array().into_iter().flatten() {
        let Some(named) = entry["path"].as_str().map(Path::new) else {
            continue;
        };
        let matching = matching_paths
            .entry(named)
            .or_insert_with(|| named == path || resolved(named) == path);
        if *matching {
            found.push(lsp_diagnostic(entry, path, uri, source, &lines)?);
        }
    }
    Ok(found)
}

/// Present a compiler record against the same source version, or a synthetic answer's document coordinates.
fn lsp_diagnostic(
    entry: &serde_json::Value,
    path: &Path,
    uri: &Url,
    source: &str,
    lines: &OnceLock<LineIndex>,
) -> Result<Diagnostic, String> {
    if let Some(data) = entry.get("data") {
        // The served record already has compiler facts; the host only admits and presents them.
        let lines = lines.get_or_init(|| LineIndex::new(source));
        return crate::diagnostics::stable_overlay_diagnostic(data, path, uri, source, lines);
    }
    let position = |line: &str, column: &str| {
        Position::new(
            u32::try_from(entry[line].as_u64().unwrap_or(1).saturating_sub(1)).unwrap_or(u32::MAX),
            u32::try_from(entry[column].as_u64().unwrap_or(1).saturating_sub(1)).unwrap_or(u32::MAX),
        )
    };
    let start = position("line", "column");
    let mut end = position("end_line", "end_column");
    if entry["end_line"].is_null() || end < start {
        end = Position::new(start.line, start.character + 1);
    }
    let severity = match entry["severity"].as_str() {
        Some("warning") => DiagnosticSeverity::WARNING,
        Some("information") => DiagnosticSeverity::INFORMATION,
        _ => DiagnosticSeverity::ERROR,
    };
    let code = entry["code"]
        .as_str()
        .filter(|code| !code.is_empty())
        .map(|code| NumberOrString::String(code.to_owned()));
    Ok(Diagnostic {
        range: Range::new(start, end),
        severity: Some(severity),
        code,
        source: Some("incan".into()),
        message: entry["message"].as_str().unwrap_or_default().to_string(),
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::{AcknowledgedDocuments, Arc, OpenSources, Path, PathBuf, encode_request};

    /// A repeat only changes membership or text, while a connection replacement republishes every open document.
    #[test]
    fn overlay_documents_publish_only_changed_text_and_removals() -> Result<(), String> {
        let sources = OpenSources::from([
            (PathBuf::from("/main.incn"), Arc::from("edited")),
            (PathBuf::from("/helper.incn"), Arc::from("unchanged")),
        ]);
        let previous = AcknowledgedDocuments {
            generation: 4,
            sources: OpenSources::from([
                (PathBuf::from("/main.incn"), Arc::from("original")),
                (PathBuf::from("/helper.incn"), Arc::from("unchanged")),
                (PathBuf::from("/closed.incn"), Arc::from("withdrawn")),
            ]),
        };
        let changes = previous.changes(&sources);
        assert_eq!(changes.updates.len(), 1);
        assert_eq!(changes.updates.get(Path::new("/main.incn")), Some(&"edited"));
        assert_eq!(changes.removals, [Path::new("/closed.incn")]);

        let fresh = AcknowledgedDocuments::default();
        let initial = fresh.changes(&sources);
        assert_eq!(initial.updates.len(), 2);
        assert!(initial.removals.is_empty());

        let acknowledged = AcknowledgedDocuments {
            generation: 5,
            sources: sources.clone(),
        };
        let steady = acknowledged.changes(&sources);
        assert_eq!(
            encode_request(&steady)?,
            r#"{"documents_base":5,"updates":{},"removals":[]}"#
        );
        Ok(())
    }
}
