/// Parsed receiver facts and remaining explicit parameters for one method declaration.
type ParsedReceiverAndParams = (Option<Receiver>, Option<Spanned<Ident>>, Vec<Spanned<Param>>);

/// The separators of one declaration or signature parameter list.
#[derive(Default)]
struct ParameterModes {
    positional_only_end: Option<usize>,
    keyword_only_start: Option<usize>,
    bare_star: Option<Span>,
    has_keyword_only: bool,
}

impl ParameterModes {
    /// A variadic positional entry starts the keyword-only group after itself.
    fn note_parameter(&mut self, kind: ParamKind, next_index: usize) {
        if kind == ParamKind::RestPositional {
            self.keyword_only_start.get_or_insert(next_index);
        } else if kind == ParamKind::Normal && self.keyword_only_start.is_some() {
            self.has_keyword_only = true;
        }
    }

    /// Convert an ordinary parameter's position into its checked role.
    fn kind(&self, index: usize, written: ParamKind) -> ParamKind {
        if written != ParamKind::Normal {
            return written;
        }
        if self.positional_only_end.is_some_and(|end| index < end) {
            ParamKind::PositionalOnly
        } else if self.keyword_only_start.is_some_and(|start| index >= start) {
            ParamKind::KeywordOnly
        } else {
            ParamKind::Normal
        }
    }

    /// A bare star must introduce a named fixed parameter.
    fn validate(&self) -> Result<(), CompileError> {
        if let Some(span) = self.bare_star
            && !self.has_keyword_only
        {
            return Err(CompileError::syntax(
                "Expected a keyword-only parameter after '*'".to_owned(),
                span,
            ));
        }
        Ok(())
    }
}

impl<'a> Parser<'a> {
    /// Parse a nested forwarding declaration as an immutable binding of a lexical closure.
    ///
    /// The checker authenticates the argument model in the sole keyword-rest parameter.
    fn forwarding_closure_statement(&mut self) -> Result<Statement, CompileError> {
        let start = self.current_span().start;
        self.expect_keyword(KeywordId::Def, "Expected 'def'")?;
        let name = self.identifier_spanned()?;
        self.expect_punct(PunctuationId::LParen, "Expected '(' after forwarding declaration name")?;
        let params = self.params()?;
        self.expect_punct(PunctuationId::RParen, "Expected ')' after parameters")?;
        if !matches!(params.as_slice(), [parameter]
            if parameter.node.kind == ParamKind::RestKeyword
                && matches!(parameter.node.ty.node, Type::Generic(..) | Type::DottedGeneric(..)))
        {
            return Err(CompileError::syntax(
                "A nested def requires a single forwarding parameter '**args: ArgumentsOf[F]'".to_owned(),
                name.span,
            ));
        }
        self.expect_punct(PunctuationId::Arrow, "Expected '->' before return type")?;
        let result = self.type_expr()?;
        self.expect_punct(PunctuationId::Colon, "Expected ':' after return type")?;
        if !self.match_token(&TokenKind::Newline) {
            return Err(CompileError::syntax(
                "Expected newline after ':'".to_owned(),
                self.current_span(),
            ));
        }
        self.expect_suite_indent("Expected indented block")?;
        let body = self.block()?;
        if !self.match_token(&TokenKind::Dedent) {
            return Err(CompileError::syntax(
                "Expected dedent after forwarding body".to_owned(),
                self.current_span(),
            ));
        }
        let end = self.tokens[self.pos.saturating_sub(1)].span.end;
        let suite = crate::ast::ForwardingSuite { result, body };
        let closure = Expr::Closure(
            params,
            Box::new(Spanned::new(
                Expr::ForwardingSuite(Box::new(suite)),
                Span::new(start, end),
            )),
        );
        Ok(Statement::Assignment(AssignmentStmt {
            binding: BindingKind::Let,
            name: name.node,
            name_span: name.span,
            ty: None,
            value: Spanned::new(closure, Span::new(start, end)),
        }))
    }

    /// Parse a function declaration.
    fn function_decl(
        &mut self,
        decorators: Vec<Spanned<Decorator>>,
        visibility: Visibility,
    ) -> Result<FunctionDecl, CompileError> {
        let mut surface_modifiers = Vec::new();
        while let Some(id) = self.match_surface_keyword(KeywordSurfaceKind::DeclarationModifier) {
            surface_modifiers.push(SurfaceModifier {
                key: SurfaceFeatureKey::SoftKeyword(id),
            });
        }
        self.expect_keyword(KeywordId::Def, "Expected 'def'")?;
        let name = self.identifier()?;

        // Parse optional generic type parameters: def func[T, E](...)
        let type_params = self.type_params()?;

        self.expect_punct(PunctuationId::LParen, "Expected '(' after function name")?;
        let params = self.params()?;
        self.expect_punct(PunctuationId::RParen, "Expected ')' after parameters")?;
        self.expect_punct(PunctuationId::Arrow, "Expected '->' before return type")?;
        let return_type = self.type_expr()?;
        let result_source = self.result_source()?;
        self.expect_punct(PunctuationId::Colon, "Expected ':' after return type")?;
        self.expect(&TokenKind::Newline, "Expected newline after ':'")?;
        self.expect_suite_indent("Expected indented block")?;

        let body = self.block()?;

        self.expect(&TokenKind::Dedent, "Expected dedent after function body")?;

        Ok(FunctionDecl {
            visibility,
            decorators,
            surface_modifiers,
            name,
            type_params,
            params,
            return_type,
            result_source,
            body,
        })
    }

    /// Parse a method declaration, optionally allowing abstract body-less methods in trait contexts.
    fn method_decl(
        &mut self,
        decorators: Vec<Spanned<Decorator>>,
        allow_abstract: bool,
    ) -> Result<Spanned<MethodDecl>, CompileError> {
        let start = self.current_span().start;
        let visibility = if self.match_keyword(KeywordId::Pub) {
            Visibility::Public
        } else {
            Visibility::Private
        };
        let mut surface_modifiers = Vec::new();
        while let Some(id) = self.match_surface_keyword(KeywordSurfaceKind::DeclarationModifier) {
            surface_modifiers.push(SurfaceModifier {
                key: SurfaceFeatureKey::SoftKeyword(id),
            });
        }
        self.expect_keyword(KeywordId::Def, "Expected 'def'")?;
        let name = self.identifier_or_from_keyword()?;
        let type_params = self.type_params()?;
        self.expect_punct(PunctuationId::LParen, "Expected '(' after method name")?;

        // Parse receiver and params
        let is_classmethod = decorators.iter().any(|decorator| {
            incan_lang::lang::decorators::from_segments(&decorator.node.path.segments)
                == Some(incan_lang::lang::decorators::DecoratorId::ClassMethod)
        });
        let (receiver, receiver_binding, params) = self.receiver_and_params(is_classmethod)?;

        self.expect_punct(PunctuationId::RParen, "Expected ')' after parameters")?;
        let trait_target = if self.match_keyword(KeywordId::For) {
            Some(self.trait_bound_spanned()?)
        } else {
            None
        };
        self.expect_punct(PunctuationId::Arrow, "Expected '->' before return type")?;
        let return_type = self.type_expr()?;
        if self.check_keyword(KeywordId::For) {
            return Err(errors::method_trait_target_after_return_type(self.current_span()));
        }

        let result_source = self.result_source()?;

        // Check for abstract method (no body), ellipsis, or block.
        let body = if self.check(&TokenKind::Newline) {
            if !allow_abstract {
                return Err(errors::method_decl_expected_body(self.current_span()));
            }
            None
        } else if self.match_punct(PunctuationId::Colon) {
            if self.match_punct(PunctuationId::Ellipsis) {
                None
            } else {
                self.expect(&TokenKind::Newline, "Expected newline after ':'")?;
                self.expect_suite_indent("Expected indented block")?;
                let b = self.block()?;
                self.expect(&TokenKind::Dedent, "Expected dedent after method body")?;
                Some(b)
            }
        } else {
            return Err(errors::method_decl_expected_body(self.current_span()));
        };

        let end = self.tokens[self.pos - 1].span.end;

        Ok(Spanned::new(
            MethodDecl {
                visibility,
                decorators,
                surface_modifiers,
                name,
                type_params,
                receiver,
                receiver_binding,
                params,
                trait_target,
                return_type,
                result_source,
                body,
            },
            Span::new(start, end),
        ))
    }

    /// Parse one optional static result-source path after a callable return annotation.
    ///
    /// Delimiters remain with the declaration parser, so calls, indexing and multiple sources are rejected instead of
    /// being swallowed as a general expression.
    fn result_source(&mut self) -> Result<Option<Spanned<ResultSource>>, CompileError> {
        if !self.match_keyword(KeywordId::From) {
            return Ok(None);
        }
        let start = self.tokens[self.pos - 1].span.start;
        let binding_span = self.current_span();
        let binding = if self.match_keyword(KeywordId::SelfKw) {
            "self".to_string()
        } else {
            self.identifier()?
        };
        let mut fields = Vec::new();
        while self.match_punct(PunctuationId::Dot) {
            let span = self.current_span();
            fields.push(Spanned::new(self.identifier()?, span));
        }
        let end = self.tokens[self.pos - 1].span.end;
        Ok(Some(Spanned::new(
            ResultSource {
                binding: Spanned::new(binding, binding_span),
                fields,
            },
            Span::new(start, end),
        )))
    }

    /// Parse an RFC 046 computed property declaration in a member-bearing type body.
    fn property_decl(
        &mut self,
        decorators: Vec<Spanned<Decorator>>,
        allow_abstract: bool,
    ) -> Result<Spanned<PropertyDecl>, CompileError> {
        let start = self.current_span().start;
        if !decorators.is_empty() {
            return Err(errors::decorators_on_properties_not_supported(decorators[0].span));
        }

        let visibility = if self.match_keyword(KeywordId::Pub) {
            Visibility::Public
        } else {
            Visibility::Private
        };

        let modifier_start = self.current_span();
        let mut has_surface_modifier = false;
        while self
            .match_surface_keyword(KeywordSurfaceKind::DeclarationModifier)
            .is_some()
        {
            has_surface_modifier = true;
        }
        if has_surface_modifier {
            return Err(errors::property_modifiers_not_supported(modifier_start));
        }

        if !self.match_ident_text("property") {
            return Err(errors::expected_token_message(
                "Expected 'property'",
                &format!("{:?}", self.peek().kind),
                self.current_span(),
            ));
        }
        let name = self.identifier_or_from_keyword()?;
        if self.check_punct(PunctuationId::LParen) {
            return Err(errors::property_parameters_not_supported(self.current_span()));
        }
        self.expect_punct(PunctuationId::Arrow, "Expected '->' before property return type")?;
        let return_type = self.type_expr()?;
        let result_source = self.result_source()?;

        let body = if self.check(&TokenKind::Newline) {
            if !allow_abstract {
                return Err(errors::property_decl_expected_body(self.current_span()));
            }
            None
        } else if self.match_punct(PunctuationId::Colon) {
            if self.match_punct(PunctuationId::Ellipsis) {
                if !allow_abstract {
                    return Err(errors::property_decl_expected_body(self.current_span()));
                }
                None
            } else {
                self.expect(&TokenKind::Newline, "Expected newline after ':'")?;
                self.expect_suite_indent("Expected indented block")?;
                let body = self.block()?;
                self.expect(&TokenKind::Dedent, "Expected dedent after property body")?;
                Some(body)
            }
        } else {
            return Err(errors::property_decl_expected_body(self.current_span()));
        };

        let end = self.tokens[self.pos - 1].span.end;
        Ok(Spanned::new(
            PropertyDecl {
                visibility,
                name,
                return_type,
                result_source,
                body,
            },
            Span::new(start, end),
        ))
    }

    /// Parse a receiver and parameters.
    fn receiver_and_params(&mut self, is_classmethod: bool) -> Result<ParsedReceiverAndParams, CompileError> {
        self.skip_newlines();

        // Check for receiver
        let (receiver, receiver_binding) =
            if self.check_keyword(KeywordId::Mut) && self.peek_next().kind == TokenKind::Keyword(KeywordId::SelfKw) {
                self.advance();
                let span = self.current_span();
                self.expect(&TokenKind::Keyword(KeywordId::SelfKw), "Expected 'self' after 'mut'")?;
                self.skip_newlines();
                if self.check(&TokenKind::Punctuation(PunctuationId::Comma)) {
                    self.advance();
                    self.skip_newlines();
                }
                (
                    Some(Receiver::Mutable),
                    Some(Spanned::new(
                        incan_lang::lang::keywords::as_str(KeywordId::SelfKw).to_string(),
                        span,
                    )),
                )
            } else if self.check_keyword(KeywordId::SelfKw) {
                let span = self.current_span();
                self.advance();
                self.skip_newlines();
                if self.check(&TokenKind::Punctuation(PunctuationId::Comma)) {
                    self.advance();
                    self.skip_newlines();
                }
                (
                    Some(Receiver::Immutable),
                    Some(Spanned::new(
                        incan_lang::lang::keywords::as_str(KeywordId::SelfKw).to_string(),
                        span,
                    )),
                )
            } else if is_classmethod && self.peek_ident_text(incan_lang::lang::keywords::as_str(KeywordId::Cls)) {
                let span = self.current_span();
                self.advance();
                self.skip_newlines();
                if self.check(&TokenKind::Punctuation(PunctuationId::Comma)) {
                    self.advance();
                    self.skip_newlines();
                }
                (
                    None,
                    Some(Spanned::new(
                        incan_lang::lang::keywords::as_str(KeywordId::Cls).to_string(),
                        span,
                    )),
                )
            } else {
                (None, None)
            };

        let params = if !self.check(&TokenKind::Punctuation(PunctuationId::RParen)) {
            self.params()?
        } else {
            Vec::new()
        };

        Ok((receiver, receiver_binding, params))
    }

    /// Parse parameters.
    fn params(&mut self) -> Result<Vec<Spanned<Param>>, CompileError> {
        let mut params = Vec::new();
        let mut modes = ParameterModes::default();
        self.skip_newlines();
        while !self.check_punct(PunctuationId::RParen) {
            if !self.parameter_separator(&mut modes, params.len())? {
                let param = self.param()?;
                modes.note_parameter(param.node.kind, params.len() + 1);
                params.push(param);
            }
            self.skip_newlines();
            if !self.match_punct(PunctuationId::Comma) {
                break;
            }
            self.skip_newlines();
        }
        modes.validate()?;
        for (index, parameter) in params.iter_mut().enumerate() {
            parameter.node.kind = modes.kind(index, parameter.node.kind);
        }
        Ok(params)
    }

    /// Read a shared positional-only or keyword-only separator before parsing the next parameter.
    fn parameter_separator(&mut self, modes: &mut ParameterModes, count: usize) -> Result<bool, CompileError> {
        let span = self.current_span();
        if self.match_op(OperatorId::Slash) {
            if count == 0 || modes.positional_only_end.is_some() || modes.keyword_only_start.is_some() {
                return Err(CompileError::syntax(
                    "'/' must follow at least one positional parameter and precede the keyword-only group".to_owned(),
                    span,
                ));
            }
            modes.positional_only_end = Some(count);
            return Ok(true);
        }
        if self.check_op(OperatorId::Star)
            && matches!(
                self.peek_next().kind,
                TokenKind::Punctuation(PunctuationId::Comma | PunctuationId::RParen)
            )
        {
            if modes.keyword_only_start.is_some() {
                return Err(CompileError::syntax(
                    "A parameter list can have only one '*' separator".to_owned(),
                    span,
                ));
            }
            self.advance();
            modes.keyword_only_start = Some(count);
            modes.bare_star = Some(span);
            return Ok(true);
        }
        Ok(false)
    }

    /// Parse a parameter.
    fn param(&mut self) -> Result<Spanned<Param>, CompileError> {
        let start = self.current_span().start;
        let (is_mut, kind) = self.parameter_prefix();
        let name = self.identifier()?;
        self.expect(
            &TokenKind::Punctuation(PunctuationId::Colon),
            "Expected ':' after parameter name",
        )?;
        let ty = self.type_expr()?;
        let default = if self.match_token(&TokenKind::Operator(OperatorId::Eq)) {
            Some(self.expression()?)
        } else {
            None
        };
        let end = self.tokens[self.pos - 1].span.end;
        Ok(Spanned::new(
            Param {
                is_mut,
                kind,
                name,
                ty,
                default,
            },
            Span::new(start, end),
        ))
    }

    /// Parse the shared mutation and rest prefix of a declaration or signature parameter.
    fn parameter_prefix(&mut self) -> (bool, ParamKind) {
        let is_mut = self.match_keyword(KeywordId::Mut);
        let kind = if self.match_op(OperatorId::StarStar) {
            ParamKind::RestKeyword
        } else if self.match_op(OperatorId::Star) {
            ParamKind::RestPositional
        } else {
            ParamKind::Normal
        };
        (is_mut, kind)
    }
}
