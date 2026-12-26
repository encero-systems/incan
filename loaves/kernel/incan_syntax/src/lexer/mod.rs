//! Lexer for the Incan programming language
//!
//! Handles tokenization including:
//! - Keywords (def, async, await, class, model, trait, etc.)
//! - Identifiers and literals (int, float, string, f-string)
//! - Operators and punctuation (::, =>, ?, etc.)
//! - Indentation-based blocks (INDENT/DEDENT tokens)
//!
//! ## Module Structure
//!
//! - `tokens` - Token types (TokenKind, Token, FStringPart)
//! - `strings` - String/f-string/byte-string scanning
//! - `numbers` - Numeric literal scanning
//! - `indent` - INDENT/DEDENT handling

mod indent;
mod numbers;
mod strings;
pub mod tokens;

pub use tokens::{FStringPart, Token, TokenKind, keyword_id};

use crate::ast::Span;
use crate::diagnostics::{CompileError, errors};
use crate::source_security::bidirectional_control_name;
use incan_lang::lang::operators::OperatorId;
use incan_lang::lang::punctuation::PunctuationId;

// ============================================================================
// LEXER STATE
// ----------------------------------------------------------------------------
// Lexer state diagram (simplfied):
//
// [Start of line] → count spaces → [Inside code]
//                                       ↓
//                                      see '(' → [bracket_depth++]
//                                       ↓
//                                      see '\n' → skip (inside brackets)
//                                       ↓
//                                      see ')' → [bracket_depth--]
// ============================================================================

/// Lexer for Incan source code.
///
/// Converts source text into a stream of tokens, handling:
/// - Keywords and identifiers
/// - Numeric and string literals (including f-strings and byte strings)
/// - Operators and punctuation
/// - Python-style indentation (INDENT/DEDENT tokens)
/// - Implicit line continuation inside brackets
pub struct Lexer<'a> {
    source: &'a str,
    chars: std::iter::Peekable<std::str::CharIndices<'a>>,
    current_pos: usize,
    indent_stack: Vec<usize>,
    pending_dedents: usize,
    at_line_start: bool,
    /// Bracket depth for implicit line continuation (parens, brackets, braces)
    bracket_depth: usize,
    tokens: Vec<Token>,
    errors: Vec<CompileError>,
    trivia: Option<Vec<Span>>,
    /// Where the first line starts: after a UTF-8 byte-order mark at offset 0, else 0.
    first_line: usize,
    /// Whether a carriage return that ends no line was reported since the last line feed.
    stray_carriage_return: bool,
}

impl<'a> Lexer<'a> {
    /// Create a new lexer for the given source code. One byte-order mark at the start of `source` is skipped; spans
    /// stay offsets into `source` as given.
    pub fn new(source: &'a str) -> Self {
        let mut chars = source.char_indices().peekable();
        let first_line = incan_semantics_core::native_positions::first_line_start(source);
        if first_line > 0 {
            chars.next();
        }
        Self {
            source,
            chars,
            current_pos: first_line,
            indent_stack: vec![0],
            pending_dedents: 0,
            at_line_start: true,
            bracket_depth: 0,
            tokens: Vec::new(),
            errors: Vec::new(),
            trivia: None,
            first_line,
            stray_carriage_return: false,
        }
    }

    /// Tokenize the entire source code.
    ///
    /// Returns a vector of tokens on success, or a vector of errors on failure. The token stream always ends with an
    /// `Eof` token.
    pub fn tokenize(self) -> Result<Vec<Token>, Vec<CompileError>> {
        let (tokens, errors) = self.tokenize_tolerant();
        if errors.is_empty() { Ok(tokens) } else { Err(errors) }
    }

    /// Tokenize the whole source, returning the produced tokens even when lexical errors occurred.
    ///
    /// [`Lexer::tokenize`] discards the token stream entirely on any error, which is the right contract for
    /// ordinary compilation (a lex error means the file cannot proceed). RFC 081 (`#1023`) embedded fragments break
    /// that assumption: a claimed submode's raw content (`;` in a style declaration, `` ` ``/`$` in a template
    /// string, `!`/bare punctuation in markup text) is not meant to be tokenized as ordinary Incan at all, so the
    /// *whole-file* upfront lex pass this compiler still runs before any parser/descriptor state exists (see
    /// `parser::Parser::source`'s rustdoc) may collect spurious "unexpected character" errors purely from bytes
    /// that a claimed embedded fragment will re-tokenize itself, directly from the raw source slice.
    ///
    /// Crucially, indentation (`Indent`/`Dedent`) tracking is column/whitespace-based and unaffected by unknown
    /// characters mid-line, so the returned token stream still has *fully correct* suite boundaries even when it
    /// has gaps where an unrecognized character produced no token. That is exactly what the embedded-fragment
    /// mechanism needs: real `Indent`/`Dedent` spans to locate a fragment's raw byte range, and nothing else from
    /// the interior of a claimed fragment's tokens.
    ///
    /// Callers that do not need embedded-fragment support should keep using [`Lexer::tokenize`]/[`lex`]: this
    /// tolerant variant intentionally discards diagnostic information a caller must not silently drop for ordinary
    /// Incan source.
    pub(crate) fn tokenize_tolerant(self) -> (Vec<Token>, Vec<CompileError>) {
        let (tokens, errors, _) = self.finish();
        (tokens, errors)
    }

    /// Drive the same lexer for parser tokens, diagnostics, and requested trivia.
    fn finish(mut self) -> (Vec<Token>, Vec<CompileError>, Option<Vec<Span>>) {
        while !self.is_at_end() {
            self.scan_token();
        }

        // Emit remaining dedents at EOF
        while self.indent_stack.len() > 1 {
            self.indent_stack.pop();
            self.tokens.push(Token::new(
                TokenKind::Dedent,
                Span::new(self.current_pos, self.current_pos),
            ));
        }

        self.tokens.push(Token::new(
            TokenKind::Eof,
            Span::new(self.current_pos, self.current_pos),
        ));

        (self.tokens, self.errors, self.trivia)
    }

    // ========================================================================
    // Core character handling
    // ========================================================================

    fn is_at_end(&mut self) -> bool {
        self.chars.peek().is_none()
    }

    fn peek(&mut self) -> Option<char> {
        self.chars.peek().map(|(_, c)| *c)
    }

    fn peek_next(&self) -> Option<char> {
        let mut iter = self.source[self.current_pos..].char_indices();
        iter.next(); // skip current
        iter.next().map(|(_, c)| c)
    }

    /// Takes the next character and moves the position past it.
    fn advance(&mut self) -> Option<char> {
        if let Some((pos, c)) = self.chars.next() {
            self.current_pos = pos + c.len_utf8();
            if c == '\n' {
                self.stray_carriage_return = false;
            }
            Some(c)
        } else {
            None
        }
    }

    // ========================================================================
    // Main scanning dispatch
    // ========================================================================

    /// Scan the next logical token from the source stream.
    fn scan_token(&mut self) {
        // Handle pending dedents first
        if self.pending_dedents > 0 {
            self.pending_dedents -= 1;
            self.tokens.push(Token::new(
                TokenKind::Dedent,
                Span::new(self.current_pos, self.current_pos),
            ));
            return;
        }

        // Handle indentation at line start
        if self.at_line_start {
            self.handle_indentation();
            return;
        }

        // Skip whitespace (but not newlines)
        while let Some(c) = self.peek() {
            if c == ' ' || c == '\t' {
                self.advance();
            } else {
                break;
            }
        }

        let start = self.current_pos;

        let Some(c) = self.advance() else {
            return;
        };

        if self.scan_operator(c, start) {
            return;
        }

        match c {
            // Comments
            '#' => {
                self.scan_comment();
                if self.trivia.is_some() {
                    let line = self.source[..start]
                        .rfind('\n')
                        .map_or(self.first_line, |offset| offset + 1);
                    let prefix = self.source[line..start].trim_end_matches([' ', '\t']);
                    let end = if prefix.is_empty() && self.peek() == Some('\n') {
                        self.current_pos + 1
                    } else {
                        self.current_pos
                    };
                    self.retain_trivia(line + prefix.len(), end);
                }
            }

            // Newlines
            '\n' => {
                // Implicit line continuation: skip newlines inside brackets
                if self.bracket_depth > 0 {
                    if self.trivia.is_some() {
                        let line = self.source[..start]
                            .rfind('\n')
                            .map_or(self.first_line, |offset| offset + 1);
                        if self.source[line..start].trim_matches([' ', '\t', '\r']).is_empty() {
                            self.retain_trivia(line, self.current_pos);
                        }
                    }
                    // Inside brackets - don't emit newline, don't trigger indentation
                    return;
                }
                // Skip blank lines (don't emit newline if we're already at line start)
                if !self.at_line_start {
                    self.tokens
                        .push(Token::new(TokenKind::Newline, Span::new(start, self.current_pos)));
                }
                self.at_line_start = true;
            }

            // A carriage return before a line feed belongs to the line break
            '\r' => self.refuse_stray_carriage_return(start),

            // Strings
            '"' => self.scan_string(start, '"'),
            '\'' => self.scan_string(start, '\''),

            // f-strings
            'f' if self.peek() == Some('"') || self.peek() == Some('\'') => {
                if let Some(quote) = self.advance() {
                    self.scan_fstring(start, quote);
                }
            }

            // b-strings (byte strings)
            'b' if self.peek() == Some('"') || self.peek() == Some('\'') => {
                if let Some(quote) = self.advance() {
                    self.scan_byte_string(start, quote);
                }
            }

            // Numbers
            '0'..='9' => self.scan_number(start),

            // Identifiers and keywords
            _ if is_ident_start(c) => self.scan_identifier(start, c),

            _ if bidirectional_control_name(c).is_some() => {
                self.errors.push(errors::bidirectional_control_in_source(
                    c,
                    errors::BidirectionalControlContext::Code,
                    Span::new(start, self.current_pos),
                ));
            }

            _ if c.is_control() => {
                self.errors
                    .push(errors::control_character_in_code(c, Span::new(start, self.current_pos)));
            }

            _ => {
                self.errors
                    .push(errors::unexpected_character(c, Span::new(start, self.current_pos)));
            }
        }
    }

    /// Record the full byte extent that the native projection may delete.
    fn retain_trivia(&mut self, start: usize, end: usize) {
        if let Some(trivia) = &mut self.trivia
            && start < end
        {
            trivia.push(Span::new(start, end));
        }
    }

    /// Consume one line comment while retaining source-security diagnostics for raw directional controls.
    fn scan_comment(&mut self) {
        while let Some(character) = self.peek() {
            if character == '\n' {
                break;
            }
            if bidirectional_control_name(character).is_some() {
                self.errors.push(errors::bidirectional_control_in_source(
                    character,
                    errors::BidirectionalControlContext::Comment,
                    Span::new(self.current_pos, self.current_pos + character.len_utf8()),
                ));
            }
            let at = self.current_pos;
            self.advance();
            if character == '\r' {
                self.refuse_stray_carriage_return(at);
            }
        }
    }

    /// Refuse the carriage return at `start`, just consumed, when text follows it on what is one line to this lexer.
    /// Editors show that text on a line of its own, so code after a comment would look compiled and be dropped. One
    /// before a line feed, or at the end of the file, ends a line for both. Only the first one between two line feeds
    /// is reported, so a file with no other line breaks gives one error.
    fn refuse_stray_carriage_return(&mut self, start: usize) {
        if self.stray_carriage_return || matches!(self.peek(), None | Some('\r' | '\n')) {
            return;
        }
        self.stray_carriage_return = true;
        self.errors
            .push(errors::stray_carriage_return(Span::new(start, start + 1)));
    }

    /// Scan an operator or punctuation after its first character was consumed; leave other characters untouched.
    fn scan_operator(&mut self, character: char, start: usize) -> bool {
        match character {
            '+' => self.operator(start, OperatorId::Plus, &[('=', OperatorId::PlusEq)]),
            '-' => {
                if self.match_char('>') {
                    self.add_punct(PunctuationId::Arrow, start);
                } else if self.match_char('=') {
                    self.add_op(OperatorId::MinusEq, start);
                } else {
                    self.add_op(OperatorId::Minus, start);
                }
            }
            '*' => self.operator(
                start,
                OperatorId::Star,
                &[('*', OperatorId::StarStar), ('=', OperatorId::StarEq)],
            ),
            '/' => self.scan_slash(start),
            '%' => self.operator(start, OperatorId::Percent, &[('=', OperatorId::PercentEq)]),
            '?' => self.add_punct(PunctuationId::Question, start),
            '@' => {
                if self.match_char('=') {
                    self.add_op(OperatorId::MatMulEq, start);
                } else {
                    self.add_punct(PunctuationId::At, start);
                }
            }
            '&' => self.operator(start, OperatorId::Amp, &[('=', OperatorId::AmpEq)]),
            '|' => self.scan_pipe(start),
            '^' => self.operator(start, OperatorId::Caret, &[('=', OperatorId::CaretEq)]),
            '~' => self.add_op(OperatorId::Tilde, start),
            ',' => self.add_punct(PunctuationId::Comma, start),
            '(' => self.open_bracket(PunctuationId::LParen, start),
            ')' => self.close_bracket(PunctuationId::RParen, start),
            '[' => self.open_bracket(PunctuationId::LBracket, start),
            ']' => self.close_bracket(PunctuationId::RBracket, start),
            '{' => self.open_bracket(PunctuationId::LBrace, start),
            '}' => self.close_bracket(PunctuationId::RBrace, start),
            ':' => {
                if self.match_char(':') {
                    self.add_punct(PunctuationId::ColonColon, start);
                } else {
                    self.add_punct(PunctuationId::Colon, start);
                }
            }
            '=' => {
                if self.match_char('=') {
                    self.add_op(OperatorId::EqEq, start);
                } else if self.match_char('>') {
                    self.add_punct(PunctuationId::FatArrow, start);
                } else {
                    self.add_op(OperatorId::Eq, start);
                }
            }
            '!' => {
                if self.match_char('=') {
                    self.add_op(OperatorId::NotEq, start);
                } else {
                    self.errors
                        .push(errors::unexpected_bang(Span::new(start, self.current_pos)));
                }
            }
            '<' => self.scan_less(start),
            '>' => self.scan_greater(start),
            '.' => {
                if self.match_char('.') {
                    if self.match_char('.') {
                        self.add_punct(PunctuationId::Ellipsis, start);
                    } else if self.match_char('=') {
                        self.add_op(OperatorId::DotDotEq, start);
                    } else {
                        self.add_op(OperatorId::DotDot, start);
                    }
                } else {
                    self.add_punct(PunctuationId::Dot, start);
                }
            }

            _ => return false,
        }
        true
    }

    // ========================================================================
    // Operator helpers
    // ========================================================================

    fn match_char(&mut self, expected: char) -> bool {
        if self.peek() == Some(expected) {
            self.advance();
            true
        } else {
            false
        }
    }

    fn add_token(&mut self, kind: TokenKind, start: usize) {
        self.tokens.push(Token::new(kind, Span::new(start, self.current_pos)));
    }

    fn add_op(&mut self, id: OperatorId, start: usize) {
        self.add_token(TokenKind::Operator(id), start);
    }

    fn add_punct(&mut self, id: PunctuationId, start: usize) {
        self.add_token(TokenKind::Punctuation(id), start);
    }

    /// Try to match compound operator, fallback to simple.
    fn operator(&mut self, start: usize, simple: OperatorId, compounds: &[(char, OperatorId)]) {
        for (c, id) in compounds {
            if self.match_char(*c) {
                self.add_op(*id, start);
                return;
            }
        }
        self.add_op(simple, start);
    }

    /// Scan slash operators: `/`, `/=`, `//`, `//=`.
    fn scan_slash(&mut self, start: usize) {
        if self.match_char('/') {
            // `//` or `//=`
            if self.match_char('=') {
                self.add_op(OperatorId::SlashSlashEq, start);
            } else {
                self.add_op(OperatorId::SlashSlash, start);
            }
        } else if self.match_char('=') {
            // `/=`
            self.add_op(OperatorId::SlashEq, start);
        } else {
            // `/`
            self.add_op(OperatorId::Slash, start);
        }
    }

    /// Scan pipe operators and punctuation: `|`, `|=`, `|>`.
    fn scan_pipe(&mut self, start: usize) {
        if self.match_char('>') {
            self.add_op(OperatorId::PipeForward, start);
        } else if self.match_char('=') {
            self.add_op(OperatorId::PipeEq, start);
        } else {
            self.add_punct(PunctuationId::Pipe, start);
        }
    }

    /// Scan less-than family operators: `<`, `<=`, `<<`, `<<=`, `<|`.
    fn scan_less(&mut self, start: usize) {
        if self.match_char('<') {
            if self.match_char('=') {
                self.add_op(OperatorId::ShlEq, start);
            } else {
                self.add_op(OperatorId::Shl, start);
            }
        } else if self.match_char('|') {
            self.add_op(OperatorId::PipeBackward, start);
        } else if self.match_char('=') {
            self.add_op(OperatorId::LtEq, start);
        } else {
            self.add_op(OperatorId::Lt, start);
        }
    }

    /// Scan greater-than family operators: `>`, `>=`, `>>`, `>>=`.
    fn scan_greater(&mut self, start: usize) {
        if self.match_char('>') {
            if self.match_char('=') {
                self.add_op(OperatorId::ShrEq, start);
            } else {
                self.add_op(OperatorId::Shr, start);
            }
        } else if self.match_char('=') {
            self.add_op(OperatorId::GtEq, start);
        } else {
            self.add_op(OperatorId::Gt, start);
        }
    }

    /// Emit a bracket token and track bracket depth.
    fn open_bracket(&mut self, kind: PunctuationId, start: usize) {
        self.bracket_depth += 1;
        self.add_punct(kind, start);
    }

    /// Emit a closing bracket token and decrement bracket depth. Produces an error if there's no matching opening
    /// bracket.
    fn close_bracket(&mut self, kind: PunctuationId, start: usize) {
        if self.bracket_depth == 0 {
            self.errors
                .push(errors::unmatched_closing_bracket(Span::new(start, self.current_pos)));
        } else {
            self.bracket_depth -= 1;
        }
        self.add_punct(kind, start);
    }

    // ========================================================================
    // Identifier scanning
    // ========================================================================

    fn scan_identifier(&mut self, start: usize, _first: char) {
        while let Some(c) = self.peek() {
            if is_ident_continue(c) {
                self.advance();
            } else {
                break;
            }
        }

        let spelling = &self.source[start..self.current_pos];

        // Look up identifier spelling in the reserved-word registry (no allocation for keywords).
        if let Some(id) = keyword_id(spelling) {
            self.add_token(TokenKind::Keyword(id), start);
        } else {
            self.add_token(TokenKind::Ident(spelling.to_string()), start);
        }
    }
}

// ============================================================================
// Helper functions
// ============================================================================

/// Check if a character can start an identifier (ASCII-only).
fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

/// Check if a character can continue an identifier (ASCII-only).
fn is_ident_continue(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Convenience function to lex a source string.
///
/// This is a shorthand for `Lexer::new(source).tokenize()`.
#[tracing::instrument(skip_all, fields(source_len = source.len()))]
pub fn lex(source: &str) -> Result<Vec<Token>, Vec<CompileError>> {
    Lexer::new(source).tokenize()
}

/// Lex `source`, returning the full token stream even if lexical errors occurred elsewhere in the file.
///
/// This exists for RFC 081 (`#1023`) descriptor-gated embedded fragments: see [`Lexer::tokenize_tolerant`] for why a
/// caller that wants embedded-fragment support (via `parser::parse_with_source`) needs a token stream that survives
/// interior "unexpected character" errors from a claimed fragment's raw content, rather than [`lex`]'s all-or-nothing
/// contract. `Indent`/`Dedent` boundaries remain correct even where other tokens are missing.
///
/// Prefer [`lex`] for ordinary compilation: this variant intentionally discards diagnostic information a caller
/// must not silently drop for source that has no embedded-fragment descriptors active.
#[tracing::instrument(skip_all, fields(source_len = source.len()))]
pub fn lex_tolerant(source: &str) -> (Vec<Token>, Vec<CompileError>) {
    Lexer::new(source).tokenize_tolerant()
}

/// Lex once for the contextual parser and retain comments and blank lines outside literal tokens.
#[tracing::instrument(skip_all, fields(source_len = source.len()))]
pub fn lex_with_trivia(source: &str, trivia: &mut Vec<Span>) -> (Vec<Token>, Vec<CompileError>) {
    let mut lexer = Lexer::new(source);
    lexer.trivia = Some(std::mem::take(trivia));
    let (tokens, errors, retained) = lexer.finish();
    *trivia = retained.unwrap_or_default();
    (tokens, errors)
}

// ============================================================================
// TESTS
// ============================================================================

#[cfg(test)]
mod tests {
    use super::{CompileError, FStringPart, PunctuationId, Token, TokenKind, lex};
    use crate::test_rows::{SourceRow, run_source_rows};
    use incan_lang::lang::keywords::KeywordId;
    use incan_lang::lang::operators::OperatorId;

    fn lex_ok(source: &str) -> Result<Vec<Token>, String> {
        match lex(source) {
            Ok(tokens) => Ok(tokens),
            Err(errs) => Err(format!("lex failed for {:?}: {:?}", source, errs)),
        }
    }

    fn lex_err(source: &str) -> Result<Vec<CompileError>, String> {
        match lex(source) {
            Ok(tokens) => Err(format!("expected lex error for {:?}, got tokens: {:?}", source, tokens)),
            Err(errs) => Ok(errs),
        }
    }

    /// A UTF-8 byte-order mark at the start of a file is not part of the program, and every span still counts from
    /// the first byte of the file. A mark anywhere else stays an unexpected character.
    #[test]
    fn a_leading_byte_order_mark_is_skipped_and_spans_keep_file_offsets() -> Result<(), String> {
        let marked = lex_ok("\u{FEFF}answer = 1\n")?;
        let plain = lex_ok("answer = 1\n")?;
        let kinds = |tokens: &[Token]| tokens.iter().map(|token| token.kind.clone()).collect::<Vec<_>>();
        assert_eq!(kinds(&marked), kinds(&plain));
        assert_eq!(marked[0].span.start, 3);
        assert_eq!(marked[0].span.end, 9);
        assert!(lex_err("answer = 1\n\u{FEFF}other = 2\n").is_ok());
        Ok(())
    }

    /// CRLF line breaks give the tokens LF ones give: at the end of code, a comment, a blank line, an indented line and
    /// the file, inside brackets, and after a backslash in a byte string. Positions stay on the same line and column.
    #[test]
    fn crlf_line_breaks_give_the_same_tokens_as_lf() -> Result<(), String> {
        let lf = "# note\ndef f() -> bytes:\n    # inner\n\n    x = (1,\n\n        2)  # tail\n    return b\"a\\\nb\"\n  \n# end\n";
        let crlf = lf.replace('\n', "\r\n");
        let placed = |source: &str| -> Result<Vec<(TokenKind, usize, usize)>, String> {
            Ok(lex_ok(source)?
                .into_iter()
                .map(|token| {
                    let before = &source[..token.span.start];
                    let line = before.rfind('\n').map_or(0, |offset| offset + 1);
                    (
                        token.kind,
                        before.matches('\n').count() + 1,
                        before[line..].trim_end_matches('\r').len() + 1,
                    )
                })
                .collect())
        };
        assert_eq!(placed(&crlf)?, placed(lf)?);
        assert_eq!(placed(crlf.trim_end())?, placed(lf.trim_end())?);
        Ok(())
    }

    /// A carriage return that only an editor takes for a line break is refused where text follows it, in code and in a
    /// comment, once per file. It is no error before a line break or at the end of the file.
    #[test]
    fn a_carriage_return_before_more_text_is_refused() -> Result<(), String> {
        for (source, at) in [
            ("# note\rx = 1\n", 6),
            ("x = 1\ry = 2\rz = 3\r", 5),
            ("def f() -> None:\r    pass\r", 16),
            ("x = 1\n\r  y = 2\n", 6),
            ("x = (1,\r2)\n", 7),
        ] {
            let errors = lex_err(source)?;
            assert_eq!(errors.len(), 1, "{source:?}: {errors:?}");
            assert_eq!(errors[0].stable_code(), Some("INCAN-P0103"), "{source:?}");
            assert_eq!((errors[0].span.start, errors[0].span.end), (at, at + 1), "{source:?}");
        }
        for source in [
            "x = 1\r\r\ny = 2\n",
            "x = 1\r",
            "# end\r",
            "\r\r\n",
            "# note\r\r\nx = 1\r\n",
        ] {
            lex_ok(source)?;
        }
        Ok(())
    }

    /// A triple-quoted string in a file with CRLF line breaks has the value it has in the same file with LF breaks,
    /// a backslash before the break included; a CR not followed by LF is kept.
    #[test]
    fn a_triple_quoted_string_reads_crlf_breaks_as_lf() -> Result<(), String> {
        let value = |source: &str| -> Result<String, String> {
            lex_ok(source)?
                .into_iter()
                .find_map(|token| match token.kind {
                    TokenKind::String(value) => Some(value),
                    _ => None,
                })
                .ok_or_else(|| format!("no string in {source:?}"))
        };
        let lf = "text = \"\"\"first\nsecond \\\nthird\"\"\"\n";
        let crlf = lf.replace('\n', "\r\n");
        assert_eq!(value(&crlf)?, value(lf)?);
        assert_eq!(value(lf)?, "first\nsecond \\\nthird");
        assert_eq!(value("text = \"\"\"a\rb\"\"\"\n")?, "a\rb");
        Ok(())
    }

    #[test]
    fn test_punctuation_registry_parity() -> Result<(), String> {
        use incan_lang::lang::punctuation::{self, PunctuationId};

        for p in punctuation::PUNCTUATION {
            match p.id {
                // Closing delimiters error when unmatched; use a matching pair.
                PunctuationId::LParen | PunctuationId::RParen => {
                    let tokens = lex_ok("()")?;
                    assert!(tokens[0].kind.is_punctuation(PunctuationId::LParen));
                    assert!(tokens[1].kind.is_punctuation(PunctuationId::RParen));
                }
                PunctuationId::LBracket | PunctuationId::RBracket => {
                    let tokens = lex_ok("[]")?;
                    assert!(tokens[0].kind.is_punctuation(PunctuationId::LBracket));
                    assert!(tokens[1].kind.is_punctuation(PunctuationId::RBracket));
                }
                PunctuationId::LBrace | PunctuationId::RBrace => {
                    let tokens = lex_ok("{}")?;
                    assert!(tokens[0].kind.is_punctuation(PunctuationId::LBrace));
                    assert!(tokens[1].kind.is_punctuation(PunctuationId::RBrace));
                }

                // Everything else should tokenize cleanly as a single token.
                _ => {
                    let tokens =
                        lex(p.canonical).map_err(|errs| format!("lex({:?}) failed: {:?}", p.canonical, errs))?;
                    assert!(!tokens.is_empty(), "lex({:?}) produced no tokens", p.canonical);

                    match p.id {
                        PunctuationId::Comma => assert!(tokens[0].kind.is_punctuation(PunctuationId::Comma)),
                        PunctuationId::Colon => assert!(tokens[0].kind.is_punctuation(PunctuationId::Colon)),
                        PunctuationId::Question => assert!(tokens[0].kind.is_punctuation(PunctuationId::Question)),
                        PunctuationId::At => assert!(tokens[0].kind.is_punctuation(PunctuationId::At)),
                        PunctuationId::Pipe => assert!(tokens[0].kind.is_punctuation(PunctuationId::Pipe)),

                        PunctuationId::Dot => assert!(tokens[0].kind.is_punctuation(PunctuationId::Dot)),
                        PunctuationId::ColonColon => assert!(tokens[0].kind.is_punctuation(PunctuationId::ColonColon)),

                        PunctuationId::Arrow => assert!(tokens[0].kind.is_punctuation(PunctuationId::Arrow)),
                        PunctuationId::FatArrow => assert!(tokens[0].kind.is_punctuation(PunctuationId::FatArrow)),

                        PunctuationId::Ellipsis => assert!(tokens[0].kind.is_punctuation(PunctuationId::Ellipsis)),

                        // Delimiters handled above.
                        PunctuationId::LParen
                        | PunctuationId::RParen
                        | PunctuationId::LBracket
                        | PunctuationId::RBracket
                        | PunctuationId::LBrace
                        | PunctuationId::RBrace => unreachable!("handled above"),
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn test_keyword_registry_parity() -> Result<(), String> {
        use incan_lang::lang::keywords;

        for k in keywords::KEYWORDS {
            let tokens = lex(k.canonical).map_err(|errs| format!("lex({:?}) failed: {:?}", k.canonical, errs))?;
            assert!(
                tokens.len() >= 2,
                "expected token + EOF for keyword {:?}, got {:?}",
                k.id,
                tokens
            );
            assert!(matches!(tokens.last().map(|t| &t.kind), Some(TokenKind::Eof)));

            let tokens = &tokens[..tokens.len() - 1];
            assert_eq!(
                tokens.len(),
                1,
                "expected single non-EOF token for keyword {:?}, got {:?}",
                k.id,
                tokens
            );
            if keywords::is_soft(k.id) {
                assert!(
                    matches!(&tokens[0].kind, TokenKind::Ident(name) if name == k.canonical),
                    "soft keyword {:?} should lex as identifier until activated; got {:?}",
                    k.id,
                    tokens[0].kind
                );
            } else {
                assert!(tokens[0].kind.is_keyword(k.id));
            }
        }
        Ok(())
    }

    #[test]
    fn test_operator_registry_parity() -> Result<(), String> {
        use incan_lang::lang::operators;

        for o in operators::OPERATORS {
            for &sp in o.spellings {
                let tokens = lex(sp).map_err(|errs| format!("lex({:?}) failed: {:?}", sp, errs))?;
                assert!(
                    tokens.len() >= 2,
                    "expected token + EOF for operator spelling {:?}, got {:?}",
                    sp,
                    tokens
                );
                assert!(matches!(tokens.last().map(|t| &t.kind), Some(TokenKind::Eof)));

                let tokens = &tokens[..tokens.len() - 1];
                assert_eq!(
                    tokens.len(),
                    1,
                    "expected single non-EOF token for operator spelling {:?}, got {:?}",
                    sp,
                    tokens
                );

                if o.is_keyword_spelling {
                    // Word operators are lexed as keywords.
                    let expected_kw = match o.id {
                        operators::OperatorId::And => KeywordId::And,
                        operators::OperatorId::Or => KeywordId::Or,
                        operators::OperatorId::Not => KeywordId::Not,
                        operators::OperatorId::In => KeywordId::In,
                        operators::OperatorId::Is => KeywordId::Is,
                        _ => return Err(format!("unexpected keyword-spelling operator {:?}", o.id)),
                    };
                    assert!(tokens[0].kind.is_keyword(expected_kw));
                } else if o.id == operators::OperatorId::MatMul {
                    // Bare `@` remains punctuation so declaration decorators and Rust import versions keep parsing
                    // through their established token path; expression parsing treats it as MatMul by position.
                    assert!(tokens[0].kind.is_punctuation(PunctuationId::At));
                } else if o.id == operators::OperatorId::Pipe {
                    // Bare `|` remains punctuation for union type syntax and RFC 040 glyph matching.
                    assert!(tokens[0].kind.is_punctuation(PunctuationId::Pipe));
                } else {
                    assert!(tokens[0].kind.is_operator(o.id));
                }
            }
        }
        Ok(())
    }

    #[test]
    #[allow(clippy::approx_constant)]
    fn test_numbers() -> Result<(), String> {
        let tokens = lex_ok("42 3.14 1_000_000 1e1_0 19.99d 1_000.5_0d 340282366920938463463374607431768211455")?;
        assert!(matches!(&tokens[0].kind, TokenKind::Int(il) if il.value == 42));
        assert!(matches!(&tokens[1].kind, TokenKind::Float(fl) if (fl.value - 3.14).abs() < 0.001));
        assert!(matches!(&tokens[2].kind, TokenKind::Int(il) if il.value == 1_000_000 && il.repr == "1_000_000"));
        assert!(matches!(&tokens[3].kind, TokenKind::Float(fl) if fl.repr == "1e1_0" && fl.value == 1e10));
        assert!(matches!(&tokens[4].kind, TokenKind::Decimal(dl) if dl.body == "19.99" && dl.repr == "19.99d"));
        assert!(matches!(&tokens[5].kind, TokenKind::Decimal(dl) if dl.body == "1000.50" && dl.repr == "1_000.5_0d"));
        assert!(
            matches!(&tokens[6].kind, TokenKind::Int(il) if il.magnitude == u128::MAX && il.repr == "340282366920938463463374607431768211455")
        );
        Ok(())
    }

    #[test]
    fn numeric_literals_reject_invalid_separator_placement() -> Result<(), String> {
        for (source, expected_kind) in [
            ("1__000", "integer"),
            ("1_", "integer"),
            ("1_.0", "float"),
            ("1e_2", "float"),
            ("1e2_", "float"),
            ("1__000d", "decimal"),
        ] {
            let errors = lex_err(source)?;
            assert_eq!(errors.len(), 1, "source `{source}`: {errors:?}");
            assert!(
                errors[0].message.to_ascii_lowercase().contains(expected_kind),
                "source `{source}` should report an invalid {expected_kind} literal: {:?}",
                errors[0]
            );
        }
        Ok(())
    }

    /// Bidirectional controls are refused in every lexical context and retain their exact character span.
    #[test]
    fn bidirectional_controls_are_refused_in_code_comments_and_strings() -> Result<(), String> {
        for source in [
            "value = \u{202e}1",
            "# hidden \u{2066}text",
            "label = \"\u{200f}text\"",
            "data = b\"\u{202d}\"",
            "label = f\"{name \u{2068}}\"",
        ] {
            let errors = lex_err(source)?;
            assert_eq!(errors.len(), 1, "source should have one control diagnostic: {source:?}");
            assert_eq!(errors[0].stable_code(), Some("INCAN-P0101"));
            assert_eq!(errors[0].span.end - errors[0].span.start, 3);
        }
        Ok(())
    }

    /// Malformed, surrogate and out-of-range Unicode scalar escapes share the dedicated refusal.
    #[test]
    fn malformed_unicode_scalar_escapes_are_refused() -> Result<(), String> {
        for source in [r#""\u{}""#, r#""\u{xyz}""#, r#""\u{d800}""#, r#""\u{110000}""#] {
            let errors = lex_err(source)?;
            assert_eq!(
                errors.len(),
                1,
                "source should have one malformed-escape diagnostic: {source:?}"
            );
            assert_eq!(errors[0].stable_code(), Some("INCAN-P0102"));
        }
        Ok(())
    }

    #[test]
    fn test_unicode_identifier_rejected() -> Result<(), String> {
        // Unicode characters should not be valid identifiers (ASCII-only)
        let errors = lex_err("π = 1")?;
        assert_eq!(errors.len(), 1);
        assert!(errors[0].message.contains("Unexpected character"));
        Ok(())
    }

    /// A control character is refused in code by its own code and named by its escape, and a comment and a string hold
    /// it.
    #[test]
    fn a_control_character_belongs_in_comments_and_strings() -> Result<(), String> {
        for (character, escape) in [
            ('\0', "\\u{0}"),
            ('\u{7}', "\\u{7}"),
            ('\u{c}', "\\u{c}"),
            ('\u{1b}', "\\u{1b}"),
            ('\u{7f}', "\\u{7f}"),
            ('\u{9b}', "\\u{9b}"),
        ] {
            let errors = lex_err(&format!("x = 1 {character}\n"))?;
            assert_eq!(errors.len(), 1);
            assert_eq!(errors[0].stable_code(), Some("INCAN-P0104"));
            assert_eq!(errors[0].message, format!("Control character `{escape}` in code"));
            assert_eq!(
                (errors[0].span.start, errors[0].span.end),
                (6, 6 + character.len_utf8())
            );
            assert!(errors[0].hints().iter().any(|hint| hint.contains(escape)));
            assert!(super::lex(&format!("# a{character}b\nx = \"a{character}b\"\n")).is_ok());
        }
        Ok(())
    }

    /// An unknown escape keeps its backslash and ASCII character, and a non-ASCII character after a backslash in a
    /// byte string is refused like any other non-ASCII character instead of being truncated to its low byte.
    #[test]
    fn test_byte_string_unknown_escapes() -> Result<(), String> {
        let tokens = lex_ok("b\"\\q\"")?;
        assert!(matches!(&tokens[0].kind, TokenKind::Bytes(bytes) if bytes == b"\\q"));

        let errors = lex_err("b\"\\\u{e9}\"")?;
        assert_eq!(errors.len(), 1);
        assert!(errors[0].message.contains("Non-ASCII character in byte string"));
        Ok(())
    }

    #[test]
    fn test_unmatched_closing_bracket() -> Result<(), String> {
        // Closing bracket without matching open should produce an error
        let errors = lex_err(")")?;
        assert_eq!(errors.len(), 1);
        assert!(errors[0].message.contains("Unmatched closing bracket"));

        // Same for ] and }
        let errors = lex_err("]")?;
        assert!(errors[0].message.contains("Unmatched closing bracket"));

        let errors = lex_err("}")?;
        assert!(errors[0].message.contains("Unmatched closing bracket"));
        Ok(())
    }

    /// Runs each `LEXER_CASES` row through `lex` and checks its tokens: keywords, operators, numeric suffixes, strings
    /// and escapes, indentation and dedents, f-string offsets, brackets and ranges.
    #[test]
    fn lexer_cases() {
        run_source_rows(LEXER_CASES, |source| crate::lexer::lex(source));
    }

    const LEXER_CASES: &[SourceRow<Vec<Token>, String>] = &[
        SourceRow {
            name: "test_keywords",
            source: "def async await class model trait",
            check: |_source, tokens| {
                assert!(matches!(tokens[0].kind, TokenKind::Keyword(KeywordId::Def)));
                assert!(matches!(tokens[1].kind, TokenKind::Keyword(KeywordId::Async)));
                assert!(matches!(tokens[2].kind, TokenKind::Keyword(KeywordId::Await)));
                assert!(matches!(tokens[3].kind, TokenKind::Keyword(KeywordId::Class)));
                assert!(matches!(tokens[4].kind, TokenKind::Keyword(KeywordId::Model)));
                assert!(matches!(tokens[5].kind, TokenKind::Keyword(KeywordId::Trait)));
                Ok(())
            },
        },
        SourceRow {
            name: "test_operators",
            source: "+ - * / :: => -> ? @ | == != @= |> <| & &= |= ^ ^= ~ << <<= >> >>=",
            check: |_source, tokens| {
                assert!(matches!(tokens[0].kind, TokenKind::Operator(OperatorId::Plus)));
                assert!(matches!(tokens[1].kind, TokenKind::Operator(OperatorId::Minus)));
                assert!(matches!(tokens[2].kind, TokenKind::Operator(OperatorId::Star)));
                assert!(matches!(tokens[3].kind, TokenKind::Operator(OperatorId::Slash)));
                assert!(matches!(
                    tokens[4].kind,
                    TokenKind::Punctuation(PunctuationId::ColonColon)
                ));
                assert!(matches!(
                    tokens[5].kind,
                    TokenKind::Punctuation(PunctuationId::FatArrow)
                ));
                assert!(matches!(tokens[6].kind, TokenKind::Punctuation(PunctuationId::Arrow)));
                assert!(matches!(
                    tokens[7].kind,
                    TokenKind::Punctuation(PunctuationId::Question)
                ));
                assert!(matches!(tokens[8].kind, TokenKind::Punctuation(PunctuationId::At)));
                assert!(matches!(tokens[9].kind, TokenKind::Punctuation(PunctuationId::Pipe)));
                assert!(matches!(tokens[10].kind, TokenKind::Operator(OperatorId::EqEq)));
                assert!(matches!(tokens[11].kind, TokenKind::Operator(OperatorId::NotEq)));
                assert!(matches!(tokens[12].kind, TokenKind::Operator(OperatorId::MatMulEq)));
                assert!(matches!(tokens[13].kind, TokenKind::Operator(OperatorId::PipeForward)));
                assert!(matches!(tokens[14].kind, TokenKind::Operator(OperatorId::PipeBackward)));
                assert!(matches!(tokens[15].kind, TokenKind::Operator(OperatorId::Amp)));
                assert!(matches!(tokens[16].kind, TokenKind::Operator(OperatorId::AmpEq)));
                assert!(matches!(tokens[17].kind, TokenKind::Operator(OperatorId::PipeEq)));
                assert!(matches!(tokens[18].kind, TokenKind::Operator(OperatorId::Caret)));
                assert!(matches!(tokens[19].kind, TokenKind::Operator(OperatorId::CaretEq)));
                assert!(matches!(tokens[20].kind, TokenKind::Operator(OperatorId::Tilde)));
                assert!(matches!(tokens[21].kind, TokenKind::Operator(OperatorId::Shl)));
                assert!(matches!(tokens[22].kind, TokenKind::Operator(OperatorId::ShlEq)));
                assert!(matches!(tokens[23].kind, TokenKind::Operator(OperatorId::Shr)));
                assert!(matches!(tokens[24].kind, TokenKind::Operator(OperatorId::ShrEq)));
                Ok(())
            },
        },
        SourceRow {
            name: "numeric_suffix_literals_are_single_tokens_numeric_contract",
            source: "42u16 7i8 3.14f32",
            check: |_source, tokens| {
                assert_eq!(tokens.len(), 4, "three literals plus EOF: {tokens:?}");
                assert!(
                    matches!(&tokens[0].kind, TokenKind::Int(lit) if lit.repr == "42u16" && lit.suffix == Some(incan_lang::lang::types::numerics::NumericTypeId::U16))
                );
                assert!(
                    matches!(&tokens[1].kind, TokenKind::Int(lit) if lit.repr == "7i8" && lit.suffix == Some(incan_lang::lang::types::numerics::NumericTypeId::I8))
                );
                assert!(
                    matches!(&tokens[2].kind, TokenKind::Float(lit) if lit.repr == "3.14f32" && lit.suffix == Some(incan_lang::lang::types::numerics::NumericTypeId::F32))
                );
                Ok(())
            },
        },
        SourceRow {
            name: "test_strings",
            source: r#""hello" 'world'"#,
            check: |_source, tokens| {
                assert!(matches!(&tokens[0].kind, TokenKind::String(s) if s == "hello"));
                assert!(matches!(&tokens[1].kind, TokenKind::String(s) if s == "world"));
                Ok(())
            },
        },
        // Unicode scalar escapes decode in ordinary strings and f-string literal parts without admitting raw controls.
        SourceRow {
            name: "unicode_scalar_escapes_decode_in_text_literals",
            source: r#""A\u{1f388}" f"\u{200f}{name}""#,
            check: |_source, tokens| {
                assert!(matches!(&tokens[0].kind, TokenKind::String(value) if value == "A🎈"));
                assert!(matches!(
                    &tokens[1].kind,
                    TokenKind::FString(parts)
                        if matches!(&parts[0], FStringPart::Literal(value) if value == "\u{200f}")
                ));
                Ok(())
            },
        },
        SourceRow {
            name: "test_indentation",
            source: "def foo():\n  x = 1\n  y = 2\nx = 3",
            check: |_source, tokens| {
                // Find indent and dedent tokens
                let indent_count = tokens.iter().filter(|t| matches!(t.kind, TokenKind::Indent)).count();
                let dedent_count = tokens.iter().filter(|t| matches!(t.kind, TokenKind::Dedent)).count();

                assert_eq!(indent_count, 1, "Should have 1 INDENT token");
                assert_eq!(dedent_count, 1, "Should have 1 DEDENT token");
                Ok(())
            },
        },
        SourceRow {
            name: "test_import_path",
            source: "import polars::prelude as pl",
            check: |_source, tokens| {
                assert!(matches!(tokens[0].kind, TokenKind::Keyword(KeywordId::Import)));
                assert!(matches!(&tokens[1].kind, TokenKind::Ident(s) if s == "polars"));
                assert!(matches!(
                    tokens[2].kind,
                    TokenKind::Punctuation(PunctuationId::ColonColon)
                ));
                assert!(matches!(&tokens[3].kind, TokenKind::Ident(s) if s == "prelude"));
                assert!(matches!(tokens[4].kind, TokenKind::Keyword(KeywordId::As)));
                assert!(matches!(&tokens[5].kind, TokenKind::Ident(s) if s == "pl"));
                Ok(())
            },
        },
        SourceRow {
            name: "test_fstring",
            source: r#"f"Hello {name}!""#,
            check: |_source, tokens| {
                match &tokens[0].kind {
                    TokenKind::FString(parts) => {
                        assert_eq!(parts.len(), 3);
                        assert!(matches!(&parts[0], FStringPart::Literal(s) if s == "Hello "));
                        assert!(matches!(
                            &parts[1],
                            FStringPart::Expr { text, offset } if text == "name" && *offset == 8
                        ));
                        assert!(matches!(&parts[2], FStringPart::Literal(s) if s == "!"));
                    }
                    _ => return Err("Expected FString token".to_string()),
                }
                Ok(())
            },
        },
        SourceRow {
            name: "test_fstring_multiple_expression_offsets",
            source: r#"f"A {x} B {user.name}!""#,
            check: |_source, tokens| {
                match &tokens[0].kind {
                    TokenKind::FString(parts) => {
                        assert_eq!(parts.len(), 5);
                        assert!(matches!(
                            &parts[1],
                            FStringPart::Expr { text, offset } if text == "x" && *offset == 4
                        ));
                        assert!(matches!(
                            &parts[3],
                            FStringPart::Expr { text, offset } if text == "user.name" && *offset == 10
                        ));
                    }
                    _ => return Err("Expected FString token".to_string()),
                }
                Ok(())
            },
        },
        SourceRow {
            name: "test_matched_brackets_ok",
            source: "(x)",
            check: |_source, tokens| {
                assert!(matches!(tokens[0].kind, TokenKind::Punctuation(PunctuationId::LParen)));
                assert!(matches!(&tokens[1].kind, TokenKind::Ident(s) if s == "x"));
                assert!(matches!(tokens[2].kind, TokenKind::Punctuation(PunctuationId::RParen)));
                Ok(())
            },
        },
        SourceRow {
            name: "test_multiple_dedents",
            source: "def foo():\n  if True:\n    x = 1\ny = 2",
            check: |_source, tokens| {
                let indent_count = tokens.iter().filter(|t| matches!(t.kind, TokenKind::Indent)).count();
                let dedent_count = tokens.iter().filter(|t| matches!(t.kind, TokenKind::Dedent)).count();

                assert_eq!(indent_count, 2, "Should have 2 INDENT tokens");
                assert_eq!(dedent_count, 2, "Should have 2 DEDENT tokens");
                Ok(())
            },
        },
        SourceRow {
            name: "test_tabs_as_spaces",
            source: "def foo():\n\tx = 1",
            check: |_source, tokens| {
                let indent_count = tokens.iter().filter(|t| matches!(t.kind, TokenKind::Indent)).count();
                assert_eq!(indent_count, 1, "Tab should produce INDENT");
                Ok(())
            },
        },
        SourceRow {
            name: "test_newlines_inside_brackets",
            source: "foo(\n  x,\n  y\n)",
            check: |_source, tokens| {
                let newline_count = tokens.iter().filter(|t| matches!(t.kind, TokenKind::Newline)).count();
                assert_eq!(newline_count, 0, "No Newline tokens inside brackets");
                Ok(())
            },
        },
        SourceRow {
            name: "test_range_not_float",
            source: "1..2",
            check: |_source, tokens| {
                assert!(matches!(&tokens[0].kind, TokenKind::Int(il) if il.value == 1));
                assert!(matches!(tokens[1].kind, TokenKind::Operator(OperatorId::DotDot)));
                assert!(matches!(&tokens[2].kind, TokenKind::Int(il) if il.value == 2));
                Ok(())
            },
        },
        SourceRow {
            name: "test_inclusive_range",
            source: "1..=5",
            check: |_source, tokens| {
                assert!(matches!(&tokens[0].kind, TokenKind::Int(il) if il.value == 1));
                assert!(matches!(tokens[1].kind, TokenKind::Operator(OperatorId::DotDotEq)));
                assert!(matches!(&tokens[2].kind, TokenKind::Int(il) if il.value == 5));
                Ok(())
            },
        },
    ];
}
