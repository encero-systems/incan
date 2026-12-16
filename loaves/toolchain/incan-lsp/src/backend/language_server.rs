//! The `LanguageServer` protocol implementation.

use super::graph_actions;
use super::graph_navigation::GraphRequest;
use super::{
    ADD_TRUST_COMMAND, Arc, CallHierarchyIncomingCall, CallHierarchyIncomingCallsParams, CallHierarchyItem,
    CallHierarchyOutgoingCall, CallHierarchyOutgoingCallsParams, CallHierarchyPrepareParams,
    CallHierarchyServerCapability, CheckedIdentityOccurrence, CodeActionParams, CodeActionProviderCapability,
    CodeActionResponse, CompletionItem, CompletionItemKind, CompletionOptions, CompletionParams, CompletionResponse,
    ContractModelCommandFormat, DidChangeTextDocumentParams, DidCloseTextDocumentParams, DidOpenTextDocumentParams,
    DidSaveTextDocumentParams, DocumentSymbol, DocumentSymbolParams, DocumentSymbolResponse,
    EMIT_CONTRACT_MODEL_COMMAND, ExecuteCommandOptions, ExecuteCommandParams, GotoDefinitionParams,
    GotoDefinitionResponse, HashSet, Hover, HoverContents, HoverParams, HoverProviderCapability, IncanLanguageServer,
    InitializeParams, InitializeResult, InitializedParams, LanguageServer, Location, MessageType, OneOf, Position,
    PreviewKind, Program, ReferenceParams, ResolvedValueHover, Result, SemanticTokens, SemanticTokensFullOptions,
    SemanticTokensOptions, SemanticTokensParams, SemanticTokensResult, SemanticTokensServerCapabilities,
    ServerCapabilities, ServerInfo, SignatureHelp, SignatureHelpOptions, SignatureHelpParams,
    TextDocumentSyncCapability, TextDocumentSyncKind, TextDocumentSyncOptions, TextDocumentSyncSaveOptions, Type, Url,
    call_site_type_args, checked_identity_at_offset, checked_identity_hover, collect_import_aliases,
    declaration_active_for_lsp, definition_location_for_identity, diagnostic_is_not_trusted,
    embedded_dsl_ownership_at_offset, emit_contract_model_command_payload, engine_overlay,
    find_pub_library_import_span, format_type, identifier_at_offset, inactive_declaration_note_at_offset, json,
    line_text_before_cursor, local_signature_help_at_offset, lsp_document_symbol_name_and_detail,
    lsp_symbol_kind_for_decl, parse_emit_contract_model_command_args, path_from_lsp_uri_or_path, position_to_offset,
    preview_at, push_builtin_completions, push_completion, push_contextual_completions, push_document_completions,
    push_rust_binding_completions, resolved_value_hover, scoped_symbol_at_offset, scoped_symbol_hover_markdown,
    semantic_tokens, source_markdown_hover, source_security_code_actions, source_surface_hover, span_to_range,
    specific_completion_items, trust_code_action, trust_entries_from_stop,
};

#[tower_lsp::async_trait]
impl LanguageServer for IncanLanguageServer {
    /// Advertise the LSP capabilities implemented by the Incan language server.
    async fn initialize(&self, _: InitializeParams) -> Result<InitializeResult> {
        Ok(InitializeResult {
            capabilities: ServerCapabilities {
                // Text sync publishes diagnostics; a save builds the document's overlay.
                text_document_sync: Some(TextDocumentSyncCapability::Options(TextDocumentSyncOptions {
                    open_close: Some(true),
                    change: Some(TextDocumentSyncKind::FULL),
                    save: Some(TextDocumentSyncSaveOptions::Supported(true)),
                    ..Default::default()
                })),
                // Hover support
                hover_provider: Some(HoverProviderCapability::Simple(true)),
                // Signature help for parsed local function calls
                signature_help_provider: Some(SignatureHelpOptions {
                    trigger_characters: Some(vec!["(".to_string(), ",".to_string()]),
                    retrigger_characters: Some(vec![",".to_string()]),
                    ..Default::default()
                }),
                // Go-to-definition
                definition_provider: Some(OneOf::Left(true)),
                // Canonical-identity references across open checked documents
                references_provider: Some(OneOf::Left(true)),
                call_hierarchy_provider: Some(CallHierarchyServerCapability::Simple(true)),
                // Document symbols (outline)
                document_symbol_provider: Some(OneOf::Left(true)),
                // Completions (basic)
                completion_provider: Some(CompletionOptions {
                    trigger_characters: Some(vec![".".to_string(), ":".to_string(), "[".to_string()]),
                    ..Default::default()
                }),
                code_action_provider: Some(CodeActionProviderCapability::Simple(true)),
                execute_command_provider: Some(ExecuteCommandOptions {
                    commands: vec![EMIT_CONTRACT_MODEL_COMMAND.to_string(), ADD_TRUST_COMMAND.to_string()],
                    ..Default::default()
                }),
                // Semantic highlighting for the whole language, including RFC 081 embedded-fragment ownership.
                semantic_tokens_provider: Some(SemanticTokensServerCapabilities::SemanticTokensOptions(
                    SemanticTokensOptions {
                        legend: semantic_tokens::legend(),
                        full: Some(SemanticTokensFullOptions::Bool(true)),
                        range: Some(false),
                        ..Default::default()
                    },
                )),
                ..Default::default()
            },
            server_info: Some(ServerInfo {
                name: "incan-lsp".to_string(),
                version: Some(incan_lang::version::INCAN_VERSION.to_string()),
            }),
        })
    }

    async fn initialized(&self, _: InitializedParams) {
        self.client
            .log_message(MessageType::INFO, "Incan LSP initialized")
            .await;
    }

    async fn shutdown(&self) -> Result<()> {
        Ok(())
    }

    /// Handle editor commands that need checked metadata not otherwise exposed by standard LSP requests.
    async fn execute_command(&self, params: ExecuteCommandParams) -> Result<Option<serde_json::Value>> {
        if params.command == ADD_TRUST_COMMAND {
            return self.execute_add_trust(params.arguments).await;
        }
        if params.command != EMIT_CONTRACT_MODEL_COMMAND {
            self.client
                .log_message(
                    MessageType::WARNING,
                    format!("unsupported Incan LSP command `{}`", params.command),
                )
                .await;
            return Ok(Some(json!({
                "error": format!("unsupported command `{}`", params.command)
            })));
        }

        let parsed = match parse_emit_contract_model_command_args(params.arguments) {
            Ok(parsed) => parsed,
            Err(error) => {
                return Ok(Some(json!({ "error": error })));
            }
        };
        let Some(uri_or_path) = parsed.uri.as_deref().or(parsed.path.as_deref()) else {
            return Ok(Some(json!({
                "error": format!("{EMIT_CONTRACT_MODEL_COMMAND} requires `uri` or `path`")
            })));
        };
        let path = match path_from_lsp_uri_or_path(uri_or_path) {
            Ok(path) => path,
            Err(error) => return Ok(Some(json!({ "error": error }))),
        };
        let format = match ContractModelCommandFormat::parse(parsed.format.as_deref()) {
            Ok(format) => format,
            Err(error) => return Ok(Some(json!({ "error": error }))),
        };
        let profile = Arc::clone(&self.profile);
        let emitted = tokio::task::spawn_blocking(move || {
            emit_contract_model_command_payload(&path, &parsed.model, format, &profile)
        })
        .await;
        match emitted {
            Ok(Ok(payload)) => Ok(Some(payload)),
            Ok(Err(error)) => Ok(Some(json!({ "error": error }))),
            Err(error) => Ok(Some(json!({ "error": format!("model emission failed: {error}") }))),
        }
    }

    /// Offer deterministic source-security edits, reviewed trust commands and graph-backed imports for compiler-owned
    /// diagnostics.
    async fn code_action(&self, params: CodeActionParams) -> Result<Option<CodeActionResponse>> {
        let uri = &params.text_document.uri;
        let documents = self.documents.read().await;
        let Some(document) = documents.get(uri) else {
            return Ok(None);
        };
        let mut actions = source_security_code_actions(uri, &document.source, &params.context.diagnostics);
        // A trust stop names the exact entries Oven would accept in its message; the editor offers those and no others.
        for diagnostic in params
            .context
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic_is_not_trusted(diagnostic))
        {
            actions.extend(
                trust_entries_from_stop(&diagnostic.message)
                    .iter()
                    .map(trust_code_action),
            );
        }
        let source = document.source.clone();
        let ast = document.ast.clone();
        drop(documents);
        // An unknown name that exactly one public declaration of a project module has can be imported from it.
        for diagnostic in &params.context.diagnostics {
            let Some(name) = graph_actions::unknown_symbol(diagnostic).map(str::to_string) else {
                continue;
            };
            let (uri, diagnostic, source, ast) = (uri.clone(), diagnostic.clone(), source.clone(), ast.clone());
            let ask = GraphRequest::named_ask(&name);
            let offered = self
                .graph_answer(
                    &uri.clone(),
                    false,
                    |_| Some(ask),
                    move |_, hits| {
                        graph_actions::import_action(&uri, &diagnostic, &name, hits, |module| {
                            graph_actions::import_edit(&source, ast.as_ref(), module, &name)
                        })
                    },
                )
                .await
                .flatten();
            actions.extend(offered);
        }
        if actions.is_empty() {
            Ok(None)
        } else {
            Ok(Some(actions))
        }
    }

    async fn did_open(&self, params: DidOpenTextDocumentParams) {
        let uri = params.text_document.uri;
        let source = params.text_document.text;
        let version = params.text_document.version;

        if uri.path().ends_with(".rs") {
            self.caller_documents.write().await.insert(uri, source);
            return;
        }
        self.analyze_document(&uri, &source, version, false).await;
    }

    async fn did_change(&self, params: DidChangeTextDocumentParams) {
        let uri = params.text_document.uri;
        let version = params.text_document.version;

        // We use FULL sync, so there's only one change with the full content
        if let Some(change) = params.content_changes.into_iter().next() {
            if uri.path().ends_with(".rs") {
                self.caller_documents.write().await.insert(uri, change.text);
                return;
            }
            self.analyze_document(&uri, &change.text, version, true).await;
        }
    }

    /// Build the saved document's overlay so the project's next build can reuse the same unit.
    async fn did_save(&self, params: DidSaveTextDocumentParams) {
        if params.text_document.uri.path().ends_with(".rs") {
            return;
        }
        let Ok(path) = params.text_document.uri.to_file_path() else {
            return;
        };
        let profile = Arc::clone(&self.profile);
        let built = tokio::task::spawn_blocking(move || engine_overlay::saved(&path, &profile)).await;
        let failure = match built {
            Ok(Ok(())) => return,
            Ok(Err(reason)) => reason,
            Err(error) => format!("the save's build overlay failed: {error}"),
        };
        self.client.log_message(MessageType::WARNING, failure).await;
    }

    /// Discard pending analysis and cached facts before clearing the closed document's diagnostics.
    async fn did_close(&self, params: DidCloseTextDocumentParams) {
        let uri = params.text_document.uri;
        if uri.path().ends_with(".rs") {
            self.caller_documents.write().await.remove(&uri);
            return;
        }
        let mut tickets = self.analysis_tickets.write().await;
        tickets.remove(&uri);
        self.pending_sources.write().await.remove(&uri);

        // Remove document from cache
        let mut docs = self.documents.write().await;
        docs.remove(&uri);

        // Clear diagnostics
        self.client.publish_diagnostics(uri, vec![], None).await;
    }

    /// Provide hover text for symbols, call-site type arguments, Rust imports, and contextual receiver bindings.
    async fn hover(&self, params: HoverParams) -> Result<Option<Hover>> {
        let uri = &params.text_document_position_params.text_document.uri;
        let position = params.text_document_position_params.position;

        let tickets = self.analysis_tickets.read().await;
        let docs = self.documents.read().await;
        let doc = match docs.get(uri) {
            Some(doc) => doc,
            None => return Ok(None),
        };

        let ast = match &doc.ast {
            Some(ast) => ast,
            None => return Ok(None),
        };

        if let Some(offset) = position_to_offset(&doc.source, position) {
            let aliases = collect_import_aliases(ast);

            // Ownership first (RFC 081, #1022). Every path below this resolves names against ordinary Incan, and
            // most of them start from a raw source-text identifier scan that cannot tell a tag name or a selector
            // from an Incan binding that happens to share its spelling. Inside a fragment's DSL-owned syntax the
            // only correct answer is who owns this text; an expression hole is ordinary Incan and falls through.
            if let Some(hover) = source_surface_hover(doc, ast, offset, &aliases) {
                return Ok(Some(hover));
            }

            if let Some(hover) = resolved_value_hover(doc, ast, offset, &aliases) {
                let hover = match hover {
                    ResolvedValueHover::Ready(hover) => Some(hover),
                    ResolvedValueHover::PrivateFunction(occurrence) => {
                        if !tickets
                            .get(uri)
                            .is_some_and(|latest| Arc::ptr_eq(latest, &doc.analysis_ticket))
                            || doc.version < 0
                        {
                            return Ok(None);
                        }
                        let ticket = Arc::clone(&doc.analysis_ticket);
                        let version = doc.version;
                        let source = doc.source.clone();
                        drop(docs);
                        drop(tickets);
                        self.private_function_hover(uri, ticket, version, source, occurrence)
                            .await
                    }
                    ResolvedValueHover::Declaration(hover, occurrence) => {
                        drop(docs);
                        drop(tickets);
                        Some(self.with_impact(uri, hover, &occurrence).await)
                    }
                };
                return Ok(hover);
            }

            if let Some(hover) = call_site_type_hover(ast, &doc.source, offset)
                && !call_site_type_args::checked_index_at_offset(ast, &doc.checked_identities.occurrences, offset)
            {
                return Ok(Some(hover));
            }

            if let Some(preview) = preview_at(&doc.previews, PreviewKind::Api, offset) {
                return Ok(Some(source_markdown_hover(
                    &doc.source,
                    preview.markdown.clone(),
                    Some(preview.span),
                )));
            }

            if let Some(scoped_symbol) =
                scoped_symbol_at_offset(ast, &doc.source, &doc.library_imported_dsl_surfaces, offset)
            {
                let markdown = scoped_symbol_hover_markdown(scoped_symbol.dependency_key, scoped_symbol.descriptor);
                return Ok(Some(source_markdown_hover(
                    &doc.source,
                    markdown,
                    Some(scoped_symbol.symbol_span),
                )));
            }
        }

        if position_to_offset(&doc.source, position)
            .and_then(|offset| identifier_at_offset(&doc.source, offset))
            .is_some()
        {
            return Ok(None);
        }

        if let Some(info) = self.find_symbol_at_position(ast, &doc.source, position) {
            let detail = if info.kind == "const" {
                if let Some(resolved) = doc.const_types.get(&info.name) {
                    format!("const {}: {}", info.name, resolved)
                } else {
                    info.detail.clone()
                }
            } else {
                info.detail.clone()
            };

            let mut markdown = format!("```incan\n{}\n```\n\n*{}*", detail, info.kind);

            if info.kind == "rusttype"
                && let Some(rust_path) = doc.rusttype_info.get(&info.name)
            {
                markdown.push_str(&format!("\n\nunderlying Rust type: `rust::{}`", rust_path));
            }
            if let Some(note) = inactive_declaration_note_at_offset(ast, info.span.start, &doc.active_features) {
                markdown.push_str(&format!("\n\n**Package feature state:** {note}"));
            }

            return Ok(Some(source_markdown_hover(&doc.source, markdown, Some(info.span))));
        }

        Ok(None)
    }

    /// Provide signature help from the current checker, retaining authored help for unanalyzed local calls.
    async fn signature_help(&self, params: SignatureHelpParams) -> Result<Option<SignatureHelp>> {
        let uri = &params.text_document_position_params.text_document.uri;
        let position = params.text_document_position_params.position;

        let docs = self.documents.read().await;
        let doc = match docs.get(uri) {
            Some(doc) => doc,
            None => return Ok(None),
        };
        let Some(offset) = position_to_offset(&doc.source, position) else {
            return Ok(None);
        };
        let checked = super::signature_help::checked_signature_help_at_offset(
            &doc.checked_identities.callable_surfaces,
            &doc.source,
            offset,
        );
        Ok(checked.or_else(|| local_signature_help_at_offset(doc.ast.as_ref()?, &doc.source, offset)))
    }

    /// Return document symbols for the current parsed document, if available. Answer
    /// `textDocument/semanticTokens/full` for an open document.
    ///
    /// The reply covers every token in the file, as the protocol requires: there is no way to classify one region
    /// and leave the rest to the editor's grammar. A document with no stored state yields `None` so the client keeps
    /// its previous result rather than briefly losing all color; a document that failed to parse still answers,
    /// from the token stream alone, because losing highlighting on every keystroke is worse than never having it.
    async fn semantic_tokens_full(&self, params: SemanticTokensParams) -> Result<Option<SemanticTokensResult>> {
        let docs = self.documents.read().await;
        let Some(doc) = docs.get(&params.text_document.uri) else {
            return Ok(None);
        };
        let data = semantic_tokens::semantic_tokens(&doc.source, doc.ast.as_ref());
        Ok(Some(SemanticTokensResult::Tokens(SemanticTokens {
            result_id: None,
            data,
        })))
    }

    async fn document_symbol(&self, params: DocumentSymbolParams) -> Result<Option<DocumentSymbolResponse>> {
        let uri = &params.text_document.uri;
        let docs = self.documents.read().await;
        let doc = match docs.get(uri) {
            Some(doc) => doc,
            None => return Ok(None),
        };
        let ast = match &doc.ast {
            Some(ast) => ast,
            None => return Ok(None),
        };

        let mut symbols = Vec::new();
        for decl in &ast.declarations {
            let Some(kind) = lsp_symbol_kind_for_decl(&decl.node) else {
                continue;
            };
            let Some((name, mut detail)) = lsp_document_symbol_name_and_detail(&decl.node, &doc.source) else {
                continue;
            };
            if !declaration_active_for_lsp(decl, &doc.active_features) {
                detail.push_str(&format!(
                    " — inactive; requires {}",
                    decl.required_features
                        .iter()
                        .map(|feature| format!("`{feature}`"))
                        .collect::<Vec<_>>()
                        .join(" and ")
                ));
            }
            let range = span_to_range(&doc.source, decl.span.start, decl.span.end);
            #[allow(deprecated)]
            let symbol = DocumentSymbol {
                name,
                detail: Some(detail),
                kind,
                tags: None,
                deprecated: None,
                range,
                selection_range: range,
                children: None,
            };
            symbols.push(symbol);
        }

        Ok(Some(DocumentSymbolResponse::Nested(symbols)))
    }

    /// Resolve go-to-definition for local symbols, stdlib imports, decorators, and DSL-scoped symbols.
    async fn goto_definition(&self, params: GotoDefinitionParams) -> Result<Option<GotoDefinitionResponse>> {
        let uri = &params.text_document_position_params.text_document.uri;
        let position = params.text_document_position_params.position;

        let docs = self.documents.read().await;
        let doc = match docs.get(uri) {
            Some(doc) => doc,
            None => return Ok(None),
        };

        let ast = match &doc.ast {
            Some(ast) => ast,
            None => return Ok(None),
        };

        let Some(offset) = position_to_offset(&doc.source, position) else {
            return Ok(None);
        };
        // Same ownership rule as `hover` (RFC 081, #1022): a tag name or selector inside a fragment has no
        // definition in ordinary Incan, and jumping to an unrelated binding that shares its spelling is worse than
        // answering nothing. Expression holes are ordinary Incan and fall through to every path below.
        if embedded_dsl_ownership_at_offset(ast, offset).is_some() {
            return Ok(None);
        }
        if let Some(target) =
            preview_at(&doc.previews, PreviewKind::Registry, offset).and_then(|preview| preview.target)
        {
            return Ok(Some(GotoDefinitionResponse::Scalar(Location {
                uri: uri.clone(),
                range: span_to_range(&doc.source, target.start, target.end),
            })));
        }
        if let Some(preview) = preview_at(&doc.previews, PreviewKind::CBinding, offset)
            && let Some(target) = preview.target
            && preview.span != target
        {
            return Ok(Some(GotoDefinitionResponse::Scalar(Location {
                uri: uri.clone(),
                range: span_to_range(&doc.source, target.start, target.end),
            })));
        }

        if let Some(scoped_symbol) =
            scoped_symbol_at_offset(ast, &doc.source, &doc.library_imported_dsl_surfaces, offset)
            && let Some(import_span) =
                find_pub_library_import_span(ast, scoped_symbol.dependency_key, scoped_symbol.symbol_span.start)
        {
            return Ok(Some(GotoDefinitionResponse::Scalar(Location {
                uri: uri.clone(),
                range: span_to_range(&doc.source, import_span.start, import_span.end),
            })));
        }

        let Some(occurrence) = checked_identity_at_offset(&doc.source, &doc.checked_identities, offset) else {
            return Ok(None);
        };
        // A Loaf without a declaration record in the export keeps its checked manifest location.
        let fallback =
            definition_location_for_identity(&occurrence.identity, &doc.checked_identities.declaration_sources, &docs);
        drop(docs);
        let ask = GraphRequest::identity_ask("definition", &occurrence.identity, false);
        let found = self
            .graph_answer(uri, true, |_| Some(ask), |request, hits| request.definition(hits))
            .await
            .flatten();
        Ok(found.or(fallback).map(GotoDefinitionResponse::Scalar))
    }

    /// Return references that share the exact compiler-owned canonical identity, as the engine's export records them.
    async fn references(&self, params: ReferenceParams) -> Result<Option<Vec<Location>>> {
        let uri = &params.text_document_position.text_document.uri;
        let position = params.text_document_position.position;
        let Some(occurrence) = self.occurrence_at(uri, position).await else {
            return Ok(None);
        };
        let ask = GraphRequest::identity_ask("references", &occurrence.identity, params.context.include_declaration);
        Ok(self
            .graph_answer(uri, true, |_| Some(ask), |request, hits| request.references(hits))
            .await)
    }

    /// Prepare a checked declaration for graph-backed incoming and outgoing call navigation.
    async fn prepare_call_hierarchy(
        &self,
        params: CallHierarchyPrepareParams,
    ) -> Result<Option<Vec<CallHierarchyItem>>> {
        let uri = &params.text_document_position_params.text_document.uri;
        let position = params.text_document_position_params.position;
        let Some(occurrence) = self.occurrence_at(uri, position).await else {
            return Ok(None);
        };
        let ask = GraphRequest::identity_ask("prepare", &occurrence.identity, false);
        Ok(self
            .graph_answer(uri, true, |_| Some(ask), |request, hits| request.items(hits))
            .await
            .filter(|items| !items.is_empty()))
    }

    /// Traverse only incoming calls recorded by the engine's export, for an item of the document's current version.
    async fn incoming_calls(
        &self,
        params: CallHierarchyIncomingCallsParams,
    ) -> Result<Option<Vec<CallHierarchyIncomingCall>>> {
        let Some(uri) = item_document(&params.item) else {
            return Ok(None);
        };
        if self.stale_item(&uri, &params.item).await {
            return Ok(None);
        }
        Ok(self
            .graph_answer(
                &uri,
                true,
                |request| request.item_ask("incoming", &params.item),
                |request, calls| request.incoming(calls),
            )
            .await)
    }

    /// Traverse only outgoing calls recorded by the engine's export, for an item of the document's current version.
    async fn outgoing_calls(
        &self,
        params: CallHierarchyOutgoingCallsParams,
    ) -> Result<Option<Vec<CallHierarchyOutgoingCall>>> {
        let Some(uri) = item_document(&params.item) else {
            return Ok(None);
        };
        if self.stale_item(&uri, &params.item).await {
            return Ok(None);
        }
        Ok(self
            .graph_answer(
                &uri,
                true,
                |request| request.item_ask("outgoing", &params.item),
                |request, calls| request.outgoing(calls),
            )
            .await)
    }

    /// Provide context-aware completions for decorators, imports, type arguments, symbols, and receiver bindings.
    async fn completion(&self, params: CompletionParams) -> Result<Option<CompletionResponse>> {
        let uri = &params.text_document_position.text_document.uri;
        let position = params.text_document_position.position;

        if uri.path().ends_with(".rs") {
            return Ok(self.caller_completions(uri, position).await);
        }
        let docs = self.documents.read().await;
        let doc = match docs.get(uri) {
            Some(doc) => doc,
            None => return Ok(None),
        };

        let mut items: Vec<CompletionItem> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();

        // Extract the current line text before the cursor for context-aware completions.
        let line_prefix = line_text_before_cursor(&doc.source, position);

        // ---- Context-specific completions ----
        if let Some(items) = specific_completion_items(doc, &line_prefix, position) {
            return Ok(Some(CompletionResponse::Array(items)));
        }

        // ---- General completions (not in a specific context) ----

        push_contextual_completions(doc, position, &mut items, &mut seen);
        push_builtin_completions(&mut items, &mut seen);

        push_document_completions(doc, &mut items, &mut seen);

        push_rust_binding_completions(doc, &mut items, &mut seen);

        // Add `std` as a module name so import completions can start from it.
        push_completion(
            &mut items,
            &mut seen,
            "std",
            CompletionItemKind::MODULE,
            Some("Incan standard library namespace".to_string()),
            None,
        );

        Ok(Some(CompletionResponse::Array(items)))
    }
}

/// Explain an explicit type argument or inference placeholder at a call site.
fn call_site_type_hover(ast: &Program, source: &str, offset: usize) -> Option<Hover> {
    let ty_spanned = call_site_type_args::call_site_innermost_type_at_offset(ast, offset)?;
    let display = format_type(&ty_spanned.node);
    let markdown = match &ty_spanned.node {
        Type::Infer => "```incan\n_\n```\n\n*Call-site inference placeholder* — this type parameter is filled from the value arguments (RFC 054)."
            .to_string(),
        Type::Simple(_) => {
            format!("```incan\n{display}\n```\n\n*Unresolved builtin or unqualified type argument.*")
        }
        _ => format!("```incan\n{display}\n```\n\n*Type argument* at call site (RFC 054)."),
    };
    Some(source_markdown_hover(source, markdown, Some(ty_spanned.span)))
}

/// The document a call hierarchy item was prepared in.
fn item_document(item: &CallHierarchyItem) -> Option<Url> {
    Url::parse(item.data.as_ref()?.get("document")?.as_str()?).ok()
}

impl IncanLanguageServer {
    /// Return Oven's graph-backed advisory records for the current editor view.
    ///
    /// This request uses the same open buffers and staleness check as graph navigation. Its findings carry source
    /// anchors and evidence, independently of the editor's diagnostic stream.
    pub async fn architecture_findings(&self, params: DocumentSymbolParams) -> Result<Option<serde_json::Value>> {
        Ok(self
            .graph_answer(
                &params.text_document.uri,
                true,
                |_| Some(json!({"query": "architecture"})),
                |request, hits| json!({"version": request.version, "records": hits}),
            )
            .await)
    }

    /// Complete only a Rust caller namespace. Leave the rest of the Rust document to its own language server.
    async fn caller_completions(&self, uri: &Url, position: Position) -> Option<CompletionResponse> {
        let line = line_text_before_cursor(self.caller_documents.read().await.get(uri)?, position);
        let (library, prefix) = rust_caller_prefix(&line)?;
        let path = uri.to_file_path().ok()?;
        let profile = Arc::clone(&self.profile);
        let library = library.to_owned();
        let names = tokio::task::spawn_blocking(move || engine_overlay::caller(&path, &library, &profile))
            .await
            .ok()?
            .ok()?;
        let documents = self.caller_documents.read().await;
        if line_text_before_cursor(documents.get(uri)?, position) != line {
            return None;
        }
        let items = names
            .into_iter()
            .filter(|name| name.starts_with(prefix))
            .map(|name| CompletionItem {
                label: name,
                detail: Some("Checked Incan caller export".into()),
                ..CompletionItem::default()
            })
            .collect();
        Some(CompletionResponse::Array(items))
    }

    /// The checked identity under a position of a document.
    async fn occurrence_at(&self, uri: &Url, position: Position) -> Option<CheckedIdentityOccurrence> {
        let documents = self.documents.read().await;
        let document = documents.get(uri)?;
        let offset = position_to_offset(&document.source, position)?;
        if document
            .ast
            .as_ref()
            .is_some_and(|ast| embedded_dsl_ownership_at_offset(ast, offset).is_some())
        {
            return None;
        }
        checked_identity_at_offset(&document.source, &document.checked_identities, offset)
    }

    /// Ask the engine one navigation question for a document, off the async workers, and answer only while the document
    /// and every open buffer still have the text the answer's ranges describe. A stale answer is dropped; with `warn`,
    /// the editor is told once for that document version.
    async fn graph_answer<T: Send + 'static>(
        &self,
        uri: &Url,
        warn: bool,
        ask: impl FnOnce(&GraphRequest) -> Option<serde_json::Value>,
        answer: impl FnOnce(&GraphRequest, &[serde_json::Value]) -> T + Send + 'static,
    ) -> Option<T> {
        let request = GraphRequest::for_document(uri, &*self.documents.read().await)?;
        let ask = ask(&request)?;
        let profile = Arc::clone(&self.profile);
        let (request, answered) = tokio::task::spawn_blocking(move || {
            let hits = engine_overlay::graph(
                &request.path,
                &request.source,
                request.version,
                &profile,
                &request.open_sources,
                ask,
            )
            .ok()?;
            let answered = answer(&request, &hits);
            Some((request, answered))
        })
        .await
        .ok()??;
        let current = GraphRequest::for_document(uri, &*self.documents.read().await)?;
        if current.version == request.version
            && current.source == request.source
            && current.open_sources == request.open_sources
        {
            return Some(answered);
        }
        if warn {
            self.warn_stale_graph(uri, current.version).await;
        }
        None
    }

    /// A declaration's hover with its impact from an export Oven already holds: its references, callers and the modules
    /// they are in. A hover never starts an export, so without one it stays as it is.
    async fn with_impact(&self, uri: &Url, mut hover: Hover, occurrence: &CheckedIdentityOccurrence) -> Hover {
        let ask = GraphRequest::impact_ask(&occurrence.identity);
        let counts = self
            .graph_answer(uri, false, |_| Some(ask), |_, hits| hits.first().cloned())
            .await
            .flatten();
        if let (Some(counts), HoverContents::Markup(markup)) = (counts, &mut hover.contents) {
            let count = |name: &str| counts[name].as_u64().unwrap_or(0);
            markup.value.push_str(&format!(
                "\n\n**Impact:** {} references, {} callers in {} modules",
                count("references"),
                count("callers"),
                count("modules")
            ));
        }
        hover
    }

    /// Whether a call hierarchy item was prepared at another version of its document; the editor is told once.
    async fn stale_item(&self, uri: &Url, item: &CallHierarchyItem) -> bool {
        let prepared = item
            .data
            .as_ref()
            .and_then(|data| data.get("documentVersion"))
            .and_then(serde_json::Value::as_i64);
        let current = self.documents.read().await.get(uri).map(|document| document.version);
        let Some(current) = current else {
            return false;
        };
        if prepared == Some(i64::from(current)) {
            return false;
        }
        self.warn_stale_graph(uri, current).await;
        true
    }

    /// Tell the editor, once per document version, that a navigation answer described older text and was dropped.
    async fn warn_stale_graph(&self, uri: &Url, version: i32) {
        let first = self
            .stale_warnings
            .lock()
            .map(|mut warned| warned.insert((uri.clone(), version)))
            .unwrap_or(false);
        if first {
            let message = format!(
                "The code graph for {} describes an older buffer; navigation answers again after the document is checked.",
                uri.path()
            );
            self.client.show_message(MessageType::WARNING, message).await;
        }
    }

    /// Adopt the authored signature only while the exact checked document remains current.
    async fn private_function_hover(
        &self,
        uri: &Url,
        ticket: Arc<()>,
        version: i32,
        source: String,
        occurrence: CheckedIdentityOccurrence,
    ) -> Option<Hover> {
        let path = uri.to_file_path().ok()?;
        let profile = Arc::clone(&self.profile);
        let span = occurrence.span;
        let (source, signature) = tokio::task::spawn_blocking(move || {
            let path = path.canonicalize().unwrap_or(path);
            let signature =
                engine_overlay::private_function_signature(&path, &source, version, &profile, span).ok()??;
            Some((source, signature))
        })
        .await
        .ok()??;

        // A newer analysis can invalidate the state while the serialized exchange answers.
        let tickets = self.analysis_tickets.read().await;
        let documents = self.documents.read().await;
        let current = documents.get(uri)?;
        if !tickets.get(uri).is_some_and(|latest| Arc::ptr_eq(latest, &ticket))
            || !Arc::ptr_eq(&current.analysis_ticket, &ticket)
            || current.version != version
            || current.source != source
        {
            return None;
        }
        Some(checked_identity_hover(&current.source, &occurrence, Some(&signature)))
    }
}

/// Read the crate and item prefix in a direct or grouped Rust caller import before the cursor.
fn rust_caller_prefix(line: &str) -> Option<(&str, &str)> {
    let (owner, tail) = line.rsplit_once("::caller::incan::")?;
    let library = owner
        .rsplit(|character: char| !character.is_alphanumeric() && !matches!(character, '_' | ':' | '#'))
        .next()?
        .trim_start_matches("::")
        .trim_start_matches("r#");
    let prefix = match tail.strip_prefix('{') {
        Some(group) if !group.contains('}') => group.rsplit(',').next()?.trim_start(),
        Some(_) => return None,
        None => tail,
    }
    .trim_start_matches("r#");
    (!library.is_empty()
        && !library.contains(':')
        && prefix
            .chars()
            .all(|character| character.is_alphanumeric() || character == '_'))
    .then_some((library, prefix))
}

#[cfg(test)]
mod caller_completion_tests {
    use super::rust_caller_prefix;

    /// Direct expressions and grouped imports select the same checked caller vocabulary.
    #[test]
    fn caller_prefix_tracks_direct_and_grouped_rust_paths() {
        assert_eq!(
            rust_caller_prefix("let answer = policy::caller::incan::ev"),
            Some(("policy", "ev"))
        );
        assert_eq!(
            rust_caller_prefix("use ::policy::caller::incan::{size, ev"),
            Some(("policy", "ev"))
        );
        assert_eq!(rust_caller_prefix("use policy::caller::incan::{"), Some(("policy", "")));
        assert_eq!(rust_caller_prefix("use policy::caller::incan::{size};"), None);
        assert_eq!(rust_caller_prefix("let answer = other::incan::ev"), None);
    }
}
