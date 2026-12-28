//! Versioned document diagnostics and the document's checked facts come from one editor overlay answer: the engine
//! checks the buffer and answers its diagnostics with its editor document. The editor parses the buffer itself, with
//! the vocabulary and DSL surfaces that document names, for the syntax its outline, hover and completion walk.

use super::{
    Arc, BTreeMap, CheckedIdentitySnapshot, DocumentState, EditorDocument, HashMap, IncanLanguageServer, ParseContext,
    Path, PathBuf, Program, Url, ValueTypeFact, ValueTypeKind, lexer, lsp_root_error_diagnostic, parser,
};

use incan_syntax::editor_document::ValueKind;

impl IncanLanguageServer {
    /// Publish this buffer as pending, then analyze and publish diagnostics only for its live revision.
    pub(super) async fn analyze_document(&self, uri: &Url, source: String, version: i32, opening: bool) {
        let Some(buffer) = self.live_documents.write().await.update(uri, source, version, opening) else {
            return;
        };
        if !opening {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        // Capture every live buffer under the same revision check, including siblings still being analyzed.
        let live = self.live_documents.read().await;
        if !live.get(uri).is_some_and(|latest| latest.revision == buffer.revision) {
            return;
        }
        let snapshot = live.snapshot();
        drop(live);
        let analysis_ticket = buffer.revision;
        let analysis_uri = uri.clone();
        let previous_context = self
            .documents
            .read()
            .await
            .get(uri)
            .map(|document| document.parse_context.clone())
            .unwrap_or_default();
        let loaf_indexes = self.loaf_indexes.clone();
        let overlay = Arc::clone(&self.overlay);

        // ---- Check and parse the immutable buffer off the async lane ----
        let result = tokio::task::spawn_blocking(move || {
            let Some(path) = buffer.path() else {
                // A document that is not a file belongs to no project, so Oven is not asked about it. Its outline and
                // highlighting need only its own text.
                let state = authored_program(None, &buffer.source, &previous_context).map(|ast| {
                    let facts = DocumentFacts {
                        source: buffer.source,
                        ast,
                        version,
                        analysis_ticket,
                        parse_context: previous_context,
                    };
                    facts.state(None, None)
                });
                let unchecked = lsp_root_error_diagnostic("Incan analyzes documents that are files".to_string());
                return (vec![unchecked], state);
            };
            let (diagnostics, document) =
                match overlay.diagnostics(path, &analysis_uri, &buffer.source, version, &snapshot.sources()) {
                    Ok(answer) => (answer.diagnostics, answer.document),
                    Err(reason) => (vec![lsp_root_error_diagnostic(reason)], None),
                };
            let loaves = document
                .as_ref()
                .and_then(|document| loaf_indexes.acquire(&document.loaves_digest, || overlay.loaf_index(path).ok()));
            let parse_context = document
                .as_ref()
                .map(|document| document.parse_context.clone())
                .unwrap_or(previous_context);
            let state = authored_program(Some(path), &buffer.source, &parse_context).map(|ast| {
                let facts = DocumentFacts {
                    source: buffer.source,
                    ast,
                    version,
                    analysis_ticket,
                    parse_context,
                };
                facts.state(document, loaves)
            });
            (diagnostics, state)
        })
        .await;
        let (diagnostics, state) = match result {
            Ok(result) => result,
            Err(error) => (
                vec![lsp_root_error_diagnostic(format!("document analysis failed: {error}"))],
                None,
            ),
        };

        // ---- Order publication with newer edits and closes ----
        let live = self.live_documents.read().await;
        if !live.get(uri).is_some_and(|latest| latest.revision == analysis_ticket) {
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
}

/// What one analysis produced besides the engine's answer: the buffer, its authored program and the parse context it
/// was parsed with.
struct DocumentFacts {
    source: Arc<str>,
    ast: Program,
    version: i32,
    analysis_ticket: u64,
    parse_context: ParseContext,
}

impl DocumentFacts {
    /// The document's state: its checked facts from the engine's document, or none when the check never reached the
    /// document's checker (a preparation stop, or a toolchain that answers no document).
    fn state(
        self,
        document: Option<EditorDocument>,
        loaves: Option<Arc<super::loaf_indexes::LoafIndex>>,
    ) -> DocumentState {
        let library_imported_dsl_surfaces = self.parse_context.dsl_surfaces.clone().into_iter().collect();
        let mut state = DocumentState {
            source: self.source,
            ast: Some(Arc::new(self.ast)),
            version: self.version,
            semantic_tokens: Default::default(),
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
            callable_surfaces: document.callable_surfaces,
            declaration_sources: document
                .sources
                .into_iter()
                .map(|source| (source.origin, PathBuf::from(source.path)))
                .collect::<BTreeMap<_, _>>(),
            module_path: document.module_path,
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

/// The authored program, inactive feature declarations and vocabulary blocks as written, parsed with the vocabulary
/// and DSL surfaces the program's Loaves register, under the path of the file it is in, if it is one; None when the
/// buffer does not parse. The engine's answer carries the diagnostics.
fn authored_program(path: Option<&Path>, source: &str, context: &ParseContext) -> Option<Program> {
    let vocab: parser::ImportedLibraryVocab = context.vocab.clone().into_iter().collect();
    let surfaces: parser::ImportedLibraryDslSurfaces = context.dsl_surfaces.clone().into_iter().collect();
    let module_path = path.map(Path::to_string_lossy);
    let (tokens, lex_errors) = lexer::lex_tolerant(source);
    parser::parse_with_source_and_lex_errors(
        &tokens,
        module_path.as_deref(),
        Some(&vocab),
        Some(&surfaces),
        source,
        lex_errors,
    )
    .ok()
}
