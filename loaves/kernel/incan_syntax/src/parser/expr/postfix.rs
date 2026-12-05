/// Postfix expression parsing: calls, fluent chains, call-site type arguments, indexing and slicing.
impl<'a> Parser<'a> {
    /// Parse postfix forms such as calls, method calls, field access, indexing, and `?`.
    fn postfix(&mut self) -> Result<Spanned<Expr>, CompileError> {
        let mut expr = self.primary()?;
        let mut fluent_layout_depth = 0usize;

        loop {
            if self.consume_fluent_chain_terminator(&mut fluent_layout_depth) {
                break;
            }
            self.consume_fluent_chain_continuation(&mut fluent_layout_depth);

            if self.match_token(&TokenKind::Punctuation(PunctuationId::Question)) {
                let span = Span::new(expr.span.start, self.tokens[self.pos - 1].span.end);
                expr = Spanned::new(Expr::Try(Box::new(expr)), span);
            } else if self.match_token(&TokenKind::Punctuation(PunctuationId::Dot)) {
                expr = self.postfix_member(expr)?;
            } else if self.check_punct(PunctuationId::LBracket) {
                expr = self.postfix_brackets(expr)?;
            } else if self.match_token(&TokenKind::Punctuation(PunctuationId::LParen)) {
                let args = self.postfix_arguments(self.call_argument_target(&expr))?;
                let span = Span::new(expr.span.start, self.tokens[self.pos - 1].span.end);
                expr = if let Expr::Ident(name) = &expr.node {
                    if let Some(active) = self.active_scoped_symbol_descriptor(name, span)? {
                        Spanned::new(
                            Expr::Surface(Box::new(SurfaceExpr {
                                key: SurfaceFeatureKey::ScopedDslSurface {
                                    dependency_key: active.dependency_key.clone(),
                                    descriptor_key: active.descriptor.key.clone(),
                                },
                                payload: SurfaceExprPayload::ScopedSymbolCall {
                                    symbol: name.clone(),
                                    args,
                                    owner: self.scoped_symbol_owner(active),
                                },
                            })),
                            span,
                        )
                    } else if let Some(error) = self.scoped_symbol_misuse_error(name, span)? {
                        return Err(error);
                    } else {
                        Spanned::new(Expr::Call(Box::new(expr), Vec::new(), args), span)
                    }
                } else {
                    Spanned::new(Expr::Call(Box::new(expr), Vec::new(), args), span)
                };
            } else {
                break;
            }
        }

        Ok(expr)
    }

    /// Parse a written member and its optional ordinary argument list. A following bracket belongs to postfix parsing.
    fn postfix_member(&mut self, receiver: Spanned<Expr>) -> Result<Spanned<Expr>, CompileError> {
        if let TokenKind::Int(index) = &self.peek().kind {
            let field = index.value.to_string();
            self.advance();
            let span = Span::new(receiver.span.start, self.tokens[self.pos - 1].span.end);
            return Ok(Spanned::new(Expr::Field(Box::new(receiver), field), span));
        }
        let name = self.identifier_or_any_keyword()?;
        let args = if self.match_punct(PunctuationId::LParen) {
            Some(self.postfix_arguments(Some(name.clone()))?)
        } else {
            None
        };
        let span = Span::new(receiver.span.start, self.tokens[self.pos - 1].span.end);
        let node = match args {
            Some(args) => Expr::MethodCall(Box::new(receiver), name, Vec::new(), args),
            None => Expr::Field(Box::new(receiver), name),
        };
        Ok(Spanned::new(node, span))
    }

    /// Parse the arguments and closing parenthesis of a postfix call after consuming its opening parenthesis.
    fn postfix_arguments(&mut self, target: Option<String>) -> Result<Vec<CallArg>, CompileError> {
        let args = self.call_args_for(target)?;
        self.expect(
            &TokenKind::Punctuation(PunctuationId::RParen),
            "Expected ')' after arguments",
        )?;
        Ok(args)
    }

    /// Keep both complete readings of brackets before a declaration-shaped call head. Other subscripts retain their
    /// ordinary expression form, including subscripts on computed values and the first subscript of a chain.
    fn postfix_brackets(&mut self, base: Spanned<Expr>) -> Result<Spanned<Expr>, CompileError> {
        if !matches!(base.node, Expr::Ident(_) | Expr::Field(_, _)) {
            return self.postfix_subscript(base);
        }
        let Some(close) = self.call_site_bracket_end() else {
            return self.postfix_subscript(base);
        };
        let opening = self.pos;
        let types = self.parse_call_site_type_args();
        self.pos = opening;
        let errors = self.errors.len();
        let warnings = self.warnings.len();
        let claims = self.claimed_embedded_fragment_spans.len();
        let blank_lines = self.pending_dedent_blank_lines;
        let value = self.parse_subscript();
        let subscript = match value {
            Ok(value) if self.pos == close + 1 => Some(value),
            _ => {
                self.errors.truncate(errors);
                self.warnings.truncate(warnings);
                self.claimed_embedded_fragment_spans.truncate(claims);
                self.pending_dedent_blank_lines = blank_lines;
                self.pos = close + 1;
                None
            }
        };
        let type_args = match types {
            Ok(types) => types,
            Err(error) if subscript.is_none() => return Err(error),
            Err(_) => Vec::new(),
        };
        self.advance(); // the opening parenthesis already established by the bracket lookahead
        let args = self.postfix_arguments(self.call_argument_target(&base))?;
        let span = Span::new(base.span.start, self.tokens[self.pos - 1].span.end);
        let node = if let Some((subscript, end)) = subscript {
            let subscript = Self::spanned_subscript(base, subscript, end);
            let callee_span = subscript.span;
            let callee = Spanned::new(Expr::BracketCallee(Box::new(subscript)), callee_span);
            Expr::Call(Box::new(callee), type_args, args)
        } else {
            match base.node {
                Expr::Field(receiver, name) => Expr::MethodCall(receiver, name, type_args, args),
                _ if type_args.is_empty() => return Err(errors::empty_index_not_allowed(self.tokens[opening].span)),
                _ => Expr::Call(Box::new(base), type_args, args),
            }
        };
        Ok(Spanned::new(node, span))
    }

    /// Parse an ordinary index or slice and give it the span from the base through the closing bracket.
    fn postfix_subscript(&mut self, base: Spanned<Expr>) -> Result<Spanned<Expr>, CompileError> {
        let (subscript, end) = self.parse_subscript()?;
        Ok(Self::spanned_subscript(base, subscript, end))
    }

    /// Parse a subscript body with its bracket delimiters, leaving the following postfix token untouched.
    fn parse_subscript(&mut self) -> Result<(IndexOrSlice, usize), CompileError> {
        self.advance(); // opening bracket
        let subscript = self.index_or_slice()?;
        self.expect(
            &TokenKind::Punctuation(PunctuationId::RBracket),
            "Expected ']' after index/slice",
        )?;
        Ok((subscript, self.tokens[self.pos - 1].span.end))
    }

    /// Build the same subscript node for a standalone read and a potential indexed callee.
    fn spanned_subscript(base: Spanned<Expr>, subscript: IndexOrSlice, end: usize) -> Spanned<Expr> {
        let span = Span::new(base.span.start, end);
        let node = match subscript {
            IndexOrSlice::Index(index) => Expr::Index(Box::new(base), Box::new(index)),
            IndexOrSlice::Slice(slice) => Expr::Slice(Box::new(base), slice),
        };
        Spanned::new(node, span)
    }

    /// Consume the layout prefix for an indented fluent method/field continuation.
    ///
    /// This accepts source shaped as:
    ///
    /// ```text
    /// value = receiver
    ///     .method()
    ///     .field
    /// ```
    ///
    /// The lexer emits ordinary `Newline`/`Indent`/`Dedent` tokens for that layout. Treating the indented leading
    /// `.` as expression continuation keeps fluent APIs writable without requiring wrapping parentheses.
    fn consume_fluent_chain_continuation(&mut self, fluent_layout_depth: &mut usize) -> bool {
        if !self.check(&TokenKind::Newline) {
            return false;
        }

        let next = self.tokens.get(self.pos + 1).map(|token| &token.kind);
        let after_next = self.tokens.get(self.pos + 2).map(|token| &token.kind);
        if matches!(next, Some(TokenKind::Indent))
            && matches!(after_next, Some(TokenKind::Punctuation(PunctuationId::Dot)))
        {
            self.advance(); // newline
            self.advance(); // continuation indent
            *fluent_layout_depth += 1;
            return true;
        }

        if *fluent_layout_depth > 0 && matches!(next, Some(TokenKind::Punctuation(PunctuationId::Dot))) {
            self.advance(); // newline between continuation lines
            return true;
        }

        false
    }

    /// Consume the layout suffix that closes an indented fluent continuation.
    fn consume_fluent_chain_terminator(&mut self, fluent_layout_depth: &mut usize) -> bool {
        if *fluent_layout_depth == 0 || !self.check(&TokenKind::Newline) {
            return false;
        }

        let mut next_non_newline = self.pos;
        while matches!(
            self.tokens.get(next_non_newline).map(|token| &token.kind),
            Some(TokenKind::Newline)
        ) {
            next_non_newline += 1;
        }

        if !matches!(
            self.tokens.get(next_non_newline).map(|token| &token.kind),
            Some(TokenKind::Dedent)
        ) {
            return false;
        }

        while self.pos < next_non_newline {
            self.advance(); // final continuation newline or blank continuation line
        }
        self.advance(); // continuation dedent
        *fluent_layout_depth = fluent_layout_depth.saturating_sub(1);
        true
    }

    /// Parse one call-site type argument: either a full [`Type`] or the inference placeholder `_`.
    pub(super) fn call_site_type_arg(&mut self) -> Result<Spanned<Type>, CompileError> {
        if let TokenKind::Ident(name) = &self.peek().kind
            && name == "_"
        {
            let span = self.peek().span;
            self.advance();
            return Ok(Spanned::new(Type::Infer, span));
        }
        self.type_expr()
    }

    /// Parse optional explicit call-site type arguments (`[T, U]`) without consuming non-call brackets.
    ///
    /// This is intentionally conservative: we only treat brackets as call-site type args when the matching `]` is
    /// followed immediately by `(`.
    pub(super) fn call_site_type_args(&mut self) -> Result<Vec<Spanned<Type>>, CompileError> {
        if self.call_site_bracket_end().is_none() {
            return Ok(Vec::new());
        }
        self.parse_call_site_type_args()
    }

    /// Find the matching bracket only when the next token starts a call.
    fn call_site_bracket_end(&self) -> Option<usize> {
        if !self.check_punct(PunctuationId::LBracket) {
            return None;
        }
        let mut depth = 0usize;
        for (index, token) in self.tokens.iter().enumerate().skip(self.pos) {
            match token.kind {
                TokenKind::Punctuation(PunctuationId::LBracket) => depth += 1,
                TokenKind::Punctuation(PunctuationId::RBracket) => {
                    depth -= 1;
                    if depth == 0 {
                        return self
                            .tokens
                            .get(index + 1)
                            .filter(|next| next.kind == TokenKind::Punctuation(PunctuationId::LParen))
                            .map(|_| index);
                    }
                }
                TokenKind::Eof => break,
                _ => {}
            }
        }
        None
    }

    /// Read one explicit type-argument list after lookahead has established its bracket bounds.
    fn parse_call_site_type_args(&mut self) -> Result<Vec<Spanned<Type>>, CompileError> {
        self.advance(); // consume `[`
        let mut args = Vec::new();
        if !self.check(&TokenKind::Punctuation(PunctuationId::RBracket)) {
            loop {
                args.push(self.call_site_type_arg()?);
                if !self.match_token(&TokenKind::Punctuation(PunctuationId::Comma)) {
                    break;
                }
                if self.check(&TokenKind::Punctuation(PunctuationId::RBracket)) {
                    break;
                }
            }
        }
        self.expect_punct(
            PunctuationId::RBracket,
            "Expected ']' after explicit call type arguments",
        )?;
        Ok(args)
    }

    /// Parse index or slice expression inside brackets Handles: [expr], [start:end], [start:end:step], [:end],
    /// [start:], [::step], [start::step]
    fn index_or_slice(&mut self) -> Result<IndexOrSlice, CompileError> {
        // Check for immediate colon (slice starting with no start value)
        if self.check(&TokenKind::Punctuation(PunctuationId::Colon)) {
            return self.parse_slice(None);
        }
        if self.check(&TokenKind::Punctuation(PunctuationId::ColonColon)) {
            return self.parse_slice_without_end(None);
        }

        // Check for immediate closing bracket (not valid, but let expression handle error)
        if self.check(&TokenKind::Punctuation(PunctuationId::RBracket)) {
            return Err(errors::empty_index_not_allowed(self.current_span()));
        }

        // Parse first expression
        let first = self.expression()?;

        // Check if this is a slice (has colon after first expression)
        if self.check(&TokenKind::Punctuation(PunctuationId::Colon)) {
            return self.parse_slice(Some(first));
        }
        if self.check(&TokenKind::Punctuation(PunctuationId::ColonColon)) {
            return self.parse_slice_without_end(Some(first));
        }

        // Just a regular index
        Ok(IndexOrSlice::Index(first))
    }

    /// Parse slice syntax after optional start expression start is already parsed, now parse [:end[:step]]
    fn parse_slice(&mut self, start: Option<Spanned<Expr>>) -> Result<IndexOrSlice, CompileError> {
        // Consume the first colon
        self.expect(&TokenKind::Punctuation(PunctuationId::Colon), "Expected ':' in slice")?;

        // Parse end (optional - check for ] or :)
        let end = if !self.check(&TokenKind::Punctuation(PunctuationId::RBracket))
            && !self.check(&TokenKind::Punctuation(PunctuationId::Colon))
        {
            Some(Box::new(self.expression()?))
        } else {
            None
        };

        // Parse step (optional - only if there's another colon)
        let step = if self.match_token(&TokenKind::Punctuation(PunctuationId::Colon)) {
            if !self.check(&TokenKind::Punctuation(PunctuationId::RBracket)) {
                Some(Box::new(self.expression()?))
            } else {
                None
            }
        } else {
            None
        };

        Ok(IndexOrSlice::Slice(SliceExpr {
            start: start.map(Box::new),
            end,
            step,
        }))
    }

    /// Parse a slice whose end is omitted and whose two colons the lexer reads as one `::` token (`[::step]`,
    /// `[start::step]`, `[::]`); the start, if any, is already parsed.
    fn parse_slice_without_end(&mut self, start: Option<Spanned<Expr>>) -> Result<IndexOrSlice, CompileError> {
        self.expect(
            &TokenKind::Punctuation(PunctuationId::ColonColon),
            "Expected '::' in slice",
        )?;
        let step = if self.check(&TokenKind::Punctuation(PunctuationId::RBracket)) {
            None
        } else {
            Some(Box::new(self.expression()?))
        };
        Ok(IndexOrSlice::Slice(SliceExpr {
            start: start.map(Box::new),
            end: None,
            step,
        }))
    }
}
