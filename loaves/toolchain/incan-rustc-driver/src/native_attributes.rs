//! Attribute macros a source declaration applies (#2256).
//!
//! The checker selected each macro from the providing Loaf's facts and kept the written arguments. This module spells
//! them as outer attributes on the injected function and gives the item its tokens, so a procedural attribute macro
//! receives the declaration it decorates exactly as a derive receives its type. rustc expands the macro; nothing here
//! predicts or parses its output, and the planned body still replaces the placeholder at `mir_built`.

use crate::ast_build::{global_path, ident, path_ty};
use crate::declarations::{keyword_token, name_token, ty, type_tokens};
use crate::native_declarations::{CallableDeclaration, DeclarationInputs};
use crate::plan::{AttributeArgument, AttributeValue, NativeAttribute, PlanType};
use rustc_ast as ast;
use rustc_ast::token::{Delimiter, Lit, LitKind, Token, TokenKind};
use rustc_ast::tokenstream::{
    AttrTokenStream, AttrTokenTree, DelimSpacing, DelimSpan, LazyAttrTokenStream, Spacing, TokenStream,
};
use rustc_span::{Span, Symbol};
use thin_vec::ThinVec;

/// The outer attributes a function's selected attribute macros become, in written order.
pub(crate) fn attributes(
    generator: &ast::attr::AttrIdGenerator,
    attributes: &[NativeAttribute],
    span: Span,
) -> Vec<ast::Attribute> {
    attributes
        .iter()
        .map(|attribute| attribute_item(generator, attribute, span))
        .collect()
}

/// One `#[path(arguments)]` attribute, with the tokens a procedural macro invocation reads.
pub(crate) fn attribute_item(
    generator: &ast::attr::AttrIdGenerator,
    attribute: &NativeAttribute,
    span: Span,
) -> ast::Attribute {
    let segments: Vec<&str> = attribute.path.split("::").collect();
    let mut inside = Vec::new();
    for (index, segment) in segments.iter().enumerate() {
        if index != 0 {
            inside.push(punctuation(TokenKind::PathSep, span));
        }
        inside.push(name_token(segment, span));
    }
    let args = if attribute.arguments.is_empty() {
        ast::AttrArgs::Empty
    } else {
        let group = AttrTokenStream::new(argument_tokens(&attribute.arguments, span));
        inside.push(group_tokens(Delimiter::Parenthesis, group.clone(), span));
        ast::AttrArgs::Delimited(ast::DelimArgs {
            dspan: DelimSpan::from_single(span),
            delim: Delimiter::Parenthesis,
            tokens: TokenStream::new(group.to_token_trees()),
        })
    };
    let tokens = LazyAttrTokenStream::new_direct(AttrTokenStream::new(vec![
        AttrTokenTree::Token(Token::new(TokenKind::Pound, span), Spacing::JointHidden),
        group_tokens(Delimiter::Bracket, AttrTokenStream::new(inside), span),
    ]));
    let path = ast::Path {
        span,
        segments: segments
            .iter()
            .map(|segment| ast::PathSegment::from_ident(ident(segment, span)))
            .collect::<ThinVec<_>>(),
        tokens: None,
    };
    ast::attr::mk_attr_from_item(
        generator,
        ast::AttrItem {
            unsafety: ast::Safety::Default,
            path,
            args: ast::AttrItemKind::Unparsed(args),
            tokens: None,
        },
        Some(tokens),
        ast::AttrStyle::Outer,
        span,
    )
}

/// One `#[doc = "text"]` attribute with the tokens a procedural macro invocation reads. An attribute macro on the same
/// item collects the tokens of each of the item's attributes to pass them through, so an attribute without them would
/// stop its expansion.
pub(crate) fn doc_attribute(generator: &ast::attr::AttrIdGenerator, text: &str, span: Span) -> ast::Attribute {
    let value = Lit::new(
        LitKind::Str,
        ast::util::literal::escape_string_symbol(Symbol::intern(text)),
        None,
    );
    let tokens = LazyAttrTokenStream::new_direct(AttrTokenStream::new(vec![
        AttrTokenTree::Token(Token::new(TokenKind::Pound, span), Spacing::JointHidden),
        group_tokens(
            Delimiter::Bracket,
            AttrTokenStream::new(vec![
                name_token("doc", span),
                punctuation(TokenKind::Eq, span),
                AttrTokenTree::Token(Token::new(TokenKind::Literal(value), span), Spacing::Alone),
            ]),
            span,
        ),
    ]));
    let expr = Box::new(ast::Expr {
        id: ast::DUMMY_NODE_ID,
        kind: ast::ExprKind::Lit(value),
        span,
        attrs: ast::AttrVec::new(),
        tokens: None,
    });
    ast::attr::mk_attr_from_item(
        generator,
        ast::AttrItem {
            unsafety: ast::Safety::Default,
            path: ast::Path::from_ident(ident("doc", span)),
            args: ast::AttrItemKind::Unparsed(ast::AttrArgs::Eq { eq_span: span, expr }),
            tokens: None,
        },
        Some(tokens),
        ast::AttrStyle::Outer,
        span,
    )
}

/// The comma-separated arguments of one attribute, keyword arguments written `name = value`.
fn argument_tokens(arguments: &[AttributeArgument], span: Span) -> Vec<AttrTokenTree> {
    let mut tokens = Vec::new();
    for (index, argument) in arguments.iter().enumerate() {
        if index != 0 {
            tokens.push(punctuation(TokenKind::Comma, span));
        }
        if !argument.name.is_empty() {
            tokens.push(name_token(&argument.name, span));
            tokens.push(punctuation(TokenKind::Eq, span));
        }
        tokens.extend(value_tokens(&argument.value, span));
    }
    tokens
}

/// One literal as Rust literal tokens, or a list as a bracketed group of them.
fn value_tokens(value: &AttributeValue, span: Span) -> Vec<AttrTokenTree> {
    match value {
        AttributeValue::Text(text) => vec![literal(LitKind::Str, &text.escape_default().to_string(), span)],
        AttributeValue::Int(number) => {
            signed_literal(*number < 0, LitKind::Integer, number.unsigned_abs().to_string(), span)
        }
        AttributeValue::Float(number) => {
            signed_literal(*number < 0.0, LitKind::Float, format!("{:?}", number.abs()), span)
        }
        AttributeValue::Bool(flag) => vec![keyword_token(if *flag { "true" } else { "false" }, span)],
        AttributeValue::List(items) => {
            let mut elements = Vec::new();
            for (index, item) in items.iter().enumerate() {
                if index != 0 {
                    elements.push(punctuation(TokenKind::Comma, span));
                }
                elements.extend(value_tokens(item, span));
            }
            vec![group_tokens(Delimiter::Bracket, AttrTokenStream::new(elements), span)]
        }
    }
}

/// A numeric literal, preceded by a minus sign when the written value was negative.
fn signed_literal(negative: bool, kind: LitKind, digits: String, span: Span) -> Vec<AttrTokenTree> {
    let mut tokens = Vec::new();
    if negative {
        tokens.push(punctuation(TokenKind::Minus, span));
    }
    tokens.push(literal(kind, &digits, span));
    tokens
}

/// The tokens of the injected function declaration an attribute macro takes as its input.
///
/// Native nominal aliases expose their checked public item and type arguments so a procedural macro observes the
/// actual foreign type. The ABI remains identical to the injected alias-based AST signature.
pub(crate) fn function_tokens(
    declarations: &DeclarationInputs<'_>,
    function: &CallableDeclaration<'_>,
    span: Span,
) -> LazyAttrTokenStream {
    let mut tokens = vec![keyword_token("pub", span)];
    if function.is_async {
        tokens.push(keyword_token("async", span));
    }
    tokens.push(keyword_token("fn", span));
    tokens.push(name_token(function.name, span));
    let mut parameters = Vec::new();
    for parameter in function.parameters {
        parameters.push(name_token(&parameter.name, span));
        parameters.push(punctuation(TokenKind::Colon, span));
        parameters.extend(type_tokens(&macro_signature_type(declarations, &parameter.ty, span)));
        parameters.push(punctuation(TokenKind::Comma, span));
    }
    tokens.push(group_tokens(
        Delimiter::Parenthesis,
        AttrTokenStream::new(parameters),
        span,
    ));
    tokens.push(punctuation(TokenKind::RArrow, span));
    tokens.extend(type_tokens(&macro_signature_type(
        declarations,
        function.return_type,
        span,
    )));
    let diverge = vec![
        keyword_token("loop", span),
        group_tokens(Delimiter::Brace, AttrTokenStream::new(Vec::new()), span),
    ];
    tokens.push(group_tokens(Delimiter::Brace, AttrTokenStream::new(diverge), span));
    LazyAttrTokenStream::new_direct(AttrTokenStream::new(tokens))
}

/// Reify a checked external nominal for macro syntax inspection, retaining local types and ordinary ABI aliases.
/// This copies the selected item and arguments; no macro name or source spelling determines native storage.
fn macro_signature_type(declarations: &DeclarationInputs<'_>, kind: &PlanType, span: Span) -> Box<ast::Ty> {
    let (item, arguments) = match kind {
        PlanType::Model(index, _) => usize::try_from(*index)
            .ok()
            .and_then(|index| declarations.models.get(index))
            .map(|model| (model.library_item.as_str(), model.library_type_arguments.as_slice())),
        PlanType::Enum(index, _) => usize::try_from(*index)
            .ok()
            .and_then(|index| declarations.enums.get(index))
            .map(|value| (value.library_item.as_str(), value.library_type_arguments.as_slice())),
        _ => None,
    }
    .unwrap_or(("", &[]));
    if item.is_empty() {
        return ty(kind, span);
    }
    let segments = item
        .split("::")
        .filter(|segment| !segment.is_empty())
        .collect::<Vec<_>>();
    let mut path = global_path(&segments, span);
    if !arguments.is_empty()
        && let Some(last) = path.segments.last_mut()
    {
        last.args = Some(Box::new(ast::GenericArgs::AngleBracketed(ast::AngleBracketedArgs {
            span,
            args: arguments
                .iter()
                .map(|argument| ast::AngleBracketedArg::Arg(ast::GenericArg::Type(ty(argument, span))))
                .collect(),
        })));
    }
    path_ty(path, span)
}

/// A delimited group of tokens.
fn group_tokens(delimiter: Delimiter, stream: AttrTokenStream, span: Span) -> AttrTokenTree {
    AttrTokenTree::Delimited(
        DelimSpan::from_single(span),
        DelimSpacing::new(Spacing::Alone, Spacing::Alone),
        delimiter,
        stream,
    )
}

/// One punctuation token.
fn punctuation(kind: TokenKind, span: Span) -> AttrTokenTree {
    AttrTokenTree::Token(Token::new(kind, span), Spacing::Alone)
}

/// One literal token with no suffix.
fn literal(kind: LitKind, text: &str, span: Span) -> AttrTokenTree {
    AttrTokenTree::Token(
        Token::new(TokenKind::Literal(Lit::new(kind, Symbol::intern(text), None)), span),
        Spacing::Alone,
    )
}

#[cfg(test)]
mod tests {
    use super::doc_attribute;
    use rustc_ast::token::{Delimiter, LitKind, TokenKind};
    use rustc_ast::tokenstream::TokenTree;

    /// An attribute macro reads every attribute of the item it decorates through the attribute's tokens, so the doc
    /// attribute carrying a definition's tracked input has the tokens of `#[doc = "..."]` as well as its value.
    #[test]
    fn a_doc_attribute_carries_the_tokens_an_attribute_macro_reads() -> Result<(), String> {
        rustc_span::create_default_session_globals_then(|| {
            let generator = rustc_ast::attr::AttrIdGenerator::new();
            let text = "incan-native-input:0a1b \"quoted\"";
            let attribute = doc_attribute(&generator, text, rustc_span::DUMMY_SP);
            assert_eq!(
                attribute.value_str().map(|value| value.to_string()),
                Some(text.to_owned())
            );
            let trees = attribute.token_trees();
            assert_eq!(trees.len(), 2, "{trees:?}");
            assert!(matches!(&trees[0], TokenTree::Token(token, _) if token.kind == TokenKind::Pound));
            let TokenTree::Delimited(_, _, Delimiter::Bracket, inside) = &trees[1] else {
                return Err(format!("the attribute's body is not bracketed: {trees:?}"));
            };
            let inside: Vec<&TokenTree> = inside.iter().collect();
            assert_eq!(inside.len(), 3, "{inside:?}");
            assert!(matches!(inside[0], TokenTree::Token(token, _) if token.is_ident_named(rustc_span::sym::doc)));
            assert!(matches!(inside[1], TokenTree::Token(token, _) if token.kind == TokenKind::Eq));
            let TokenTree::Token(token, _) = inside[2] else {
                return Err(format!("the attribute's value is not one literal: {inside:?}"));
            };
            let TokenKind::Literal(literal) = token.kind else {
                return Err(format!("the attribute's value is not a literal: {token:?}"));
            };
            assert_eq!(literal.kind, LitKind::Str);
            assert_eq!(literal.symbol.as_str(), "incan-native-input:0a1b \\\"quoted\\\"");
            Ok(())
        })
    }
}
