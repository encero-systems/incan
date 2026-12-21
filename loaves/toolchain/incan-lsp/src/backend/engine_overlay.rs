//! Versioned diagnostics, checked signatures and saved builds through Incan's persistent editor overlay.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Mutex;

use incan_syntax::ast::Span;
use incan_syntax::editor_document::{EDITOR_DOCUMENT_SCHEMA, EditorDocument};
use incan_syntax::editor_loaves::EditorLoaves;
use tower_lsp::lsp_types::{Diagnostic, DiagnosticSeverity, NumberOrString, Position, Range, Url};

/// The document an overlay request answers with.
const OVERLAY_SCHEMA: &str = "incan.overlay-diagnostics/2";
const HOVER_SCHEMA: &str = "incan.overlay-hover/1";
const LOAVES_SCHEMA: &str = "incan.overlay-loaves/1";
const GRAPH_SCHEMA: &str = "incan.overlay-graph/1";
const MODEL_SCHEMA: &str = "incan.overlay-model/1";
const CALLER_SCHEMA: &str = "incan.overlay-caller/1";
/// Requests of one program share its editor view's overlay root, so this server sends them one at a time; the lock
/// also owns the persistent Oven, when one is running.
static REQUESTS: Mutex<Option<OverlayServer>> = Mutex::new(None);

/// One persistent `incan check --overlay-serve` and its request and answer pipes.
struct OverlayServer {
    child: Child,
    requests: ChildStdin,
    answers: BufReader<ChildStdout>,
}

impl Drop for OverlayServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// What one check of a buffer answered: the document's diagnostics and, when the check reached the document's
/// checker, the engine's editor document of that same check.
pub(super) struct CheckedAnswer {
    pub(super) diagnostics: Vec<Diagnostic>,
    pub(super) document: Option<EditorDocument>,
}

/// Ask the engine for one document's diagnostics and editor document with `source` as its unsaved buffer.
pub(super) fn diagnostics(
    path: &Path,
    uri: &Url,
    source: &str,
    version: i32,
    profile: &str,
    open_sources: &HashMap<PathBuf, String>,
) -> Result<CheckedAnswer, String> {
    let version = version.max(0);
    let answer = buffered_answer(path, source, version, profile, Ask::Diagnostics(open_sources))?;
    Ok(CheckedAnswer {
        diagnostics: document_diagnostics(path, uri, source, &answer, version)?,
        document: answered_document(&answer),
    })
}

/// The answer's editor document, only when it describes the very bytes the answer's diagnostics were checked from.
pub(super) fn answered_document(answer: &serde_json::Value) -> Option<EditorDocument> {
    let document: EditorDocument = serde_json::from_value(answer.get("document")?.clone()).ok()?;
    let same_bytes = answer["source_sha256"].as_str() == Some(document.source_sha256.as_str());
    (document.schema == EDITOR_DOCUMENT_SCHEMA && same_bytes).then_some(document)
}

/// The hits of one navigation ask over the editor view's export of the document with `source` as its buffer: hits
/// for a definition, references or prepare ask, and `{item, ranges}` calls for an incoming or outgoing one.
pub(super) fn graph(
    path: &Path,
    source: &str,
    version: i32,
    profile: &str,
    open_sources: &HashMap<PathBuf, String>,
    ask: serde_json::Value,
) -> Result<Vec<serde_json::Value>, String> {
    let version = version.max(0);
    let answer = buffered_answer(path, source, version, profile, Ask::Graph(open_sources, ask))?;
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
pub(super) fn model(path: &Path, name: &str, format: &str, profile: &str) -> Result<serde_json::Value, String> {
    let mut server = REQUESTS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let answer = served_answer(&mut server, path, path, 0, profile, Ask::Model { name, format })?;
    if let Some(reason) = answer["error"].as_str() {
        return Err(reason.to_string());
    }
    if answer["schema"] != MODEL_SCHEMA {
        return Err("overlay model answer names another schema".into());
    }
    Ok(answer)
}

/// Query the persistent Oven for a workspace library's checked caller surface.
pub(super) fn caller(path: &Path, library: &str, profile: &str) -> Result<Vec<String>, String> {
    let mut server = REQUESTS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let answer = served_answer(&mut server, path, path, 0, profile, Ask::Caller(library))?;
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
pub(super) fn loaf_index(path: &Path, profile: &str) -> Result<EditorLoaves, String> {
    let mut server = REQUESTS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let answer = served_answer(&mut server, path, path, 0, profile, Ask::Loaves)?;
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
    path: &Path,
    source: &str,
    version: i32,
    profile: &str,
    span: Span,
) -> Result<Option<String>, String> {
    let prefix = source.get(..span.start).ok_or("invalid declaration start")?;
    let token = source.get(span.start..span.end).ok_or("invalid declaration range")?;
    // The authored overlay reads Unicode scalar columns. The LSP response retains UTF-16 coordinates.
    let line = prefix.bytes().filter(|byte| *byte == b'\n').count() + 1;
    let column = prefix.rsplit('\n').next().map_or(0, |row| row.chars().count()) + 1;
    let end_column = column + token.chars().count();
    let answer = buffered_answer(
        path,
        source,
        version,
        profile,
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

/// Serve an unsaved buffer under the same lock that serializes the request with its response.
fn buffered_answer(
    path: &Path,
    source: &str,
    version: i32,
    profile: &str,
    ask: Ask<'_>,
) -> Result<serde_json::Value, String> {
    let mut server = REQUESTS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let buffer = buffer_path(path);
    std::fs::write(&buffer, source)
        .map_err(|error| format!("cannot write overlay buffer {}: {error}", buffer.display()))?;
    let answer = served_answer(&mut server, path, &buffer, version, profile, ask);
    let _ = std::fs::remove_file(&buffer);
    answer
}

/// Build the saved document in its editor view, so the project's next build of the same bytes reuses the unit.
pub(super) fn saved(path: &Path, profile: &str) -> Result<(), String> {
    let mut server = REQUESTS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let answered = served_answer(&mut server, path, path, 0, profile, Ask::Build)?;
    if let Some(reason) = answered["error"].as_str() {
        return Err(reason.to_string());
    }
    if answered["ok"] != true {
        return Err("the saved document's build overlay did not build".into());
    }
    Ok(())
}

/// What one overlay request asks the engine for.
enum Ask<'a> {
    Diagnostics(&'a HashMap<PathBuf, String>),
    Build,
    Loaves,
    Graph(&'a HashMap<PathBuf, String>, serde_json::Value),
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

/// One answer from the persistent Oven, starting it when none runs and once more if it stopped answering.
fn served_answer(
    server: &mut Option<OverlayServer>,
    path: &Path,
    buffer: &Path,
    version: i32,
    profile: &str,
    ask: Ask<'_>,
) -> Result<serde_json::Value, String> {
    let mut request = serde_json::json!({"source": path, "buffer": buffer, "version": version});
    match ask {
        Ask::Diagnostics(open_sources) => {
            let siblings = open_sources
                .iter()
                .filter(|(open, _)| open.as_path() != path)
                .collect::<HashMap<_, _>>();
            request["open_buffers"] =
                serde_json::to_value(siblings).map_err(|error| format!("cannot encode editor buffers: {error}"))?;
        }
        Ask::Graph(open_sources, ask) => {
            let siblings = open_sources
                .iter()
                .filter(|(open, _)| open.as_path() != path)
                .collect::<HashMap<_, _>>();
            request["open_buffers"] =
                serde_json::to_value(siblings).map_err(|error| format!("cannot encode editor buffers: {error}"))?;
            request["graph"] = ask;
        }
        Ask::Build => request["build"] = serde_json::json!(true),
        Ask::Loaves => request["loaves"] = serde_json::json!(true),
        Ask::Model { name, format } => {
            request["model"] = serde_json::json!({"path": path, "name": name, "format": format});
        }
        Ask::Caller(library) => request["caller"] = serde_json::json!(library),
        Ask::Hover {
            line,
            column,
            end_column,
        } => {
            request["hover"] = serde_json::json!([line, column]);
            request["declaration_end_column"] = serde_json::json!(end_column);
        }
    }
    let request = request.to_string();
    let mut last = String::new();
    for _ in 0..2 {
        if server.is_none() {
            *server = Some(start_server(profile)?);
        }
        let Some(running) = server.as_mut() else {
            continue;
        };
        match exchange(running, &request) {
            Ok(answer) => return Ok(answer),
            Err(reason) => {
                last = reason;
                *server = None;
            }
        }
    }
    Err(last)
}

/// Start the adjacent Incan overlay server with the LSP session's artifact profile.
fn start_server(profile: &str) -> Result<OverlayServer, String> {
    let mut child = Command::new(oven()?)
        .arg("check")
        .arg("--overlay-serve")
        .arg("--profile")
        .arg(profile)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("cannot start the overlay server: {error}"))?;
    let requests = child.stdin.take().ok_or("the overlay server has no request pipe")?;
    let answers = BufReader::new(child.stdout.take().ok_or("the overlay server has no answer pipe")?);
    Ok(OverlayServer {
        child,
        requests,
        answers,
    })
}

/// Send one request line and read its answer line.
fn exchange(server: &mut OverlayServer, request: &str) -> Result<serde_json::Value, String> {
    writeln!(server.requests, "{request}").map_err(|error| format!("overlay server request failed: {error}"))?;
    server
        .requests
        .flush()
        .map_err(|error| format!("overlay server request failed: {error}"))?;
    let mut line = String::new();
    let read = server
        .answers
        .read_line(&mut line)
        .map_err(|error| format!("overlay server answer failed: {error}"))?;
    if read == 0 {
        return Err("the overlay server stopped".into());
    }
    serde_json::from_str(&line).map_err(|error| format!("overlay server answered no document ({error})"))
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
    let wanted = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let mut found = Vec::new();
    for entry in document["diagnostics"].as_array().into_iter().flatten() {
        let named = PathBuf::from(entry["path"].as_str().unwrap_or_default());
        if named.canonicalize().unwrap_or(named) != wanted {
            continue;
        }
        found.push(lsp_diagnostic(entry, &wanted, uri, source)?);
    }
    Ok(found)
}

/// Present a compiler record against the same source version, or a synthetic answer's document coordinates.
fn lsp_diagnostic(entry: &serde_json::Value, path: &Path, uri: &Url, source: &str) -> Result<Diagnostic, String> {
    if let Some(data) = entry.get("data") {
        // The served record already has compiler facts; the host only admits and presents them.
        return crate::diagnostics::stable_overlay_diagnostic(data, path, uri, source);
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

/// The private file that holds one document's unsaved buffer for the request.
fn buffer_path(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    std::env::temp_dir().join(format!("incan-lsp-overlay-{}-{name}", std::process::id()))
}

/// The Oven installed beside this server.
fn oven() -> Result<PathBuf, String> {
    let server = std::env::current_exe().map_err(|error| format!("cannot locate the language server: {error}"))?;
    let directory = server.parent().ok_or("the language server has no directory")?;
    Ok(directory.join("incan"))
}
