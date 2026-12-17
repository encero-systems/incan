/// How the right side of a tuple statement may be spelled where it is parsed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TupleValueSpelling {
    /// Statement position: `a, b = b, a` reads the right side as the tuple `(b, a)`, like `a, b = (b, a)`.
    BareOrParenthesized,
    /// An item of a braced vocab body, where a comma separates items: the right side is one expression.
    SingleExpression,
}

/// Statement parsing methods.
///
/// This chunk parses statement forms (e.g. `if`, `while`, `for`, `return`, assignments) as well as indentation-based
/// blocks.
///
/// ## Notes
/// - Block parsing relies on `Indent` / `Dedent` layout tokens produced by the lexer.
impl<'a> Parser<'a> {
    // ========================================================================
    // Statements
    // ========================================================================

    /// Parse a statement block.
    ///
    /// A statement that fails to parse keeps its error and the block resumes at its next statement, so one bad
    /// statement does not end the enclosing function or class and turn its later members into top-level errors
    /// (#2949).
    fn block(&mut self) -> Result<Vec<Spanned<Statement>>, CompileError> {
        let mut stmts = Vec::new();
        let mut next_leading = self.consume_inter_statement_blank_prefix();
        while !self.check(&TokenKind::Dedent) && !self.is_at_end() {
            let mut stmt = match self.statement() {
                Ok(stmt) => stmt,
                Err(error) => {
                    self.errors.push(error);
                    self.skip_failed_statement();
                    next_leading = self.consume_inter_statement_blank_prefix();
                    continue;
                }
            };
            stmt.leading_blank_lines = next_leading;
            stmts.push(stmt);
            next_leading = self.consume_inter_statement_blank_prefix();
            if next_leading > 0 && self.check(&TokenKind::Dedent) && self.dedent_is_followed_by_outer_statement() {
                self.pending_dedent_blank_lines = self.pending_dedent_blank_lines.max(next_leading);
                next_leading = 0;
            }
        }
        Ok(stmts)
    }

    /// Skip the rest of a statement that failed to parse: its own line and any block nested under it, stopping before
    /// the `Dedent` that ends the enclosing block. Always consumes at least one token unless it stands on that
    /// `Dedent` or at the end.
    fn skip_failed_statement(&mut self) {
        let mut depth = 0usize;
        while !self.is_at_end() {
            let dedent = self.check(&TokenKind::Dedent);
            let indent = self.check(&TokenKind::Indent);
            let newline = self.check(&TokenKind::Newline);
            if dedent && depth == 0 {
                return;
            }
            self.advance();
            if dedent {
                depth -= 1;
                if depth == 0 {
                    return;
                }
            } else if indent {
                depth += 1;
            } else if newline && depth == 0 && !self.check(&TokenKind::Indent) {
                return;
            }
        }
    }

    /// Return whether the current `Dedent` leads back to an outer statement, not a declaration/member boundary.
    fn dedent_is_followed_by_outer_statement(&self) -> bool {
        let mut idx = self.pos;
        while matches!(self.tokens.get(idx).map(|token| &token.kind), Some(TokenKind::Dedent)) {
            idx += 1;
        }

        !matches!(
            self.tokens.get(idx).map(|token| &token.kind),
            None | Some(TokenKind::Eof)
                | Some(TokenKind::Keyword(
                    KeywordId::Async
                        | KeywordId::Class
                        | KeywordId::Const
                        | KeywordId::Def
                        | KeywordId::Enum
                        | KeywordId::From
                        | KeywordId::Import
                        | KeywordId::Model
                        | KeywordId::Newtype
                        | KeywordId::Pub
                        | KeywordId::Rust
                        | KeywordId::Static
                        | KeywordId::Trait
                        | KeywordId::Type
                ))
        )
    }

    /// Parse one statement: a statement that opens a suite, or a simple statement.
    fn statement(&mut self) -> Result<Spanned<Statement>, CompileError> {
        let start = self.current_span().start;

        // `return` and `assert` are read before vocab block keywords, so an imported vocab cannot claim them.
        let stmt = if self.check_keyword(KeywordId::Def) {
            self.forwarding_closure_statement()?
        } else if self.check_keyword(KeywordId::If) {
            self.if_stmt()?
        } else if self.check_keyword(KeywordId::With) {
            self.with_stmt()?
        } else if self.check_keyword(KeywordId::Loop) {
            self.loop_stmt()?
        } else if self.check_keyword(KeywordId::While) {
            self.while_stmt()?
        } else if self.check_keyword(KeywordId::For) {
            self.for_stmt()?
        } else if self.starts_unsafe_block() {
            self.unsafe_stmt()?
        } else if !self.check_keyword(KeywordId::Return)
            && !self.is_assert_statement_keyword()
            && let Some(vocab_block) = self.try_vocab_block_statement()?
        {
            vocab_block
        } else {
            self.simple_statement()?
        };

        let end = self.tokens[self.pos.saturating_sub(1)].span.end;
        Ok(Spanned::new(stmt, Span::new(start, end)))
    }

    /// Parse a single inline statement (for use in inline case arms).
    ///
    /// An inline arm holds exactly the statements a block holds that do not open a suite: both read them through
    /// [`Self::simple_statement`], so the set of inline statements has one definition.
    fn inline_statement(&mut self) -> Result<Spanned<Statement>, CompileError> {
        let start = self.current_span().start;
        let stmt = self.simple_statement()?;

        let end = self.tokens[self.pos.saturating_sub(1)].span.end;
        Ok(Spanned::new(stmt, Span::new(start, end)))
    }

    /// Parse a raw vocab block statement driven by imported keyword registrations.
    fn try_vocab_block_statement(&mut self) -> Result<Option<Statement>, CompileError> {
        let decorators = if self.check_punct(PunctuationId::At) {
            self.decorators()?
        } else {
            Vec::new()
        };

        self.try_vocab_block(decorators)
            .map(|block| block.map(Statement::VocabBlock))
    }
}

include!("stmts/vocab_blocks.rs");
include!("stmts/simple_statements.rs");
include!("stmts/assignments.rs");
