//! Identifier tokens located in source text: the token under an offset, the tokens inside a span, and the token a
//! declaration or a reference fact names.
//!
//! The compiler uses these to place what the checker bound on the exact token the author wrote, and the editor uses
//! them to find the token under its cursor, so both agree on what a token is.

use std::collections::HashMap;

use crate::ast::{Declaration, ImportDecl, ImportKind, Program, Span, Visibility};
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

/// The parser's identifier tokens and the checked program's top-level binding geometry.
/// Expanded declarations share the authored token offsets but retain their own expansion identities.
pub struct DeclarationTokenIndex<'a> {
    tokens: &'a [lexer::Token],
    declarations: HashMap<Span, DeclarationTokens<'a>>,
}

/// Exact bindings of one declaration. Most declarations own a single token.
enum DeclarationTokens<'a> {
    Named(&'a str, Span, bool),
    Import(HashMap<&'a str, Span>),
}

impl<'a> DeclarationTokenIndex<'a> {
    /// Index binding names once against the same lexer tokens that produced the program.
    pub fn new(program: &Program, tokens: &'a [lexer::Token]) -> Self {
        let declarations = program
            .declarations
            .iter()
            .filter_map(|declaration| {
                let span = declaration.span;
                let tokens = tokens_within(tokens, span);
                let binding = match &declaration.node {
                    Declaration::Import(import) => DeclarationTokens::Import(import_bindings(tokens, import)),
                    node => {
                        let (name, private_function) = named_binding(node)?;
                        let mut names = tokens.iter().filter_map(token_name);
                        let token = if let Some(keyword) = declaration_binding_keyword(node) {
                            find_binding_after(&mut names, name, |previous| {
                                previous == keyword
                                    || (matches!(node, Declaration::Newtype(_))
                                        && previous == keywords::as_str(KeywordId::Newtype))
                            })
                        } else {
                            names.find(|(candidate, _)| *candidate == name)
                        }?;
                        DeclarationTokens::Named(token.0, token.1, private_function)
                    }
                };
                Some((span, binding))
            })
            .collect();
        Self { tokens, declarations }
    }

    /// The binding token and private-function declaration flag for a checked local name.
    pub fn binding(&self, declaration: Span, name: &str) -> Option<(Span, bool)> {
        let (token, private_function) = match self.declarations.get(&declaration)? {
            DeclarationTokens::Named(binding, span, private_function) if *binding == name => (*span, *private_function),
            DeclarationTokens::Named(..) => return None,
            DeclarationTokens::Import(bindings) => (*bindings.get(name)?, false),
        };
        Some((
            Span {
                expansion: declaration.expansion,
                ..token
            },
            private_function,
        ))
    }

    /// Place a checked identity on its indexed declaration or on a name inside a nested declaration span.
    pub fn declaration_token(&self, span: Span, name: &str) -> Option<Span> {
        if self.declarations.contains_key(&span) {
            return self.binding(span, name).map(|(token, _)| token);
        }
        let (_, token) = tokens_within(self.tokens, span)
            .iter()
            .filter_map(token_name)
            .find(|(candidate, _)| *candidate == name)?;
        Some(Span {
            expansion: span.expansion,
            ..token
        })
    }
}

/// Borrow the ordered lexer range covered by this AST span, including tokens adjacent to reused end markers.
fn tokens_within(tokens: &[lexer::Token], span: Span) -> &[lexer::Token] {
    let first = tokens.partition_point(|token| token.span.start < span.start);
    let count = tokens[first..].partition_point(|token| token.span.start < span.end);
    &tokens[first..first + count]
}

/// The authored spelling of an identifier or a keyword, with the original lexer geometry.
fn token_name(token: &lexer::Token) -> Option<(&str, Span)> {
    let name = match &token.kind {
        lexer::TokenKind::Ident(name) => name,
        lexer::TokenKind::Keyword(id) => keywords::as_str(*id),
        _ => return None,
    };
    Some((name, token.span))
}

/// Match a declaration head using its checked name, including alternate newtype syntax.
fn find_binding_after<'a>(
    names: &mut impl Iterator<Item = (&'a str, Span)>,
    name: &str,
    is_head: impl Fn(&str) -> bool,
) -> Option<(&'a str, Span)> {
    let mut previous = "";
    for token in names {
        if is_head(previous) && token.0 == name {
            return Some(token);
        }
        previous = token.0;
    }
    None
}

/// The name the parsed declaration binds and, for free functions, its authored visibility.
fn named_binding(node: &Declaration) -> Option<(&str, bool)> {
    let name = match node {
        Declaration::Const(item) => &item.name,
        Declaration::Static(item) => &item.name,
        Declaration::Model(item) => &item.name,
        Declaration::Capability(item) => &item.name,
        Declaration::Class(item) => &item.name,
        Declaration::Trait(item) => &item.name,
        Declaration::TypeAlias(item) => &item.name,
        Declaration::Newtype(item) => &item.name,
        Declaration::Enum(item) => &item.name,
        Declaration::Function(item) => return Some((&item.name, item.visibility == Visibility::Private)),
        Declaration::TestModule(_) => return Some(("tests", false)),
        Declaration::Alias(item) => &item.name,
        Declaration::Partial(item) => &item.name,
        Declaration::Import(_) | Declaration::VocabBlock(_) | Declaration::Docstring(_) => return None,
    };
    Some((name, false))
}

/// An item import binds the item's own alias or name, even if a different item shares that source spelling.
fn import_bindings<'a>(tokens: &'a [lexer::Token], import: &ImportDecl) -> HashMap<&'a str, Span> {
    let mut names = tokens.iter().filter_map(token_name);
    let items = match &import.kind {
        ImportKind::From { items, .. } | ImportKind::PubFrom { items, .. } | ImportKind::RustFrom { items, .. } => {
            items
        }
        _ => return names.collect(),
    };
    if names
        .find(|(name, _)| *name == keywords::as_str(KeywordId::Import))
        .is_none()
    {
        return HashMap::new();
    }
    let mut bindings = HashMap::with_capacity(items.len());
    for item in items {
        let Some((name, span)) = names.next().filter(|(candidate, _)| *candidate == item.name) else {
            break;
        };
        if let Some(alias) = &item.alias {
            let Some((alias_token, span)) = names
                .next()
                .filter(|(candidate, _)| *candidate == keywords::as_str(KeywordId::As))
                .and_then(|_| names.next())
                .filter(|(candidate, _)| *candidate == alias)
            else {
                break;
            };
            bindings.insert(alias_token, span);
        } else {
            bindings.insert(name, span);
        }
    }
    bindings
}

/// The keyword immediately preceding a named top-level declaration's name, when it has one.
fn declaration_binding_keyword(declaration: &Declaration) -> Option<&'static str> {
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
    use super::{DeclarationTokenIndex, identifier_at_offset, reference_token_span};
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
            DeclarationTokenIndex::new(&program, &tokens)
                .binding(declaration, "helper")
                .map(|(span, _)| span),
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
            DeclarationTokenIndex::new(&program, &tokens)
                .binding(declaration, "tests")
                .map(|(span, _)| span),
            Some(Span::new(7, 12))
        );
        let source = "from helpers import first as second, second as third\n";
        let tokens = lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        let program = parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let declaration = program.declarations.first().ok_or("missing item import")?.span;
        assert_eq!(
            DeclarationTokenIndex::new(&program, &tokens)
                .binding(declaration, "second")
                .map(|(span, _)| span),
            Some(Span::new(29, 35))
        );
        Ok(())
    }
}
