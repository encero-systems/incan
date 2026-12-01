//! Versioned document diagnostics and the document's checked facts come from one editor overlay answer: the engine
//! checks the buffer and answers its diagnostics with its editor document. Navigation still reads the live graph of a
//! local pass.

use super::{
    Arc, BTreeMap, CheckedIdentitySnapshot, DocumentState, EditorDocument, EditorLoaves, HashMap, IncanLanguageServer,
    Path, PathBuf, Program, Url, ValueTypeFact, ValueTypeKind, engine_overlay, lsp_root_error_diagnostic,
};

use incan_driver::modules::{collect_document_modules, entry_module_segments};
use incan_driver::unit::UnitDescription;
use incan_syntax::editor_document::ValueKind;

impl IncanLanguageServer {
    /// Analyze a document off the async workers and publish only while this request is still the latest one.
    pub(super) async fn analyze_document(&self, uri: &Url, source: &str, version: i32, debounce: bool) {
        let ticket = Arc::new(());
        self.analysis_tickets
            .write()
            .await
            .insert(uri.clone(), Arc::clone(&ticket));
        self.pending_sources
            .write()
            .await
            .insert(uri.clone(), source.to_owned());
        {
            let mut documents = self.documents.write().await;
            super::graph_navigation::invalidate(uri, &mut documents);
        }
        if debounce {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            if !self
                .analysis_tickets
                .read()
                .await
                .get(uri)
                .is_some_and(|current| Arc::ptr_eq(current, &ticket))
            {
                return;
            }
        }
        let open_sources = self.open_sources(uri, source).await;
        let analysis_uri = uri.clone();
        let sessions = Arc::clone(&self.analysis_sessions);
        let loaf_indexes = Arc::clone(&self.loaf_indexes);
        let profile = Arc::clone(&self.profile);
        let source = source.to_owned();
        let analysis_ticket = Arc::clone(&ticket);
        let result = tokio::task::spawn_blocking(move || match analysis_uri.to_file_path() {
            Ok(path) => {
                let path = path.canonicalize().unwrap_or(path);
                let (diagnostics, document) = match engine_overlay::diagnostics(
                    &path,
                    &analysis_uri,
                    &source,
                    version,
                    &profile,
                    &open_sources,
                ) {
                    Ok(answer) => (answer.diagnostics, answer.document),
                    Err(reason) => (vec![lsp_root_error_diagnostic(reason)], None),
                };
                let loaves = document
                    .as_ref()
                    .and_then(|document| loaf_index(&loaf_indexes, &path, &profile, &document.loaves_digest));
                // Navigation is ready before the matching diagnostic version is published.
                let state = navigation(&path, &source, version, &open_sources, &sessions, &profile).map(
                    |(ast, graph_navigation)| {
                        let facts = DocumentFacts {
                            source,
                            ast,
                            version,
                            analysis_ticket,
                            graph_navigation,
                        };
                        facts.state(document, loaves)
                    },
                );
                (diagnostics, state)
            }
            Err(()) => (
                vec![lsp_root_error_diagnostic(
                    "Incan analyzes documents that are files".to_string(),
                )],
                None,
            ),
        })
        .await;
        let (diagnostics, state) = match result {
            Ok(result) => result,
            Err(error) => (
                vec![lsp_root_error_diagnostic(format!("document analysis failed: {error}"))],
                None,
            ),
        };
        // Keep publication ordered with later edits and close notifications while the client queues diagnostics.
        let tickets = self.analysis_tickets.read().await;
        if !tickets.get(uri).is_some_and(|latest| Arc::ptr_eq(latest, &ticket)) {
            return;
        }
        let mut documents = self.documents.write().await;
        match state {
            Some(state) => {
                documents.insert(uri.clone(), state);
            }
            None => {
                documents.remove(uri);
            }
        }
        drop(documents);
        self.client
            .publish_diagnostics(uri.clone(), diagnostics, Some(version))
            .await;
    }

    /// Every open document's buffer by canonical path, with `source` as `uri`'s.
    async fn open_sources(&self, uri: &Url, source: &str) -> HashMap<PathBuf, String> {
        let documents = self.documents.read().await;
        let mut sources = documents
            .iter()
            .filter_map(|(open, document)| {
                let path = open.to_file_path().ok()?;
                Some((path.canonicalize().unwrap_or(path), document.source.clone()))
            })
            .collect::<HashMap<_, _>>();
        for (open, text) in self.pending_sources.read().await.iter() {
            if let Ok(path) = open.to_file_path() {
                sources.insert(path.canonicalize().unwrap_or(path), text.clone());
            }
        }
        if let Ok(path) = uri.to_file_path() {
            sources.insert(path.canonicalize().unwrap_or(path), source.to_string());
        }
        sources
    }
}

/// What one analysis produced besides the engine's answer: the buffer, its authored program and its live graph.
struct DocumentFacts {
    source: String,
    ast: Program,
    version: i32,
    analysis_ticket: Arc<()>,
    graph_navigation: Option<super::graph_navigation::GraphSnapshot>,
}

impl DocumentFacts {
    /// The document's state: its checked facts from the engine's document, or none when the check never reached the
    /// document's checker (a preparation stop, or a toolchain that answers no document).
    fn state(self, document: Option<EditorDocument>, loaves: Option<Arc<EditorLoaves>>) -> DocumentState {
        let mut state = DocumentState {
            source: self.source,
            ast: Some(self.ast),
            version: self.version,
            analysis_ticket: self.analysis_ticket,
            graph_navigation: self.graph_navigation,
            checked_identities: CheckedIdentitySnapshot::default(),
            const_types: HashMap::new(),
            value_types: Vec::new(),
            rust_origin_symbols: Vec::new(),
            rusttype_info: HashMap::new(),
            previews: Vec::new(),
            library_imported_dsl_surfaces: HashMap::new(),
            loaves,
            active_features: Default::default(),
        };
        let Some(document) = document else {
            return state;
        };
        state.checked_identities = CheckedIdentitySnapshot {
            occurrences: document.occurrences,
            rust_calls: document.rust_calls,
            declaration_sources: document
                .sources
                .into_iter()
                .map(|source| (source.origin, PathBuf::from(source.path)))
                .collect::<BTreeMap<_, _>>(),
        };
        state.const_types = document.consts.into_iter().collect();
        state.value_types = document
            .values
            .into_iter()
            .map(|value| ValueTypeFact {
                name: value.name,
                span: value.span,
                kind: match value.kind {
                    ValueKind::OrdinalMap => ValueTypeKind::OrdinalMap,
                    ValueKind::Other => ValueTypeKind::Other,
                },
            })
            .collect();
        state.rust_origin_symbols = document.rust_symbols;
        state.rusttype_info = document.rusttypes.into_iter().collect();
        state.previews = document.previews;
        state.library_imported_dsl_surfaces = document.parse_context.dsl_surfaces.into_iter().collect();
        state.active_features = document.active_features.into_iter().collect();
        state
    }
}

/// The Loaf index a document's digest names, asked of Oven once per digest.
fn loaf_index(
    cache: &std::sync::Mutex<HashMap<String, Arc<EditorLoaves>>>,
    path: &Path,
    profile: &str,
    digest: &str,
) -> Option<Arc<EditorLoaves>> {
    if let Some(known) = cache.lock().ok()?.get(digest) {
        return Some(Arc::clone(known));
    }
    let loaves = Arc::new(engine_overlay::loaf_index(path, profile).ok()?);
    cache.lock().ok()?.insert(loaves.digest.clone(), Arc::clone(&loaves));
    (loaves.digest == digest).then_some(loaves)
}

/// The authored program, inactive feature declarations included, and the live graph navigation reads; None when the
/// unit cannot be described or the source does not parse. The engine's answer carries the diagnostics.
fn navigation(
    path: &Path,
    source: &str,
    version: i32,
    open_sources: &HashMap<PathBuf, String>,
    sessions: &std::sync::Mutex<super::analysis_cache::Sessions>,
    profile: &str,
) -> Option<(Program, Option<super::graph_navigation::GraphSnapshot>)> {
    trace_graph("describe unit");
    let unit = unit_description(path, profile).ok()?;
    let session = sessions.lock().ok()?.session(&unit).ok()?;
    let ast = session.parse_source_unprojected(path, source, false).ok()?;
    let segments = entry_module_segments(&session.source_root, path);
    let Ok(modules) = collect_document_modules(path.to_path_buf(), &session, segments, open_sources) else {
        return Some((ast, None));
    };
    trace_graph("check collected modules");
    let analysis = session.analyze_unit(&modules, None, &mut |_, _| {});
    trace_graph("project live graph");
    let graph = super::graph_navigation::GraphSnapshot::from_analysis(&session, &modules, analysis.as_ref(), version);
    trace_graph("live graph ready");
    Some((ast, graph.ok()))
}

/// Trace editor analysis boundaries only when explicitly requested, keeping normal protocol diagnostics quiet.
fn trace_graph(phase: &str) {
    if incan_frontend::trace_flags::enabled(incan_frontend::trace_flags::Category::LspGraph) {
        incan_frontend::trace_flags::emit(
            incan_frontend::trace_flags::Category::LspGraph,
            &format!("LSP graph: {phase}"),
        );
    }
}

/// The description of the unit that owns `path`, from Oven (`oven describe-unit PATH`), which is the only reader
/// of project manifests (DD-0008). The `incan` beside this server answers it, started under the name `oven` that
/// selects its project surface (RFC 118); the search index it names is merged.
pub(super) fn unit_description(path: &Path, profile: &str) -> incan_driver::error::CliResult<UnitDescription> {
    use incan_driver::error::CliError;
    use std::os::unix::process::CommandExt;
    let incan = std::env::current_exe()
        .map_err(|error| CliError::failure(format!("cannot locate the language server: {error}")))?
        .with_file_name("incan");
    let output = std::process::Command::new(&incan)
        .arg0("oven")
        .arg("describe-unit")
        .env("INCAN_DESCRIBE_SEARCH_INDEX", "crumb")
        .arg(path)
        .arg("--unattended")
        .arg("--profile")
        .arg(profile)
        .output()
        .map_err(|error| CliError::failure(format!("cannot run {}: {error}", incan.display())))?;
    if !output.status.success() {
        return Err(CliError::failure(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ));
    }
    UnitDescription::parse(&output.stdout, path)
}
