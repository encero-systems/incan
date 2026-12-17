/// Type-expression parsing methods.
///
/// This chunk parses syntactic type expressions (annotations), including:
/// - Simple names (`int`, `Foo`)
/// - Generic applications (`List[int]`, `Callable[(int) -> int]`)
/// - Constrained primitive types (`int[ge=0]`, `int[gt=0, lt=10]`)
/// - Tuple types (`(int, str)`)
/// - Function types (`(int, str) -> bool`)
/// - Type parameters with trait bounds (`[T with (Eq, Debug)]`)
///
/// ## Notes
/// - `Type` parsing is purely syntactic; semantic meaning is handled by later compiler phases.
impl<'a> Parser<'a> {
    // ========================================================================
    // Types
    // ========================================================================

    /// Parse optional type parameters: `[T, E]` or `[T with (Eq, Debug), E with Clone]`.
    ///
    /// RFC 023: Supports the `with` bound annotation syntax per the grammar:
    /// ```text
    /// type_param = IDENT [ "with" bounds ] ;
    /// bounds     = bound | "(" bound { "," bound } ")" ;
    /// bound      = IDENT [ "[" type_args "]" ] ;
    /// ```
    fn type_params(&mut self) -> Result<Vec<TypeParam>, CompileError> {
        self.type_parameter_list(false)
    }

    /// Parse a declaration header, permitting a suffix of implementation-chosen members on traits.
    fn type_parameter_list(&mut self, allow_inferred: bool) -> Result<Vec<TypeParam>, CompileError> {
        if self.match_token(&TokenKind::Punctuation(PunctuationId::LBracket)) {
            let mut params: Vec<TypeParam> = Vec::new();
            loop {
                let inferred = allow_inferred
                    && matches!(self.peek_next().kind, TokenKind::Ident(_))
                    && self.match_ident_text("infer");
                let name = self.identifier_spanned()?;
                if !inferred && params.last().is_some_and(|param| param.inferred) {
                    return Err(CompileError::syntax(
                        "Ordinary trait parameters must precede inferred members".to_owned(),
                        name.span,
                    ));
                }
                if inferred && params.iter().any(|param| param.name == name.node) {
                    return Err(CompileError::syntax(
                        format!("Inferred trait member `{}` is already declared", name.node),
                        name.span,
                    ));
                }
                let bounds = self.type_param_bounds()?;
                params.push(TypeParam {
                    name: name.node,
                    inferred,
                    bounds,
                    projected_bounds: Vec::new(),
                    span: name.span,
                });
                if !self.match_token(&TokenKind::Punctuation(PunctuationId::Comma)) {
                    break;
                }
                // Allow trailing comma before `]`
                if self.check(&TokenKind::Punctuation(PunctuationId::RBracket)) {
                    break;
                }
            }
            if self.match_ident_text("where") {
                self.projected_type_bounds(&mut params)?;
            }
            self.expect(
                &TokenKind::Punctuation(PunctuationId::RBracket),
                "Expected ']' after type parameters",
            )?;
            Ok(params)
        } else {
            Ok(Vec::new())
        }
    }

    /// Retain the projected bounds with their own binders. Trait and constructor resolution occurs after imports.
    fn projected_type_bounds(&mut self, params: &mut [TypeParam]) -> Result<(), CompileError> {
        loop {
            let target = self.type_expr()?;
            let arguments = match &target.node {
                Type::Generic(_, arguments) | Type::DottedGeneric(_, arguments) => arguments.as_slice(),
                _ => &[],
            };
            let binder = match arguments {
                [argument] => match &argument.node {
                    Type::Simple(name) => params.iter_mut().find(|parameter| parameter.name == *name),
                    _ => None,
                },
                _ => None,
            };
            let Some(binder) = binder else {
                return Err(CompileError::syntax(
                    "Expected a type operation on a parameter declared in this list".to_owned(),
                    target.span,
                ));
            };
            let bounds = self.type_param_bounds()?;
            if bounds.is_empty() {
                return Err(CompileError::syntax(
                    "Expected 'with' and a trait bound after the type operation".to_owned(),
                    self.current_span(),
                ));
            }
            binder
                .projected_bounds
                .push(crate::ast::ProjectedTypeBound { target, bounds });
            if !self.match_token(&TokenKind::Punctuation(PunctuationId::Comma))
                || self.check(&TokenKind::Punctuation(PunctuationId::RBracket))
            {
                return Ok(());
            }
        }
    }

    /// Parse optional `with` bounds on a type parameter.
    ///
    /// Returns an empty vec if no `with` keyword follows.
    fn type_param_bounds(&mut self) -> Result<Vec<TraitBound>, CompileError> {
        if !self.match_keyword(KeywordId::With) {
            return Ok(Vec::new());
        }

        // ---- Single bound (bare word) vs multiple bounds (parenthesized) ----
        if self.match_token(&TokenKind::Punctuation(PunctuationId::LParen)) {
            // Multiple bounds: `with (Eq, Debug, From[U])`
            let mut bounds = Vec::new();
            loop {
                bounds.push(self.trait_bound()?);
                if !self.match_token(&TokenKind::Punctuation(PunctuationId::Comma)) {
                    break;
                }
                // Allow trailing comma before `)`
                if self.check(&TokenKind::Punctuation(PunctuationId::RParen)) {
                    break;
                }
            }
            self.expect(
                &TokenKind::Punctuation(PunctuationId::RParen),
                "Expected ')' after trait bounds",
            )?;
            Ok(bounds)
        } else {
            // Single bound: `with Clone` or `with From[U]`
            Ok(vec![self.trait_bound()?])
        }
    }

    /// Parse a single trait bound: `Eq`, `From[U]`, or a module-qualified bound like `json.Serialize`.
    fn trait_bound(&mut self) -> Result<TraitBound, CompileError> {
        let start = self.current_span().start;
        let mut name = self.identifier_or_from_keyword()?;
        while self.match_token(&TokenKind::Punctuation(PunctuationId::Dot)) {
            let segment = self.identifier_or_from_keyword()?;
            name.push('.');
            name.push_str(&segment);
        }
        let name_span = Span::new(start, self.tokens[self.pos - 1].span.end);
        let type_args = if self.match_token(&TokenKind::Punctuation(PunctuationId::LBracket)) {
            let args = self.type_list()?;
            self.expect(
                &TokenKind::Punctuation(PunctuationId::RBracket),
                "Expected ']' after trait bound type arguments",
            )?;
            args
        } else {
            Vec::new()
        };
        let end = self.tokens[self.pos - 1].span.end;
        self.refuse_retired_callable_spelling(&name, &type_args, Span::new(start, end));
        Ok(TraitBound {
            name,
            name_span,
            type_args,
        })
    }

    /// Parse one trait bound and attach a span covering the full bound (RFC 042: supertraits on `trait` decls).
    fn trait_bound_spanned(&mut self) -> Result<Spanned<TraitBound>, CompileError> {
        let start = self.current_span().start;
        let bound = self.trait_bound()?;
        let end = self.tokens[self.pos - 1].span.end;
        Ok(Spanned::new(bound, Span::new(start, end)))
    }

    /// Parse declaration-level trait adoption lists after `with`.
    ///
    /// Bare lists keep the original compact form (`with A, B`). Parenthesized lists (`with (A, B,)`) provide the
    /// parseable multiline shape used by formatter output when a declaration header exceeds the target line length.
    fn trait_supertrait_list_spanned(&mut self) -> Result<Vec<Spanned<TraitBound>>, CompileError> {
        if self.match_token(&TokenKind::Punctuation(PunctuationId::LParen)) {
            let mut bounds = Vec::new();
            loop {
                bounds.push(self.trait_bound_spanned()?);
                if !self.match_token(&TokenKind::Punctuation(PunctuationId::Comma)) {
                    break;
                }
                if self.check(&TokenKind::Punctuation(PunctuationId::RParen)) {
                    break;
                }
            }
            self.expect(
                &TokenKind::Punctuation(PunctuationId::RParen),
                "Expected ')' after trait adoption list",
            )?;
            return Ok(bounds);
        }

        let mut bounds = vec![self.trait_bound_spanned()?];
        while self.match_token(&TokenKind::Punctuation(PunctuationId::Comma)) {
            bounds.push(self.trait_bound_spanned()?);
        }
        Ok(bounds)
    }

    /// Parse a type expression, including RFC 029 `A | B` union sugar.
    fn type_expr(&mut self) -> Result<Spanned<Type>, CompileError> {
        let first = self.type_atom()?;
        if !self.match_punct(PunctuationId::Pipe) {
            return Ok(first);
        }

        let start = first.span.start;
        let mut members = vec![first];
        loop {
            members.push(self.type_atom()?);
            if !self.match_punct(PunctuationId::Pipe) {
                break;
            }
        }
        let end = members.last().map(|member| member.span.end).unwrap_or(start);
        let mut flattened = Vec::new();
        for member in members {
            match member.node {
                Type::Generic(name, args) if name == "Union" => flattened.extend(args),
                other => flattened.push(Spanned::new(other, member.span)),
            }
        }

        Ok(Spanned::new(
            Type::Generic("Union".to_string(), flattened),
            Span::new(start, end),
        ))
    }

    /// Parse a single type atom before any outer union composition is applied.
    fn type_atom(&mut self) -> Result<Spanned<Type>, CompileError> {
        let start = self.current_span().start;

        if self.check_keyword(KeywordId::Async) && self.peek_next().kind.is_punctuation(PunctuationId::LParen) {
            self.advance();
            let signature = self.type_atom()?;
            if !matches!(signature.node, Type::Function(..)) {
                return Err(CompileError::syntax(
                    "Expected a function signature after 'async'".to_owned(),
                    Span::new(start, signature.span.end),
                ));
            }
            let span = Span::new(start, signature.span.end);
            return Ok(Spanned::new(Type::AsyncFunction(Box::new(signature)), span));
        }

        if self.match_op(OperatorId::Amp) {
            let mutable = self.match_keyword(KeywordId::Mut);
            let inner = self.type_atom()?;
            let end = inner.span.end;
            let ty = if mutable {
                Type::RefMut(Box::new(inner))
            } else {
                Type::Ref(Box::new(inner))
            };
            return Ok(Spanned::new(ty, Span::new(start, end)));
        }

        // Unit type
        if self.match_token(&TokenKind::Punctuation(PunctuationId::LParen)) {
            return self.parenthesized_type(start);
        }

        // Handle None as a type (alias for unit/void)
        if self.match_token(&TokenKind::Keyword(KeywordId::None)) {
            let end = self.tokens[self.pos - 1].span.end;
            return Ok(Spanned::new(Type::Simple("None".to_string()), Span::new(start, end)));
        }

        if let TokenKind::Int(value) = &self.peek().kind {
            let value = value.clone();
            self.advance();
            let end = self.tokens[self.pos - 1].span.end;
            return Ok(Spanned::new(Type::IntLiteral(value), Span::new(start, end)));
        }

        // Named type. Rust backing paths use `::` (`proto_mod::Binary`), while normal Incan
        // namespace types use `.` (`c.i32`). Preserve that distinction so formatters and
        // vocabulary desugarers never have to guess the source spelling.
        let name = self.identifier()?;

        // Check for Self type (refers to the implementing type in traits)
        if name == "Self" && !self.check(&TokenKind::Punctuation(PunctuationId::Dot)) {
            let end = self.tokens[self.pos - 1].span.end;
            return Ok(Spanned::new(Type::SelfType, Span::new(start, end)));
        }

        let mut path = vec![name];
        let mut dotted = false;
        loop {
            if self.match_punct(PunctuationId::ColonColon) {
                if dotted {
                    return Err(CompileError::syntax(
                        "Type paths cannot mix `.` namespace qualification with `::` Rust-path qualification"
                            .to_string(),
                        Span::new(start, self.current_span().start),
                    ));
                }
                path.push(self.identifier_or_any_keyword()?);
            } else if self.match_punct(PunctuationId::Dot) {
                dotted = true;
                path.push(self.identifier_or_any_keyword()?);
            } else {
                break;
            }
        }

        // Check for generic arguments (only on a simple name, not `a::B[T]` yet)
        if self.match_token(&TokenKind::Punctuation(PunctuationId::LBracket)) {
            if path.len() != 1 && !dotted {
                return Err(CompileError::syntax(
                    "Generics on qualified type paths (`a::B[T]`) are not supported yet; import the concrete type directly"
                        .to_string(),
                    Span::new(start, self.current_span().start),
                ));
            }
            let type_name = path[0].clone();
            if is_constrainable_primitive_type(&type_name) && !dotted {
                let constraints = self.constrained_primitive_type_constraints()?;
                self.expect(
                    &TokenKind::Punctuation(PunctuationId::RBracket),
                    "Expected ']' after constrained primitive type constraints",
                )?;
                let end = self.tokens[self.pos - 1].span.end;
                if self.check(&TokenKind::Punctuation(PunctuationId::LBracket)) {
                    return Err(CompileError::syntax(
                        "Only one constraint block is allowed on a primitive type".to_string(),
                        self.current_span(),
                    ));
                }
                return Ok(Spanned::new(
                    Type::ConstrainedPrimitive(type_name, constraints),
                    Span::new(start, end),
                ));
            }
            let args = self.type_list()?;
            self.expect(
                &TokenKind::Punctuation(PunctuationId::RBracket),
                "Expected ']' after type arguments",
            )?;
            let end = self.tokens[self.pos - 1].span.end;
            if let Some(name) = path.last() {
                self.refuse_retired_callable_spelling(name, &args, Span::new(start, end));
            }
            if dotted {
                Ok(Spanned::new(Type::DottedGeneric(path, args), Span::new(start, end)))
            } else {
                Ok(Spanned::new(Type::Generic(type_name, args), Span::new(start, end)))
            }
        } else if path.len() == 1 {
            let end = self.tokens[self.pos - 1].span.end;
            self.refuse_retired_callable_spelling(&path[0], &[], Span::new(start, end));
            Ok(Spanned::new(Type::Simple(path[0].clone()), Span::new(start, end)))
        } else if dotted {
            let end = self.tokens[self.pos - 1].span.end;
            if let Some(name) = path.last() {
                self.refuse_retired_callable_spelling(name, &[], Span::new(start, end));
            }
            Ok(Spanned::new(Type::Dotted(path), Span::new(start, end)))
        } else {
            let end = self.tokens[self.pos - 1].span.end;
            Ok(Spanned::new(Type::Qualified(path), Span::new(start, end)))
        }
    }

    /// Parse a unit, grouped, tuple or function type after its opening parenthesis was consumed.
    ///
    /// Parameter syntax is retained until an arrow selects a function type; grouped and tuple types refuse it.
    fn parenthesized_type(&mut self, start: usize) -> Result<Spanned<Type>, CompileError> {
        let mut entries = Vec::new();
        let mut modes = ParameterModes::default();
        let mut had_comma = false;
        let mut separator_span = None;
        self.skip_newlines();
        while !self.check_punct(PunctuationId::RParen) {
            let span = self.current_span();
            if self.parameter_separator(&mut modes, entries.len())? {
                separator_span.get_or_insert(span);
            } else {
                let entry = self.parenthesized_type_entry()?;
                if let Type::SignatureParameter(parameter) = &entry.node {
                    modes.note_parameter(parameter.kind, entries.len() + 1);
                } else if modes.keyword_only_start.is_some() {
                    return Err(CompileError::syntax(
                        "A keyword-only parameter must have a name".to_owned(),
                        entry.span,
                    ));
                }
                entries.push(entry);
            }
            self.skip_newlines();
            if !self.match_punct(PunctuationId::Comma) {
                break;
            }
            had_comma = true;
            self.skip_newlines();
        }
        let close_end = self
            .expect(&TokenKind::Punctuation(PunctuationId::RParen), "Expected ')'")?
            .span
            .end;
        if self.match_punct(PunctuationId::Arrow) {
            modes.validate()?;
            for (index, entry) in entries.iter_mut().enumerate() {
                if let Type::SignatureParameter(parameter) = &mut entry.node {
                    parameter.kind = modes.kind(index, parameter.kind);
                }
            }
            let ret = self.type_expr()?;
            let end = ret.span.end;
            return Ok(Spanned::new(
                Type::Function(entries, Box::new(ret)),
                Span::new(start, end),
            ));
        }
        if let Some(span) = separator_span {
            return Err(CompileError::syntax(
                "Parameter separators belong in a function signature followed by '->'".to_owned(),
                span,
            ));
        }
        Self::refuse_signature_parameters_outside_arrow(&entries)?;
        let span = Span::new(start, close_end);
        if had_comma {
            Ok(Spanned::new(Type::Tuple(entries), span))
        } else {
            Ok(entries.pop().unwrap_or_else(|| Spanned::new(Type::Unit, span)))
        }
    }

    /// Read one possible signature parameter, preserving declaration-style names and rest kinds.
    ///
    /// Only the arrow after the list determines whether parameter syntax was permitted.
    fn parenthesized_type_entry(&mut self) -> Result<Spanned<Type>, CompileError> {
        let start = self.current_span().start;
        let (is_mut, kind) = self.parameter_prefix();
        if kind != ParamKind::Normal || self.peek_next().kind.is_punctuation(PunctuationId::Colon) {
            let name = self.identifier()?;
            self.expect(
                &TokenKind::Punctuation(PunctuationId::Colon),
                "Expected ':' after parameter name",
            )?;
            let ty = self.type_expr()?;
            let omittable = self.match_op(OperatorId::Eq);
            if omittable {
                self.expect(
                    &TokenKind::Punctuation(PunctuationId::Ellipsis),
                    "Use '...' to mark an omittable parameter in a function signature",
                )?;
            }
            let span = Span::new(start, self.tokens[self.pos - 1].span.end);
            return Ok(Spanned::new(
                Type::SignatureParameter(Box::new(SignatureParameter {
                    name,
                    ty,
                    kind,
                    is_mut,
                    omittable,
                })),
                span,
            ));
        }
        if !is_mut {
            return self.type_expr();
        }
        let inner = self.type_expr()?;
        let end = inner.span.end;
        Ok(Spanned::new(Type::MutParam(Box::new(inner)), Span::new(start, end)))
    }

    /// Refuse named and marked parameters when the parenthesized list has no signature arrow.
    fn refuse_signature_parameters_outside_arrow(entries: &[Spanned<Type>]) -> Result<(), CompileError> {
        if let Some(named) = entries
            .iter()
            .find(|entry| matches!(entry.node, Type::SignatureParameter(_)))
        {
            return Err(CompileError::syntax(
                "A named parameter belongs in a function signature followed by '->'".to_owned(),
                named.span,
            ));
        }
        match entries.iter().find(|entry| matches!(entry.node, Type::MutParam(_))) {
            Some(marked) => Err(CompileError::syntax(
                "`mut` marks a parameter of a callable type, as in `(mut Counter, int) -> int`; a tuple or a \
                 parenthesized type cannot carry it"
                    .to_string(),
                marked.span,
            )),
            None => Ok(()),
        }
    }

    /// Report retired trait names consistently in annotations, adoptions, bounds and imports.
    fn refuse_retired_callable_spelling(&mut self, spelling: &str, args: &[Spanned<Type>], span: Span) {
        let name = spelling.rsplit('.').next().unwrap_or(spelling);
        if let Some(arity) = incan_lang::lang::callables::retired_arity(name) {
            self.errors
                .push(errors::removed_callable_trait(name, arity, args, span));
        }
    }

    /// Parse the comma-separated contents of an RFC 017 constrained primitive bracket block.
    ///
    /// This syntax slice accepts only literal integer values so the AST carries a structured constraint shape without
    /// pulling const-name resolution or arbitrary expression parsing into the syntax layer.
    fn constrained_primitive_type_constraints(&mut self) -> Result<Vec<Spanned<TypeConstraint>>, CompileError> {
        let mut constraints = Vec::new();
        let mut seen = std::collections::HashSet::new();
        if self.check(&TokenKind::Punctuation(PunctuationId::RBracket)) {
            return Err(CompileError::syntax(
                "Constrained primitive type requires at least one constraint".to_string(),
                self.current_span(),
            ));
        }

        loop {
            let constraint = self.constrained_primitive_type_constraint()?;
            if !seen.insert(constraint.node.key) {
                return Err(CompileError::syntax(
                    format!("Duplicate constrained primitive key `{}`", constraint.node.key),
                    constraint.span,
                ));
            }
            constraints.push(constraint);
            if !self.match_token(&TokenKind::Punctuation(PunctuationId::Comma)) {
                break;
            }
            if self.check(&TokenKind::Punctuation(PunctuationId::RBracket)) {
                break;
            }
        }
        Ok(constraints)
    }

    /// Parse one `key=value` entry inside a constrained primitive type bracket block.
    fn constrained_primitive_type_constraint(&mut self) -> Result<Spanned<TypeConstraint>, CompileError> {
        let start = self.current_span().start;
        let key_name = self.identifier()?;
        let Some(key) = TypeConstraintKey::parse_spelling(&key_name) else {
            return Err(CompileError::syntax(
                format!("Unsupported constrained primitive key `{key_name}`; expected one of ge, gt, le, lt"),
                Span::new(start, self.tokens[self.pos - 1].span.end),
            ));
        };
        self.expect_op(OperatorId::Eq, "Expected '=' after constrained primitive key")?;
        let value = self.constrained_primitive_integer_literal()?;
        let end = self.tokens[self.pos - 1].span.end;
        Ok(Spanned::new(TypeConstraint { key, value }, Span::new(start, end)))
    }

    /// Parse a signed integer literal for this slice's constrained primitive syntax.
    fn constrained_primitive_integer_literal(&mut self) -> Result<IntLiteral, CompileError> {
        let negative = self.match_token(&TokenKind::Operator(OperatorId::Minus));
        let TokenKind::Int(value) = &self.peek().kind else {
            return Err(CompileError::syntax(
                "Expected integer literal constraint value".to_string(),
                self.current_span(),
            ));
        };
        let mut value = value.clone();
        self.advance();
        if negative {
            let Some(negated) = value.value.checked_neg() else {
                return Err(CompileError::syntax(
                    format!("Invalid integer literal constraint value `-{}`", value.repr),
                    self.tokens[self.pos - 1].span,
                ));
            };
            value.value = negated;
            value.repr = format!("-{}", value.repr);
        }
        Ok(value)
    }

    fn type_list(&mut self) -> Result<Vec<Spanned<Type>>, CompileError> {
        let mut types = Vec::new();
        if !self.check(&TokenKind::Punctuation(PunctuationId::RBracket))
            && !self.check(&TokenKind::Punctuation(PunctuationId::RParen))
        {
            loop {
                types.push(self.type_expr()?);
                if !self.match_token(&TokenKind::Punctuation(PunctuationId::Comma)) {
                    break;
                }
            }
        }
        Ok(types)
    }
}

/// Return whether a primitive type name owns RFC 017 constraint bracket syntax in this parser slice.
fn is_constrainable_primitive_type(name: &str) -> bool {
    matches!(name, "int" | "float")
}
