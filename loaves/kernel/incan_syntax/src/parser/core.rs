/// Parser core types and entrypoint.
///
/// This chunk defines the [`Parser`] type and its top-level `parse()` entrypoint. It also contains a few small internal
/// helper types shared across the other parser chunks.
///
/// ## Notes
/// - This file is `include!`'d into `crate::parser` to keep all parser methods in a single module while avoiding a
///   single “god file”.
type FieldsAndMethods = (
    Vec<Spanned<FieldDecl>>,
    Vec<Spanned<MethodAliasDecl>>,
    Vec<Spanned<MethodPartialDecl>>,
    Vec<Spanned<PropertyDecl>>,
    Vec<Spanned<MethodDecl>>,
);

/// Result of parsing `[...]` postfix syntax: either a single index or a slice.
enum IndexOrSlice {
    Index(Spanned<Expr>),
    Slice(SliceExpr),
}

type ActiveVocabKeyword = std::sync::Arc<ActiveImportedKeywordSpec>;
type ActiveVocabKeywords = std::collections::HashMap<String, Vec<ActiveVocabKeyword>>;

#[derive(Debug)]
struct ActiveImportedKeywordSpec {
    keyword_name: String,
    compound_tokens: Vec<String>,
    dependency_key: String,
    activation_namespace: String,
    valid_decorators: Vec<String>,
    surface_kind: incan_vocab::KeywordSurfaceKind,
    placement: incan_vocab::KeywordPlacement,
    declaration_head_kind: incan_vocab::DeclarationHeadKind,
    declaration_body_kind: incan_vocab::DeclarationBodyKind,
    desugar_target: incan_vocab::DesugarTarget,
    is_declaration_owned_clause: bool,
    clause_body_kind: Option<incan_vocab::ClauseBodyKind>,
    expression_item_modifiers: Vec<incan_vocab::ExpressionItemModifierSurface>,
    /// The clauses and nested declarations registered by this specific declaration.
    children: ActiveVocabKeywords,
}

impl ActiveImportedKeywordSpec {
    /// Compile one keyword and its directly owned grammar for reuse each time the parser enters this block.
    fn from_keyword(
        provider: &str,
        namespace: &str,
        decorators: &[String],
        keyword: &incan_vocab::KeywordSpec,
        declaration: Option<&incan_vocab::DeclarationSurface>,
        clause: Option<&incan_vocab::ClauseSurface>,
    ) -> ActiveVocabKeyword {
        let mut children = ActiveVocabKeywords::new();
        if let Some(declaration) = declaration {
            for clause in &declaration.clauses {
                let keyword = owned_clause_keyword(declaration, clause);
                let spec = Self::from_keyword(provider, namespace, decorators, &keyword, None, Some(clause));
                children.entry(keyword.name).or_default().push(spec);
            }
            for child in &declaration.declarations {
                let keyword = incan_vocab::KeywordSpec::block(&child.keyword)
                    .with_compound_tokens(child.compound_tokens.clone())
                    .with_placement(child.placement.clone());
                let spec = Self::from_keyword(provider, namespace, decorators, &keyword, Some(child), None);
                children.entry(keyword.name).or_default().push(spec);
            }
        }
        std::sync::Arc::new(Self {
            keyword_name: keyword.name.clone(),
            compound_tokens: keyword.compound_tokens.clone(),
            dependency_key: provider.to_string(),
            activation_namespace: namespace.to_string(),
            valid_decorators: decorators.to_vec(),
            surface_kind: keyword.surface_kind,
            placement: keyword.placement.clone(),
            declaration_head_kind: declaration.map(|declaration| declaration.head_kind).unwrap_or_default(),
            declaration_body_kind: declaration.map(|declaration| declaration.body_kind).unwrap_or_default(),
            desugar_target: declaration
                .map(|declaration| declaration.desugars_to)
                .unwrap_or(incan_vocab::DesugarTarget::Statements),
            is_declaration_owned_clause: clause.is_some(),
            clause_body_kind: clause.map(|clause| clause.body_kind),
            expression_item_modifiers: clause
                .map(|clause| clause.expression_item_modifiers.clone())
                .unwrap_or_default(),
            children,
        })
    }

    /// Record the selected keyword contract on the raw AST for frontend validation and desugaring.
    fn binding(&self) -> VocabKeywordBinding {
        VocabKeywordBinding {
            is_declaration_owned_clause: self.is_declaration_owned_clause,
            dependency_key: self.dependency_key.clone(),
            activation_namespace: self.activation_namespace.clone(),
            surface_kind: self.surface_kind,
            compound_tokens: self.compound_tokens.clone(),
            placement: self.placement.clone(),
            clause_body_kind: self.clause_body_kind,
        }
    }
}

/// Recover a clause's transport signature from its declaration and its own compound spelling and body kind.
fn owned_clause_keyword(
    declaration: &incan_vocab::DeclarationSurface,
    clause: &incan_vocab::ClauseSurface,
) -> incan_vocab::KeywordSpec {
    let surface_kind = match clause.body_kind {
        incan_vocab::ClauseBodyKind::NestedItems => incan_vocab::KeywordSurfaceKind::SubBlock,
        _ => incan_vocab::KeywordSurfaceKind::BlockContextKeyword,
    };
    incan_vocab::KeywordSpec::new(&clause.keyword, surface_kind)
        .with_compound_tokens(clause.compound_tokens.clone())
        .in_block(&declaration.keyword)
}

#[derive(Debug, Clone)]
struct ActiveScopedSurfaceDescriptor {
    dependency_key: String,
    descriptor: incan_vocab::ScopedSurfaceDescriptor,
}

#[derive(Debug, Clone)]
struct ActiveScopedSymbolDescriptor {
    dependency_key: String,
    descriptor: incan_vocab::ScopedSymbolDescriptor,
}

/// One embedded-fragment descriptor (RFC 081) activated by an import in the current file.
#[derive(Debug, Clone)]
struct ActiveEmbeddedFragmentDescriptor {
    dependency_key: String,
    descriptor: incan_vocab::EmbeddedFragmentDescriptor,
}

#[derive(Debug, Clone)]
struct ScopedCallArgumentContext {
    call: String,
}

/// Parser state.
///
/// ## Notes
/// - The parser is intentionally single-pass and recovers from errors where possible by synchronizing at
///   statement/declaration boundaries.
/// - Most parsing helpers are implemented on `Parser` but split across multiple files.
pub struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
    /// Original source text, when available.
    ///
    /// This is `None` for every existing parser entrypoint (`new`, `new_with_module_path`, `new_with_context`) —
    /// they only ever received a token stream, and this field is purely additive so none of their behavior
    /// changes. It is `Some` only via [`Parser::new_with_source`], used by the RFC 081 (`#1023`) embedded-fragment
    /// mechanism: a descriptor-gated lexical submode re-tokenizes the fragment body's *raw source slice* directly
    /// (see `parser/embedded/mod.rs`), because token forms like `#1166ff`, `16px`, or `<section>` cannot be
    /// faithfully reconstructed from whatever the ordinary lexer already did to that byte range (for example, `#`
    /// silently starts a line comment in ordinary Incan lexing). The byte range itself is still recovered purely
    /// from existing `Indent`/`Dedent` token spans — no lexer change is needed to compute it.
    source: Option<&'a str>,
    errors: Vec<CompileError>,
    /// Non-fatal warnings accumulated during parsing (e.g. style nudges that don't block compilation).
    warnings: Vec<CompileError>,
    declaration_documentation: Vec<Span>,
    /// Byte spans of every embedded fragment (RFC 081, `#1023`) successfully claimed during this parse.
    ///
    /// Populated by `Parser::try_embedded_fragment_body` on each successful claim. `parse()` uses this to decide
    /// which of `pending_lex_errors` are expected noise (the ordinary lexer's honest confusion about foreign
    /// submode syntax it was never meant to understand) versus real user mistakes elsewhere in the file.
    claimed_embedded_fragment_spans: Vec<Span>,
    /// Lex errors collected by a tolerant pre-lex pass, reconciled against `claimed_embedded_fragment_spans` at
    /// the end of `parse()` rather than surfaced unconditionally.
    ///
    /// Only ever non-empty via [`Parser::with_pending_lex_errors`], used by the RFC 081 (`#1023`) production
    /// parsing entrypoint (`parser::parse_with_source_and_lex_errors`) for source that the ordinary strict lexer
    /// could not tokenize outright. A lex error whose span falls inside a fragment this parse actually claimed is
    /// expected -- the fragment's own submode tokenizer re-scans that byte range independently and never consults
    /// the ordinary lexer's output for it. A lex error outside every claimed fragment is a real mistake and must
    /// still reach the user.
    pending_lex_errors: Vec<CompileError>,
    active_soft_keywords: std::collections::HashSet<KeywordId>,
    active_imported_keyword_specs: ActiveVocabKeywords,
    vocab_block_stack: Vec<ActiveVocabKeyword>,
    module_path: Option<String>,
    library_imported_vocab: ImportedLibraryVocab,
    library_imported_dsl_surfaces: ImportedLibraryDslSurfaces,
    active_scoped_surface_descriptors: Vec<ActiveScopedSurfaceDescriptor>,
    active_scoped_symbol_descriptors: Vec<ActiveScopedSymbolDescriptor>,
    active_embedded_fragment_descriptors: Vec<ActiveEmbeddedFragmentDescriptor>,
    scoped_call_argument_stack: Vec<ScopedCallArgumentContext>,
    /// Blank-line intent consumed by an inner block immediately before its `Dedent`.
    ///
    /// The next outer statement should receive this as `leading_blank_lines`; otherwise a readable gap after a nested
    /// suite is lost before the outer block can see it.
    pending_dedent_blank_lines: u8,
}

/// Claimed fragment starts with the maximum end seen at or before each start.
struct ClaimedFragments(Vec<Span>);

impl ClaimedFragments {
    /// Reuse the parser's span storage after tentative claims have been resolved.
    fn new(mut spans: Vec<Span>) -> Self {
        spans.sort_unstable_by_key(|span| span.start);
        let mut end = 0;
        for span in &mut spans {
            end = end.max(span.end);
            span.end = end;
        }
        Self(spans)
    }

    /// A single original fragment must cover the entire diagnostic.
    fn contains(&self, span: Span) -> bool {
        let count = self.0.partition_point(|claim| claim.start <= span.start);
        count > 0 && self.0[count - 1].end >= span.end
    }

    /// Trivia is owned by a fragment if their half-open ranges intersect.
    fn overlaps(&self, span: Span) -> bool {
        let count = self.0.partition_point(|claim| claim.start < span.end);
        count > 0 && self.0[count - 1].end > span.start
    }
}

/// Compares a path segment to an expected spelling for parser path-context checks.
#[cfg(windows)]
fn path_segment_eq(expected: &str, actual: &std::ffi::OsStr) -> bool {
    actual
        .to_str()
        .map(|value| value.eq_ignore_ascii_case(expected))
        .unwrap_or(false)
}

/// Compares a path segment to an expected spelling for parser path-context checks.
#[cfg(not(windows))]
fn path_segment_eq(expected: &str, actual: &std::ffi::OsStr) -> bool {
    actual == std::ffi::OsStr::new(expected)
}

impl<'a> Parser<'a> {
    /// Create a new parser for a token stream.
    ///
    /// ## Parameters
    /// - `tokens`: Token stream produced by `incan_syntax::lexer`.
    pub fn new(tokens: &'a [Token]) -> Self {
        Self::new_with_context(tokens, None, None, None)
    }

    /// Create a new parser for a token stream with optional module path context.
    pub fn new_with_module_path(tokens: &'a [Token], module_path: Option<String>) -> Self {
        Self::new_with_context(tokens, module_path, None, None)
    }

    /// Create a new parser for a token stream with optional module path and library keyword context.
    pub fn new_with_context(
        tokens: &'a [Token],
        module_path: Option<String>,
        library_imported_vocab: Option<&ImportedLibraryVocab>,
        library_imported_dsl_surfaces: Option<&ImportedLibraryDslSurfaces>,
    ) -> Self {
        Self {
            tokens,
            source: None,
            pos: 0,
            errors: Vec::new(),
            warnings: Vec::new(),
            declaration_documentation: Vec::new(),
            claimed_embedded_fragment_spans: Vec::new(),
            pending_lex_errors: Vec::new(),
            active_soft_keywords: std::collections::HashSet::new(),
            active_imported_keyword_specs: std::collections::HashMap::new(),
            vocab_block_stack: Vec::new(),
            module_path,
            library_imported_vocab: library_imported_vocab.cloned().unwrap_or_default(),
            library_imported_dsl_surfaces: library_imported_dsl_surfaces.cloned().unwrap_or_default(),
            active_scoped_surface_descriptors: Vec::new(),
            active_scoped_symbol_descriptors: Vec::new(),
            active_embedded_fragment_descriptors: Vec::new(),
            scoped_call_argument_stack: Vec::new(),
            pending_dedent_blank_lines: 0,
        }
    }

    /// Create a new parser with full contextual information plus the original source text.
    ///
    /// This is purely additive relative to [`Parser::new_with_context`]: every other constructor keeps `source`
    /// unset and is completely unaffected. `source` is required for RFC 081 (`#1023`) descriptor-gated embedded
    /// fragments — when a descriptor claims a lexical submode for a vocab-block position, the parser slices the
    /// fragment's raw byte range directly out of `source` (using the enclosing `Indent`/`Dedent` token spans) and
    /// re-tokenizes it with a dedicated submode tokenizer, rather than trying to reinterpret whatever the ordinary
    /// lexer already produced for that range. Without `source`, embedded-fragment descriptors are inert: their
    /// vocab-block body still parses exactly as an ordinary RFC 040/045 statement-list body.
    pub fn new_with_source(
        tokens: &'a [Token],
        module_path: Option<String>,
        library_imported_vocab: Option<&ImportedLibraryVocab>,
        library_imported_dsl_surfaces: Option<&ImportedLibraryDslSurfaces>,
        source: &'a str,
    ) -> Self {
        let mut parser = Self::new_with_context(
            tokens,
            module_path,
            library_imported_vocab,
            library_imported_dsl_surfaces,
        );
        parser.source = Some(source);
        parser
    }

    /// Attach lex errors from a tolerant pre-lex pass (RFC 081, `#1023`) to be reconciled at the end of `parse()`.
    ///
    /// Use this only when `tokens` came from [`crate::lexer::lex_tolerant`] rather than the ordinary
    /// [`crate::lexer::lex`] -- for example after the strict lexer failed outright on source containing embedded
    /// fragment content the ordinary Incan lexer was never meant to tokenize (`;`, `` ` ``, `$`, and similar).
    /// `parse()` drops every error here whose span falls inside a fragment this parse successfully claims, since
    /// that fragment's own submode tokenizer re-scans the byte range independently; every remaining error still
    /// surfaces as a real diagnostic.
    #[must_use]
    pub fn with_pending_lex_errors(mut self, lex_errors: Vec<CompileError>) -> Self {
        self.pending_lex_errors = lex_errors;
        self
    }

    /// Parse the entire token stream into a [`Program`].
    ///
    /// ## Errors
    /// Returns a list of [`CompileError`]s if parsing fails. The parser attempts to recover and continue after an error
    /// to report multiple issues in one pass.
    pub fn parse(self) -> Result<Program, Vec<CompileError>> {
        self.parse_filtering_trivia(None)
    }

    /// Keep native trivia only where the ordinary lexer owned the source.
    fn parse_filtering_trivia(mut self, trivia: Option<&mut Vec<Span>>) -> Result<Program, Vec<CompileError>> {
        let mut declarations = Vec::new();
        let mut seen_test_module = false;

        // Every loaded provider's `Always` vocabulary is active from the module's first line.
        self.activate_imported_keywords_for_import_path(&[]);

        // Skip leading newlines
        self.skip_newlines();
        // Stray top-level DEDENT can appear after error recovery (e.g. unexpected indentation).
        // Ignore it at the module level to avoid cascaded errors.
        self.skip_dedents();

        while !self.is_at_end() {
            // ---- Context: retired `rust.module("...")` directive (RFC 171) ----
            if self.check_keyword(KeywordId::Rust)
                && self.peek_next().kind == TokenKind::Punctuation(PunctuationId::Dot)
            {
                match self.rust_module_directive() {
                    Ok(directive) => self.errors.push(errors::retired_rust_module(directive.span)),
                    Err(e) => {
                        self.errors.push(e);
                        self.synchronize();
                    }
                }
                self.skip_newlines();
                self.skip_dedents();
                continue;
            }

            // ---- Context: compilation-unit feature projection (RFC 114) ----
            if self.starts_feature_condition() {
                match self.feature_conditioned_declarations(&[]) {
                    Ok(conditioned) => {
                        for decl in conditioned {
                            self.note_test_module_declaration(&decl, &mut seen_test_module);
                            declarations.push(decl);
                        }
                    }
                    Err(error) => {
                        self.errors.push(error);
                        self.synchronize();
                    }
                }
                self.skip_newlines();
                self.skip_dedents();
                continue;
            }

            // ---- Context: normal declarations ----
            match self.declaration() {
                Ok(decl) => {
                    self.note_test_module_declaration(&decl, &mut seen_test_module);
                    self.activate_soft_keywords_for_declaration(&decl.node);
                    declarations.push(decl)
                }
                Err(e) => {
                    self.errors.push(e);
                    self.synchronize();
                }
            }
            self.skip_newlines();
            // Same rationale as above: at the module level we should not see DEDENT tokens,
            // but the lexer may emit them and recovery may leave us positioned on them.
            self.skip_dedents();
        }

        let claims = ClaimedFragments::new(std::mem::take(&mut self.claimed_embedded_fragment_spans));
        self.retain_unclaimed_lex_errors(&claims);

        if self.errors.is_empty() {
            if let Some(trivia) = trivia
                && !claims.0.is_empty()
            {
                trivia.retain(|span| !claims.overlaps(*span));
            }
            Ok(Program {
                declarations,
                source_path: self.module_path.clone(),
                warnings: self.warnings,
                declaration_documentation: self.declaration_documentation,
            })
        } else {
            // Fold non-fatal warnings into the error list so callers don't silently lose them when parsing fails.
            // Warnings retain their `ErrorKind::Warning` kind so callers can still distinguish them from errors when
            // needed.
            self.errors.append(&mut self.warnings);
            Err(self.errors)
        }
    }

    /// Enforce one test module per file across ordinary and feature-conditioned declarations.
    fn note_test_module_declaration(&mut self, declaration: &Spanned<Declaration>, seen: &mut bool) {
        if !matches!(declaration.node, Declaration::TestModule(_)) {
            return;
        }
        if *seen {
            self.errors.push(CompileError::syntax(
                "Only one `module tests:` block is allowed per file".to_string(),
                declaration.span,
            ));
        }
        *seen = true;
    }

    /// Retain tolerant-lex errors outside claimed embedded fragments (RFC 081, #1023).
    ///
    /// A claimed fragment was re-tokenized by its own submode grammar, so ordinary lexer errors within its span are
    /// expected noise. Errors elsewhere must reach the user exactly as if the strict lexer had emitted them.
    fn retain_unclaimed_lex_errors(&mut self, claims: &ClaimedFragments) {
        for lex_error in self.pending_lex_errors.drain(..) {
            let is_expected_fragment_noise =
                !errors::applies_in_embedded_fragments(&lex_error) && claims.contains(lex_error.span);
            if !is_expected_fragment_noise {
                self.errors.push(lex_error);
            }
        }
    }

    /// Parse the retired `rust.module("path::to::module")` shape so RFC 171 can report its migration.
    ///
    /// Expects the current token to be `Keyword(Rust)`. Consumes `rust . module ( "..." )`.
    fn rust_module_directive(&mut self) -> Result<Spanned<String>, CompileError> {
        let start = self.current_span().start;

        // Consume `rust`
        self.expect_keyword(KeywordId::Rust, "Expected 'rust'")?;

        // Consume `.`
        self.expect_punct(PunctuationId::Dot, "Expected '.' after 'rust'")?;

        // Consume `module` (an identifier, not a keyword)
        let name = self.identifier_spanned()?;
        if name.node != "module" {
            return Err(errors::expected_token_message(
                "Expected 'module' after 'rust.'",
                &name.node,
                name.span,
            ));
        }

        // Consume `(` string_literal `)`
        self.expect_punct(PunctuationId::LParen, "Expected '(' after 'rust.module'")?;
        let path = self.string_literal()?;
        self.expect_punct(PunctuationId::RParen, "Expected ')' after rust.module path")?;

        let end = self.tokens[self.pos.saturating_sub(1)].span.end;
        Ok(Spanned::new(path, Span::new(start, end)))
    }

    /// Whether the parser is currently parsing a module under `src/`.
    ///
    /// This gates [`Visibility::Public`] on `from ... import ...` (RFC 031). Callers must pass a filesystem-style
    /// module path, as the CLI and LSP do, so the parser can enforce that `pub from` appears only in source
    /// modules.
    ///
    /// On Windows, path-segment checks are ASCII case-insensitive so editor URIs that normalize path casing still
    /// match.
    fn is_src_module(&self) -> bool {
        let Some(module_path) = self.module_path.as_deref() else {
            return false;
        };

        let path = std::path::Path::new(module_path);
        if path.file_name().is_none() {
            return false;
        }

        path.ancestors()
            .skip(1)
            .filter_map(std::path::Path::file_name)
            .any(|segment| path_segment_eq("src", segment))
    }

    /// Activate soft keywords introduced by stdlib or library imports in this declaration.
    fn activate_soft_keywords_for_declaration(&mut self, decl: &Declaration) {
        if let Declaration::Import(import) = decl {
            match &import.kind {
                ImportKind::Module(path) | ImportKind::From { module: path, .. }
                    if !path.is_absolute && path.parent_levels == 0 =>
                {
                    for kw in incan_lang::lang::stdlib::soft_keywords_for_import(&path.segments) {
                        self.active_soft_keywords.insert(kw);
                    }
                    self.activate_imported_keywords_for_import_path(&path.segments);
                }
                ImportKind::PubLibrary { library, path } => {
                    let segments: Vec<String> = std::iter::once(library.clone()).chain(path.iter().cloned()).collect();
                    self.activate_imported_keywords_for_import_path(&segments);
                }
                ImportKind::PubFrom { library, path, .. } => {
                    let segments: Vec<String> = std::iter::once(library.clone()).chain(path.iter().cloned()).collect();
                    self.activate_imported_keywords_for_import_path(&segments);
                }
                _ => {}
            }
        }
    }

    /// Activate keyword registrations contributed by an imported namespace.
    ///
    /// An empty path is module start, which activates every loaded provider's `Always` registrations and surfaces; an
    /// import path activates only the `OnImport` ones its namespace matches, so each activation happens once.
    ///
    /// This bridges serialized vocab metadata into parser state by:
    /// - recording compatible soft-keyword ids in `active_soft_keywords` (for existing parser flows), and
    /// - recording imported keyword surface specs in `active_imported_keyword_specs` (for surface-kind checks driven by
    ///   imported metadata).
    fn activate_imported_keywords_for_import_path(&mut self, import_path: &[String]) {
        let mut provider_keys = self
            .library_imported_vocab
            .keys()
            .chain(self.library_imported_dsl_surfaces.keys())
            .cloned()
            .collect::<Vec<_>>();
        provider_keys.sort();
        provider_keys.dedup();

        for provider_key in provider_keys {
            self.activate_imported_keywords_for_provider(&provider_key, import_path);
        }
    }

    /// Activate one provider's registered vocabulary at module start (empty path) or after its import namespace
    /// matched.
    fn activate_imported_keywords_for_provider(&mut self, provider_key: &str, import_path: &[String]) {
        if let Some(surfaces) = self.library_imported_dsl_surfaces.get(provider_key) {
            for surface in surfaces {
                if !activation_applies(&surface.activation, import_path) {
                    continue;
                }
                self.active_scoped_surface_descriptors
                    .extend(
                        surface
                            .scoped_surfaces
                            .iter()
                            .cloned()
                            .map(|descriptor| ActiveScopedSurfaceDescriptor {
                                dependency_key: provider_key.to_string(),
                                descriptor,
                            }),
                    );
                self.active_scoped_symbol_descriptors
                    .extend(
                        surface
                            .scoped_symbols
                            .iter()
                            .cloned()
                            .map(|descriptor| ActiveScopedSymbolDescriptor {
                                dependency_key: provider_key.to_string(),
                                descriptor,
                            }),
                    );
                self.active_embedded_fragment_descriptors
                    .extend(surface.embedded_fragments.iter().cloned().map(|descriptor| {
                        ActiveEmbeddedFragmentDescriptor {
                            dependency_key: provider_key.to_string(),
                            descriptor,
                        }
                    }));
            }
        }

        let Some(registrations) = self.library_imported_vocab.get(provider_key) else {
            return;
        };

        for registration in registrations {
            if !activation_applies(&registration.activation, import_path) {
                continue;
            }

            let namespace = match &registration.activation {
                incan_vocab::KeywordActivation::OnImport { namespace } => namespace.as_str(),
                _ => provider_key,
            };
            let declarations = self
                .library_imported_dsl_surfaces
                .get(provider_key)
                .into_iter()
                .flatten()
                .filter(|surface| match (&surface.activation, &registration.activation) {
                    (
                        incan_vocab::KeywordActivation::OnImport { namespace: declared },
                        incan_vocab::KeywordActivation::OnImport { namespace },
                    ) => {
                        let declared = declared.trim();
                        declared == namespace.trim() || (declared.is_empty() && namespace == provider_key)
                    }
                    _ => surface.activation == registration.activation,
                })
                .flat_map(|surface| &surface.declarations);
            let mut owners = std::collections::HashMap::new();
            let mut owned_keywords = std::collections::HashSet::new();
            for declaration in declarations {
                owners
                    .entry((
                        declaration.keyword.as_str(),
                        declaration.compound_tokens.as_slice(),
                        &declaration.placement,
                    ))
                    .or_insert(declaration);
                collect_owned_vocab_keywords(declaration, &mut owned_keywords);
            }

            for keyword in &registration.keywords {
                if let Some(id) = incan_lang::lang::keywords::from_str(&keyword.name)
                    && incan_lang::lang::keywords::is_soft(id)
                {
                    self.active_soft_keywords.insert(id);
                }
                let declaration = owners
                    .get(&(
                        keyword.name.as_str(),
                        keyword.compound_tokens.as_slice(),
                        &keyword.placement,
                    ))
                    .copied();
                if declaration.is_none() && owned_keywords.contains(keyword) {
                    continue;
                }
                let spec = ActiveImportedKeywordSpec::from_keyword(
                    provider_key,
                    namespace,
                    &registration.valid_decorators,
                    keyword,
                    declaration,
                    None,
                );
                self.active_imported_keyword_specs
                    .entry(keyword.name.clone())
                    .or_default()
                    .push(spec);
            }
        }
    }
}

/// Identify the flattened transport entries already activated through their owning declarations.
fn collect_owned_vocab_keywords(
    declaration: &incan_vocab::DeclarationSurface,
    keywords: &mut std::collections::HashSet<incan_vocab::KeywordSpec>,
) {
    keywords.extend(
        declaration
            .clauses
            .iter()
            .map(|clause| owned_clause_keyword(declaration, clause)),
    );
    for child in &declaration.declarations {
        keywords.insert(
            incan_vocab::KeywordSpec::block(&child.keyword)
                .with_compound_tokens(child.compound_tokens.clone())
                .with_placement(child.placement.clone()),
        );
        collect_owned_vocab_keywords(child, keywords);
    }
}

/// Return `true` when an activation rule fires here: `Always` at module start (an empty path), `OnImport` at an
/// import of its namespace or of a namespace that encloses it.
fn activation_applies(activation: &incan_vocab::KeywordActivation, import_path: &[String]) -> bool {
    match activation {
        incan_vocab::KeywordActivation::Always => import_path.is_empty(),
        incan_vocab::KeywordActivation::OnImport { namespace } => {
            !import_path.is_empty() && import_path_activates_namespace(import_path, namespace)
        }
        _ => false,
    }
}

/// Return whether an `OnImport` namespace is activated by an import path.
fn import_path_activates_namespace(import_path: &[String], namespace: &str) -> bool {
    let imported = import_path.join(".");
    let trimmed = namespace.trim();
    !trimmed.is_empty() && (trimmed == imported || trimmed.starts_with(&format!("{imported}.")))
}

#[cfg(test)]
mod path_segment_tests {
    use std::ffi::OsStr;

    use super::path_segment_eq;

    /// Windows paths ignore ASCII case, so any spelling of `src` names the source folder; another name does not.
    #[cfg(windows)]
    #[test]
    fn windows_path_segments_ignore_ascii_case() {
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStringExt;

        assert!(path_segment_eq("src", OsStr::new("src")));
        assert!(path_segment_eq("src", OsStr::new("SRC")));
        assert!(path_segment_eq("src", OsStr::new("Src")));
        assert!(!path_segment_eq("src", OsStr::new("source")));
        assert!(!path_segment_eq("src", OsStr::new("src ")));
        // A lone surrogate is not text, so it never equals an expected spelling.
        assert!(!path_segment_eq("src", &OsString::from_wide(&[0x73, 0xD800, 0x63])));
    }

    /// Other hosts compare path segments exactly.
    #[cfg(not(windows))]
    #[test]
    fn path_segments_compare_exactly() {
        assert!(path_segment_eq("src", OsStr::new("src")));
        assert!(!path_segment_eq("src", OsStr::new("SRC")));
        assert!(!path_segment_eq("src", OsStr::new("Src")));
        assert!(!path_segment_eq("src", OsStr::new("source")));
    }
}
