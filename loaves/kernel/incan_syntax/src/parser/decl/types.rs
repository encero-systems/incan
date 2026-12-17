/// Type and newtype declarations.
impl<'a> Parser<'a> {
    /// Parse either a type alias or a newtype declaration.
    ///
    /// Dispatch logic (after consuming `type` / `newtype` keyword, name, type params, and `=`):
    ///
    /// - `type X[T] = newtype Y[T]` → newtype (struct wrapper)
    /// - `newtype X = Y`            → newtype (alternate form)
    /// - `type X = int[gt=0]`       → constrained scalar (validated newtype)
    /// - `type X[T] = Y[T]`         → type alias (`pub type X<T> = Y<T>`)
    pub(super) fn type_or_newtype_decl(
        &mut self,
        decorators: Vec<Spanned<Decorator>>,
        visibility: Visibility,
    ) -> Result<TypeOrNewtype, CompileError> {
        // Support both: "type X = ..." and "newtype X = T"
        let is_newtype_keyword = self.match_keyword(KeywordId::Newtype);
        if !is_newtype_keyword {
            self.expect_keyword(KeywordId::Type, "Expected 'type' or 'newtype'")?;
        }
        let name = self.identifier()?;
        let type_params = self.type_params()?;
        self.expect_op(OperatorId::Eq, "Expected '=' after type name")?;

        // ---- `newtype X = Y` or `type X = newtype Y` → newtype ----
        // ---- `type X = rusttype Y`                   → rusttype (RFC 041 surface form) ----
        // ---- `type X = Y`                            → type alias ----
        if is_newtype_keyword || self.match_keyword(KeywordId::Newtype) {
            Ok(TypeOrNewtype::Newtype(Box::new(self.finish_newtype(
                decorators,
                visibility,
                name,
                type_params,
                false,
            )?)))
        } else if self.match_ident_text("rusttype") {
            Ok(TypeOrNewtype::Newtype(Box::new(self.finish_newtype(
                decorators,
                visibility,
                name,
                type_params,
                true,
            )?)))
        } else {
            let target = self.type_expr()?;
            if matches!(target.node, Type::ConstrainedPrimitive(..)) {
                return Ok(TypeOrNewtype::Newtype(Box::new(NewtypeDecl {
                    visibility,
                    decorators,
                    name,
                    type_params,
                    is_rusttype: false,
                    is_constrained_scalar: true,
                    underlying: target,
                    traits: Vec::new(),
                    docstring: None,
                    rebindings: Vec::new(),
                    method_aliases: Vec::new(),
                    method_partials: Vec::new(),
                    associated_types: Vec::new(),
                    interop_edges: Vec::new(),
                    methods: Vec::new(),
                })));
            }
            Ok(TypeOrNewtype::Alias(TypeAliasDecl {
                visibility,
                name,
                type_params,
                target,
                error_role: None,
            }))
        }
    }

    /// Finish parsing a newtype body after the `=` (and optional `newtype` keyword) has been consumed.
    fn finish_newtype(
        &mut self,
        decorators: Vec<Spanned<Decorator>>,
        visibility: Visibility,
        name: Ident,
        type_params: Vec<TypeParam>,
        is_rusttype: bool,
    ) -> Result<NewtypeDecl, CompileError> {
        let underlying = self.type_expr()?;
        let traits = if self.match_keyword(KeywordId::With) {
            self.trait_supertrait_list_spanned()?
        } else {
            Vec::new()
        };
        let mut docstring = None;
        let mut rebindings = Vec::new();
        let mut method_aliases = Vec::new();
        let mut method_partials = Vec::new();
        let mut associated_types = Vec::new();
        let mut interop_edges = Vec::new();
        let mut seen_interop_block = false;

        let methods = if self.match_punct(PunctuationId::Colon) {
            self.expect(&TokenKind::Newline, "Expected newline after ':'")?;
            self.expect_suite_indent("Expected indented block")?;

            let mut methods = Vec::new();
            self.skip_newlines();

            // Capture optional docstring at the start of the newtype body.
            if let TokenKind::String(s) = &self.peek().kind {
                docstring = Some(s.clone());
                self.advance();
                self.match_token(&TokenKind::Newline);
                self.skip_newlines();
            }

            while !self.check(&TokenKind::Dedent) && !self.is_at_end() {
                if self.peek_ident_text("interop") && self.peek_next().kind.is_punctuation(PunctuationId::Colon) {
                    if seen_interop_block {
                        return Err(errors::expected_token_message(
                            "Duplicate `interop:` block; only one is allowed",
                            &format!("{:?}", self.peek().kind),
                            self.current_span(),
                        ));
                    }
                    seen_interop_block = true;
                    self.advance(); // `interop`
                    self.expect_punct(PunctuationId::Colon, "Expected ':' after `interop`")?;
                    self.expect(&TokenKind::Newline, "Expected newline after `interop:`")?;
                    self.expect_suite_indent("Expected indented block for `interop:`")?;
                    self.skip_newlines();
                    while !self.check(&TokenKind::Dedent) && !self.is_at_end() {
                        interop_edges.push(self.interop_edge_decl()?);
                        self.skip_newlines();
                    }
                    self.expect(&TokenKind::Dedent, "Expected dedent after `interop:` block")?;
                    continue;
                }

                if self.starts_method_partial_decl() {
                    method_partials.push(self.method_partial_decl()?);
                    self.skip_newlines();
                    continue;
                }

                if self.check_keyword(KeywordId::Type) {
                    associated_types.push(self.associated_type_decl()?);
                    self.skip_newlines();
                    continue;
                }

                if self.check(&TokenKind::Ident(String::new())) && self.peek_next().kind.is_operator(OperatorId::Eq) {
                    let alias = self.method_alias_decl()?;
                    rebindings.push(Spanned::new(
                        RebindingDecl {
                            name: alias.node.name.clone(),
                            target: Spanned::new(Expr::Ident(alias.node.target.clone()), alias.span),
                        },
                        alias.span,
                    ));
                    method_aliases.push(alias);
                    self.skip_newlines();
                    continue;
                }

                let method_decorators = self.decorators()?;
                methods.push(self.method_decl(method_decorators, false)?);
                self.skip_newlines();
            }

            self.expect(&TokenKind::Dedent, "Expected dedent after newtype body")?;
            methods
        } else {
            Vec::new()
        };

        Ok(NewtypeDecl {
            visibility,
            decorators,
            name,
            type_params,
            is_rusttype,
            is_constrained_scalar: false,
            underlying,
            traits,
            docstring,
            rebindings,
            method_aliases,
            method_partials,
            associated_types,
            interop_edges,
            methods,
        })
    }

    /// Parse a `type Assoc for Trait = Type` declaration inside a newtype/rusttype body.
    fn associated_type_decl(&mut self) -> Result<Spanned<AssociatedTypeDecl>, CompileError> {
        let start = self.current_span().start;
        self.expect_keyword(KeywordId::Type, "Expected 'type' in associated type declaration")?;
        let name = self.identifier()?;
        self.expect_keyword(KeywordId::For, "Expected 'for' after associated type name")?;
        let trait_target = self.trait_bound_spanned()?;
        self.expect_op(OperatorId::Eq, "Expected '=' in associated type declaration")?;
        let ty = self.type_expr()?;
        let end = self.tokens[self.pos.saturating_sub(1)].span.end;

        Ok(Spanned::new(
            AssociatedTypeDecl { name, trait_target, ty },
            Span::new(start, end),
        ))
    }

    fn interop_edge_decl(&mut self) -> Result<Spanned<InteropEdgeDecl>, CompileError> {
        let start = self.current_span().start;
        let direction = if self.match_keyword(KeywordId::From) {
            InteropDirection::From
        } else if self.match_ident_text("into") {
            InteropDirection::Into
        } else {
            return Err(errors::expected_token_message(
                "Expected `from` or `into` in interop edge",
                &format!("{:?}", self.peek().kind),
                self.current_span(),
            ));
        };

        let ty = self.type_expr()?;

        let adapter_kind = if self.match_ident_text("via") {
            InteropAdapterKind::Via
        } else if self.match_ident_text("try") {
            InteropAdapterKind::Try
        } else {
            return Err(errors::expected_token_message(
                "Expected `via` or `try` in interop edge",
                &format!("{:?}", self.peek().kind),
                self.current_span(),
            ));
        };

        let adapter = self.expression()?;
        let end = self.tokens[self.pos.saturating_sub(1)].span.end;
        Ok(Spanned::new(
            InteropEdgeDecl {
                direction,
                ty,
                adapter_kind,
                adapter,
            },
            Span::new(start, end),
        ))
    }
}

/// Result of parsing a `type` / `newtype` declaration.
pub(super) enum TypeOrNewtype {
    Alias(TypeAliasDecl),
    Newtype(Box<NewtypeDecl>),
}
