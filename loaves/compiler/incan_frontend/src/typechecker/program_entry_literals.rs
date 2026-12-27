//! Capture an entry's literal status from checked constructor identities, without restricting ordinary callables.

use incan_lang::lang::conventions::{ENTRYPOINT_NAME, program_exit_status};
use incan_lang::lang::surface::constructors::{self, ConstructorId};
use incan_semantics_core::CanonicalSymbolId;

use super::TypeCheckInfo;
use crate::ast::{CallArg, Declaration, Expr, Literal, MatchBody, Program, Spanned, Statement, UnaryOp};
use crate::symbols::ResolvedType;

/// Capture the module's one entry candidate after its call identities have settled. Selection alone emits a refusal.
pub(super) fn capture(program: &Program, facts: &TypeCheckInfo) -> Option<i64> {
    let (function, span) = program
        .declarations
        .iter()
        .find_map(|declaration| match &declaration.node {
            Declaration::Function(function) if function.name == ENTRYPOINT_NAME => Some((function, declaration.span)),
            _ => None,
        })?;
    let output = &facts.declarations.function_bindings_by_span.get(&span)?.return_type;
    let result = output.result_ok_type() == Some(&ResolvedType::Int);
    if *output != ResolvedType::Int && !result {
        return None;
    }
    let check = LiteralStatus {
        facts,
        ok: crate::symbols::canonical_builtin_constructor_identity(ConstructorId::Ok),
    };
    check
        .statements(&function.body, result)
        .and_then(|value| i64::try_from(value).ok())
}

/// Borrow the settled resolution facts for one traversal; constructor spelling never substitutes for call identity.
struct LiteralStatus<'a> {
    facts: &'a TypeCheckInfo,
    ok: CanonicalSymbolId,
}

impl LiteralStatus<'_> {
    /// Follow lexical control flow without entering closures or another callable's return boundary.
    fn statements(&self, body: &[Spanned<Statement>], result: bool) -> Option<i128> {
        body.iter().find_map(|statement| match &statement.node {
            Statement::Return(Some(value)) => self.returned(value, result),
            Statement::If(branch) => self
                .statements(&branch.then_body, result)
                .or_else(|| {
                    branch
                        .elif_branches
                        .iter()
                        .find_map(|(_, body)| self.statements(body, result))
                })
                .or_else(|| {
                    branch
                        .else_body
                        .as_deref()
                        .and_then(|body| self.statements(body, result))
                }),
            Statement::While(loop_) => self.statements(&loop_.body, result),
            Statement::For(loop_) => self.statements(&loop_.body, result),
            Statement::Loop(loop_) => self.statements(&loop_.body, result),
            Statement::Unsafe(block) => self.statements(&block.body, result),
            Statement::VocabBlock(block) => self.statements(&block.body, result),
            Statement::Expr(value) => self.blocks(value, result, false),
            _ => None,
        })
    }

    /// Check direct literals and the payload of the canonical Ok constructor; an ordinary same-named call is dynamic.
    fn returned(&self, value: &Spanned<Expr>, result: bool) -> Option<i128> {
        match &value.node {
            Expr::Paren(inner) => self.returned(inner, result),
            Expr::Call(callee, _, arguments)
                if result && self.facts.resolved_identity(callee.span) == Some(&self.ok) =>
            {
                self.payload(arguments)
            }
            Expr::Constructor(name, arguments) if result && constructors::from_str(name) == Some(ConstructorId::Ok) => {
                self.payload(arguments)
            }
            Expr::Match(_, _) | Expr::If(_) | Expr::Loop(_) => self.blocks(value, result, true),
            _ if !result => {
                let number = Self::literal(value, false)?;
                if i64::try_from(number).ok().and_then(program_exit_status).is_some() {
                    None
                } else {
                    Some(number)
                }
            }
            _ => None,
        }
    }

    /// The one checked positional success payload of a Result constructor.
    fn payload(&self, arguments: &[CallArg]) -> Option<i128> {
        match arguments {
            [CallArg::Positional(value)] => self.returned(value, false),
            _ => None,
        }
    }

    /// Read the exact authored magnitude and sign without narrowing or constant evaluation.
    fn literal(value: &Spanned<Expr>, negative: bool) -> Option<i128> {
        match &value.node {
            Expr::Literal(Literal::Int(number)) => number.signed_value(negative),
            Expr::Unary(UnaryOp::Neg, inner) => Self::literal(inner, !negative),
            Expr::Paren(inner) => Self::literal(inner, negative),
            _ => None,
        }
    }

    /// Follow branch values only when the enclosing expression supplies the entry's result.
    fn blocks(&self, value: &Spanned<Expr>, result: bool, returned: bool) -> Option<i128> {
        match &value.node {
            Expr::Match(_, arms) => arms.iter().find_map(|arm| match &arm.node.body {
                MatchBody::Expr(value) if returned => self.returned(value, result),
                MatchBody::Expr(value) => self.blocks(value, result, false),
                MatchBody::Block(body) => self.statements(body, result),
            }),
            Expr::If(branch) => self.statements(&branch.then_body, result).or_else(|| {
                branch
                    .else_body
                    .as_deref()
                    .and_then(|body| self.statements(body, result))
            }),
            Expr::Loop(loop_) => self.statements(&loop_.body, result),
            _ => None,
        }
    }
}
