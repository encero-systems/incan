//! Identifier tokens located in source text: the token under an offset, the tokens inside a span, and the token a
//! declaration or a reference fact names.
//!
//! The compiler uses these to place what the checker bound on the exact token the author wrote, and the editor uses
//! them to find the token under its cursor, so both agree on what a token is.

use crate::ast::{Declaration, Program, Span};
use crate::lexer;
use crate::parser::INLINE_TEST_MODULE_HEAD;
use incan_lang::lang::keywords::{self, KeywordId};

/// Whether a byte can continue an identifier.
fn identifier_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// The identifier containing or immediately preceding an offset, with its span.
pub fn identifier_at_offset(source: &str, offset: usize) -> Option<(String, Span)> {
    let bytes = source.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let mut cursor = offset.min(bytes.len() - 1);
    if !identifier_byte(bytes[cursor]) {
        if cursor == 0 {
            return None;
        }
        cursor -= 1;
        if !identifier_byte(bytes[cursor]) {
            return None;
        }
    }
    let mut start = cursor;
    while start > 0 && identifier_byte(bytes[start - 1]) {
        start -= 1;
    }
    let mut end = cursor + 1;
    while end < bytes.len() && identifier_byte(bytes[end]) {
        end += 1;
    }
    Some((source.get(start..end)?.to_string(), Span::new(start, end)))
}

/// Every identifier or keyword token the lexer recognizes inside a span, with its span in the whole source.
pub fn identifier_spans(span: Span, source: &str) -> Vec<(String, Span)> {
    let Some(fragment) = source.get(span.start..span.end) else {
        return Vec::new();
    };
    let Ok(tokens) = lexer::lex(fragment) else {
        return Vec::new();
    };
    tokens
        .into_iter()
        .filter_map(|token| {
            let name = match token.kind {
                lexer::TokenKind::Ident(name) => name,
                lexer::TokenKind::Keyword(id) => keywords::as_str(id).to_string(),
                _ => return None,
            };
            Some((
                name,
                Span {
                    start: span.start + token.span.start,
                    end: span.start + token.span.end,
                    expansion: span.expansion,
                },
            ))
        })
        .collect()
}

/// The first identifier token named `name` inside a span.
pub fn first_identifier_span_named(source: &str, span: Span, name: &str) -> Option<Span> {
    identifier_spans(span, source)
        .into_iter()
        .find_map(|(candidate, span)| (candidate == name).then_some(span))
}

/// The token a reference fact denotes when the fact covers a qualified access or a call: the last token named `name`
/// before the call's arguments, else the last token there.
pub fn reference_token_span(source: &str, span: Span, name: &str) -> Option<Span> {
    let fragment = source.get(span.start..span.end)?;
    let target_end = fragment.find('(').map(|offset| span.start + offset).unwrap_or(span.end);
    let target_span = Span {
        end: target_end,
        ..span
    };
    let tokens = identifier_spans(target_span, source);
    tokens
        .iter()
        .rev()
        .find(|(candidate, _)| candidate == name)
        .or_else(|| tokens.last())
        .map(|(_, span)| *span)
}

/// The exact token a top-level declaration binds `local_name` at: an import's last such token, an alias's or partial's
/// first, and otherwise the first such token after the declaration's keyword.
pub fn declaration_binding_span(ast: &Program, source: &str, declaration_span: Span, local_name: &str) -> Option<Span> {
    let declaration = ast
        .declarations
        .iter()
        .find(|declaration| declaration.span == declaration_span)?;
    let mut tokens = identifier_spans(declaration_span, source).into_iter();
    let names_binding = |(name, _): &(String, Span)| name == local_name;
    match &declaration.node {
        Declaration::Import(_) => tokens.rfind(names_binding).map(|(_, span)| span),
        Declaration::Alias(_) | Declaration::Partial(_) => tokens.find(names_binding).map(|(_, span)| span),
        declaration => {
            let keyword = declaration_binding_keyword(declaration)?;
            tokens.find(|(name, _)| name == keyword)?;
            tokens.find(names_binding).map(|(_, span)| span)
        }
    }
}

/// The keyword immediately preceding a named top-level declaration's name, when it has one.
pub fn declaration_binding_keyword(declaration: &Declaration) -> Option<&'static str> {
    let keyword = match declaration {
        Declaration::Const(_) => KeywordId::Const,
        Declaration::Static(_) => KeywordId::Static,
        Declaration::Model(_) => KeywordId::Model,
        Declaration::Capability(_) => KeywordId::Capability,
        Declaration::Class(_) => KeywordId::Class,
        Declaration::Trait(_) => KeywordId::Trait,
        Declaration::TypeAlias(_) | Declaration::Newtype(_) => KeywordId::Type,
        Declaration::Enum(_) => KeywordId::Enum,
        Declaration::Function(_) => KeywordId::Def,
        Declaration::TestModule(_) => return Some(INLINE_TEST_MODULE_HEAD),
        Declaration::Import(_)
        | Declaration::Alias(_)
        | Declaration::Partial(_)
        | Declaration::VocabBlock(_)
        | Declaration::Docstring(_) => return None,
    };
    Some(keywords::as_str(keyword))
}

#[cfg(test)]
mod tests {
    use super::{declaration_binding_span, identifier_at_offset, reference_token_span};
    use crate::ast::Span;
    use crate::{lexer, parser};

    /// The token under an offset, or just before it, is found; whitespace and punctuation are not tokens.
    #[test]
    fn the_identifier_under_an_offset_is_found() {
        let source = "total = helper(1)";
        assert_eq!(
            identifier_at_offset(source, 9),
            Some(("helper".to_string(), Span::new(8, 14)))
        );
        assert_eq!(
            identifier_at_offset(source, 14),
            Some(("helper".to_string(), Span::new(8, 14)))
        );
        assert_eq!(identifier_at_offset(source, 6), None);
    }

    /// A declaration binds its name after its keyword, and a call's reference names its callee, not an argument.
    #[test]
    fn declarations_and_references_name_their_tokens() -> Result<(), String> {
        let source = "def helper(helper: int) -> int:\n    return helper\n";
        let tokens = lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        let program = parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let declaration = program.declarations.first().ok_or("missing declaration")?.span;
        assert_eq!(
            declaration_binding_span(&program, source, declaration, "helper"),
            Some(Span::new(4, 10))
        );
        assert_eq!(
            reference_token_span("x.helper(helper)", Span::new(0, 16), "helper"),
            Some(Span::new(2, 8))
        );
        let source = "module tests:\n    def example() -> None:\n        pass\n";
        let tokens = lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        let program = parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let declaration = program.declarations.first().ok_or("missing test module")?.span;
        assert_eq!(
            declaration_binding_span(&program, source, declaration, "tests"),
            Some(Span::new(7, 12))
        );
        Ok(())
    }
}
