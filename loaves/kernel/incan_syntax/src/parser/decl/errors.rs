// Contextual error declarations. Their case identities and closed sets are resolved after parsing.

use crate::ast::{ErrorCaseDecl, ErrorDecl, ErrorDefinition, ErrorMemberDecl};
use incan_lang::lang::keywords::ERROR_FAMILY;

impl<'a> Parser<'a> {
    /// Recognize the declaration only when a name follows the contextual head.
    fn starts_error_family(&self) -> bool {
        self.peek_ident_text(ERROR_FAMILY) && matches!(&self.peek_next().kind, TokenKind::Ident(_))
    }

    /// Parse one source error family or one composition without assigning a carrier representation.
    fn error_family(
        &mut self,
        decorators: Vec<Spanned<Decorator>>,
        visibility: Visibility,
    ) -> Result<ErrorDecl, CompileError> {
        self.advance();
        let name = self.identifier()?;
        let type_params = self.type_params()?;
        let definition = if self.match_op(OperatorId::Eq) {
            ErrorDefinition::Composition(self.type_expr()?)
        } else {
            self.error_family_body()?
        };
        Ok(ErrorDecl {
            visibility,
            decorators,
            name,
            type_params,
            definition,
        })
    }

    /// Read the family header and retain its cases, aliases and nested families in the order written.
    fn error_family_body(&mut self) -> Result<ErrorDefinition, CompileError> {
        let parent = if self.match_keyword(KeywordId::Extends) {
            Some(self.type_expr()?)
        } else {
            None
        };
        let traits = if self.match_keyword(KeywordId::With) {
            self.trait_supertrait_list_spanned()?
        } else {
            Vec::new()
        };
        self.expect_punct(PunctuationId::Colon, "Expected ':' after error family header")?;
        self.expect(&TokenKind::Newline, "Expected newline after ':'")?;
        self.expect_suite_indent("Expected indented error family body")?;
        let docstring = self.optional_leading_block_docstring();
        let mut members = Vec::new();
        let mut methods = Vec::new();
        self.skip_newlines();
        while !self.check(&TokenKind::Dedent) && !self.is_at_end() {
            let start = self.current_span().start;
            let decorators = self.decorators()?;
            if self.starts_method_decl() {
                methods.push(self.method_decl(decorators, false)?);
                self.skip_newlines();
                continue;
            }
            if !methods.is_empty() {
                return Err(CompileError::syntax(
                    "Error cases and nested families must precede methods".into(),
                    self.current_span(),
                ));
            }
            let member = if self.starts_error_family() {
                ErrorMemberDecl::Nested(self.error_family(decorators, Visibility::Public)?)
            } else {
                Self::refuse_decorators(&decorators, "Error cases")?;
                if self.starts_variant_alias_decl() {
                    ErrorMemberDecl::Alias(self.variant_alias_decl()?.node)
                } else {
                    ErrorMemberDecl::Case(self.error_case()?)
                }
            };
            let end = self.tokens[self.pos - 1].span.end;
            members.push(Spanned::new(member, Span::new(start, end)));
            self.skip_newlines();
        }
        let end = self
            .expect(&TokenKind::Dedent, "Expected dedent after error family body")?
            .span;
        if members.is_empty() {
            return Err(CompileError::syntax("An error family must declare a case".into(), end));
        }
        Ok(ErrorDefinition::Family {
            parent,
            traits,
            docstring,
            members,
            methods,
        })
    }

    /// Keep a case's rendering separate from both its fields and its direct upstream relationships.
    fn error_case(&mut self) -> Result<ErrorCaseDecl, CompileError> {
        let name = self.identifier_or_keyword()?;
        let fields = if self.match_punct(PunctuationId::LParen) {
            self.named_case_fields(true)?
        } else {
            Vec::new()
        };
        let declaration_body = self.match_punct(PunctuationId::Colon);
        let (message, causes) = if declaration_body {
            self.error_case_body()?
        } else if self.match_op(OperatorId::Eq) {
            (Some(self.expression()?), Vec::new())
        } else {
            (None, Vec::new())
        };
        Ok(ErrorCaseDecl {
            name,
            fields,
            message,
            causes,
            declaration_body,
        })
    }

    /// Parse the shared named case header. Only authored errors may provide field defaults.
    fn named_case_fields(&mut self, allow_defaults: bool) -> Result<Vec<Spanned<FieldDecl>>, CompileError> {
        let mut fields = Vec::new();
        let mut names = std::collections::HashSet::new();
        self.skip_newlines();
        while !self.check_punct(PunctuationId::RParen) {
            if !self.peek_next().kind.is_punctuation(PunctuationId::Colon) {
                return Err(CompileError::syntax(
                    "Expected a named payload field".into(),
                    self.current_span(),
                ));
            }
            let parameter = self.param()?;
            let parameter_data = parameter.node;
            if parameter_data.is_mut || parameter_data.kind != ParamKind::Normal {
                return Err(CompileError::syntax(
                    "Case payloads require ordinary named fields".into(),
                    parameter.span,
                ));
            }
            if !allow_defaults && let Some(default) = &parameter_data.default {
                return Err(CompileError::syntax(
                    "Named enum payload fields cannot have defaults".into(),
                    default.span,
                ));
            }
            if !names.insert(parameter_data.name.clone()) {
                return Err(CompileError::syntax(
                    format!("Duplicate payload field '{}'", parameter_data.name),
                    parameter.span,
                ));
            }
            fields.push(Spanned::new(
                FieldDecl {
                    visibility: Visibility::Public,
                    name: parameter_data.name,
                    metadata: FieldMetadata::default(),
                    ty: parameter_data.ty,
                    default: parameter_data.default,
                },
                parameter.span,
            ));
            self.skip_newlines();
            if !self.match_punct(PunctuationId::Comma) {
                break;
            }
            self.skip_newlines();
        }
        let closing = self
            .expect_punct(PunctuationId::RParen, "Expected ')' after named payload")?
            .span;
        if fields.is_empty() {
            return Err(CompileError::syntax(
                "A payload-free error case uses its bare name".into(),
                closing,
            ));
        }
        Ok(fields)
    }

    /// Read one optional message and direct causes in authored order, retaining the original expression spans.
    fn error_case_body(&mut self) -> Result<(Option<Spanned<Expr>>, Vec<Spanned<Expr>>), CompileError> {
        self.expect(&TokenKind::Newline, "Expected newline after ':'")?;
        self.expect_suite_indent("Expected an indented error case body")?;
        let mut message = None;
        let mut causes = Vec::new();
        self.skip_newlines();
        while !self.check(&TokenKind::Dedent) && !self.is_at_end() {
            let span = self.current_span();
            if self.match_ident_text("message") && message.is_none() {
                self.expect_op(OperatorId::Eq, "Expected '=' before the error message")?;
                message = Some(self.expression()?);
            } else if self.match_ident_text("caused_by") {
                self.expect_op(OperatorId::Eq, "Expected '=' before the upstream errors")?;
                causes.push(self.expression()?);
                while self.match_punct(PunctuationId::Comma) {
                    causes.push(self.expression()?);
                }
            } else {
                return Err(CompileError::syntax(
                    "An error case body permits one message and explicit caused_by declarations".into(),
                    span,
                ));
            }
            self.expect(&TokenKind::Newline, "Expected newline after error case declaration")?;
            self.skip_newlines();
        }
        self.expect(&TokenKind::Dedent, "Expected dedent after error case body")?;
        Ok((message, causes))
    }
}
