//! Versioned document diagnostics and the document's checked facts come from one editor overlay answer: the engine
//! checks the buffer and answers its diagnostics with its editor document. The editor parses the buffer itself, with
//! the vocabulary and DSL surfaces that document names, for the syntax its outline, hover and completion walk.

use super::{
    Arc, BTreeMap, CheckedIdentitySnapshot, DocumentState, EditorDocument, EditorLoaves, HashMap, IncanLanguageServer,
    ParseContext, Path, PathBuf, Program, Url, ValueTypeFact, ValueTypeKind, engine_overlay, lexer,
    lsp_root_error_diagnostic, parser,
};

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
        // A check that never reaches the document's checker answers no document; the last one's parse context stands.
        let previous_context = self
            .documents
            .read()
            .await
            .get(uri)
            .map(|document| document.parse_context.clone())
            .unwrap_or_default();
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
                let parse_context = document
                    .as_ref()
                    .map(|document| document.parse_context.clone())
                    .unwrap_or(previous_context);
                let state = authored_program(&path, &source, &parse_context).map(|ast| {
                    let facts = DocumentFacts {
                        source,
                        ast,
                        version,
                        analysis_ticket,
                        parse_context,
                    };
                    facts.state(document, loaves)
                });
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

/// What one analysis produced besides the engine's answer: the buffer, its authored program and the parse context it
/// was parsed with.
struct DocumentFacts {
    source: String,
    ast: Program,
    version: i32,
    analysis_ticket: Arc<()>,
    parse_context: ParseContext,
}

impl DocumentFacts {
    /// The document's state: its checked facts from the engine's document, or none when the check never reached the
    /// document's checker (a preparation stop, or a toolchain that answers no document).
    fn state(self, document: Option<EditorDocument>, loaves: Option<Arc<EditorLoaves>>) -> DocumentState {
        let library_imported_dsl_surfaces = self.parse_context.dsl_surfaces.clone().into_iter().collect();
        let mut state = DocumentState {
            source: self.source,
            ast: Some(self.ast),
            version: self.version,
            analysis_ticket: self.analysis_ticket,
            checked_identities: CheckedIdentitySnapshot::default(),
            const_types: HashMap::new(),
            value_types: Vec::new(),
            rust_origin_symbols: Vec::new(),
            rusttype_info: HashMap::new(),
            previews: Vec::new(),
            parse_context: self.parse_context,
            library_imported_dsl_surfaces,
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

/// The authored program, inactive feature declarations and vocabulary blocks as written, parsed with the vocabulary
/// and DSL surfaces the program's Loaves register; None when the buffer does not parse. The engine's answer carries
/// the diagnostics.
fn authored_program(path: &Path, source: &str, context: &ParseContext) -> Option<Program> {
    let vocab: parser::ImportedLibraryVocab = context.vocab.clone().into_iter().collect();
    let surfaces: parser::ImportedLibraryDslSurfaces = context.dsl_surfaces.clone().into_iter().collect();
    let module_path = path.to_string_lossy();
    match lexer::lex(source) {
        Ok(tokens) => {
            parser::parse_with_source(&tokens, Some(&module_path), Some(&vocab), Some(&surfaces), source).ok()
        }
        Err(_) => {
            let (tokens, lex_errors) = lexer::lex_tolerant(source);
            parser::parse_with_source_and_lex_errors(
                &tokens,
                Some(&module_path),
                Some(&vocab),
                Some(&surfaces),
                source,
                lex_errors,
            )
            .ok()
        }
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
