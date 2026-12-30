//! Block-local reachability for statements that follow an unconditional `return` (#1117).
//!
//! This rule follows a `return` within one statement block. The if-chain checker handles branches
//! after a covering let pattern. Nested blocks each run the block-local return check.

use std::collections::HashSet;

use crate::ast::{Expr, MatchBody, Span, Spanned, Statement};
use crate::ast_walk::{any_expr_in_body, any_expr_in_condition, any_expr_in_expr};
use crate::diagnostics::lints;

use super::TypeChecker;

/// Collect expressions that supply a value-returning body's implicit result, matching Body IR's tail returns.
/// A match of statement blocks has no value and remains a statement. Conditional tails inherit the destination
/// in each branch; a missing path is still refused by the separate fall-through check.
pub(super) fn trailing_value_expressions(body: &[Spanned<Statement>]) -> HashSet<Span> {
    let mut values = HashSet::new();
    collect_trailing_value_expressions(body, &mut values);
    values
}

/// Record each trailing expression once without visiting nontrailing statements or expression descendants.
fn collect_trailing_value_expressions(body: &[Spanned<Statement>], values: &mut HashSet<Span>) {
    match body.last().map(|statement| &statement.node) {
        Some(Statement::Expr(expr)) if !matches!(expr.node, Expr::Match(..)) || has_value_arm(expr) => {
            values.insert(expr.span);
        }
        Some(Statement::If(branch)) => {
            collect_trailing_value_expressions(&branch.then_body, values);
            for (_, body) in &branch.elif_branches {
                collect_trailing_value_expressions(body, values);
            }
            if let Some(otherwise) = &branch.else_body {
                collect_trailing_value_expressions(otherwise, values);
            }
        }
        _ => {}
    }
}

/// Whether `expr` is a match with an arm that is a value expression. An arm written as a block, a `return` included,
/// gives no value, so a match of such arms only is a statement wherever it stands.
fn has_value_arm(expr: &Spanned<Expr>) -> bool {
    matches!(&expr.node, Expr::Match(_, arms) if arms.iter().any(|arm| matches!(arm.node.body, MatchBody::Expr(_))))
}

/// Whether every path through a statement block leaves it, so the block completes with no value: its last statement
/// is a `return`, `break` or `continue`, an `if` with an `else` each of whose branches leaves, or a match each of
/// whose arms is a block that leaves. A match arm whose block leaves takes no part in the match's value.
pub(super) fn block_leaves(body: &[Spanned<Statement>]) -> bool {
    match body.last().map(|statement| &statement.node) {
        Some(Statement::Return(_) | Statement::Break(_) | Statement::Continue) => true,
        Some(Statement::If(branch)) => branch.else_body.as_ref().is_some_and(|otherwise| {
            block_leaves(&branch.then_body)
                && branch.elif_branches.iter().all(|(_, body)| block_leaves(body))
                && block_leaves(otherwise)
        }),
        Some(Statement::Expr(expr)) => match &expr.node {
            Expr::Match(_, arms) => {
                !arms.is_empty()
                    && arms
                        .iter()
                        .all(|arm| matches!(&arm.node.body, MatchBody::Block(body) if block_leaves(body)))
            }
            _ => false,
        },
        _ => false,
    }
}

/// The dead tail of one statement block.
struct UnreachableTail {
    /// The `return` that exits the block before the tail can run.
    return_span: Span,
    /// One span covering every statement after that `return`.
    unreachable_span: Span,
}

/// Locate the statements one block can never reach, if it has any.
///
/// Reports the tail as one region rather than one diagnostic per statement, so deleting a long dead block is a
/// single fix with a single warning attached to it.
fn unreachable_tail(body: &[Spanned<Statement>]) -> Option<UnreachableTail> {
    let return_index = body.iter().position(|stmt| matches!(stmt.node, Statement::Return(_)))?;
    let return_span = body.get(return_index)?.span;
    let (first, rest) = body.get(return_index.checked_add(1)?..)?.split_first()?;

    Some(UnreachableTail {
        return_span,
        unreachable_span: rest.iter().fold(first.span, |region, stmt| region.merge(stmt.span)),
    })
}

/// Return the statements of one block that can run: every statement up to and including the block's first `return`.
fn reachable_prefix(body: &[Spanned<Statement>]) -> &[Spanned<Statement>] {
    match body.iter().position(|stmt| matches!(stmt.node, Statement::Return(_))) {
        Some(return_index) => body.get(..=return_index).unwrap_or(body),
        None => body,
    }
}

/// Whether a statement block contains a `yield` that a run of the block can reach.
///
/// RFC 006 requires a generator function to have a reachable `yield`. Reachability is the block-local rule above: a
/// statement after an unconditional `return` in its own block never runs, and every nested statement block is scanned
/// under the same rule. An expression-level block (a `match` arm body, an `if` expression) is scanned whole.
pub(super) fn body_has_reachable_yield(body: &[Spanned<Statement>]) -> bool {
    reachable_prefix(body).iter().any(statement_has_reachable_yield)
}

/// Whether one statement contains a reachable `yield`: in its own expressions, or in a reachable statement of a block
/// it holds.
fn statement_has_reachable_yield(stmt: &Spanned<Statement>) -> bool {
    let is_yield = |expr: &Expr| matches!(expr, Expr::Yield(_));
    match &stmt.node {
        Statement::If(if_stmt) => {
            any_expr_in_condition(&if_stmt.condition, is_yield)
                || body_has_reachable_yield(&if_stmt.then_body)
                || if_stmt.elif_branches.iter().any(|(condition, body)| {
                    any_expr_in_condition(condition, is_yield) || body_has_reachable_yield(body)
                })
                || if_stmt.else_body.as_deref().is_some_and(body_has_reachable_yield)
        }
        Statement::While(while_stmt) => {
            any_expr_in_condition(&while_stmt.condition, is_yield) || body_has_reachable_yield(&while_stmt.body)
        }
        Statement::For(for_stmt) => {
            any_expr_in_expr(&for_stmt.iter.node, is_yield) || body_has_reachable_yield(&for_stmt.body)
        }
        Statement::Loop(loop_stmt) => body_has_reachable_yield(&loop_stmt.body),
        Statement::Unsafe(unsafe_stmt) => body_has_reachable_yield(&unsafe_stmt.body),
        _ => any_expr_in_body(std::slice::from_ref(stmt), is_yield),
    }
}

impl TypeChecker {
    /// Type-check one statement block, reporting any statements it can never reach.
    ///
    /// Every statement block in the language routes through here — function, method, and property bodies, `if` /
    /// `elif` / `else` arms, loop bodies, `unsafe` bodies, and match-arm blocks — so the reachability rule applies
    /// uniformly and nested blocks are covered without a separate traversal. The same boundary gives each block an
    /// identity for the bindings it declares, so a binding nothing reads can be reported when its own block ends
    /// (#1720): a block is where a local's readers stop being possible.
    pub fn check_statement_block(&mut self, body: &[Spanned<Statement>]) {
        let enclosing_block = self.statement_blocks.current;
        let outer_pattern_names = self.statement_blocks.branch_pattern_names.len();
        self.statement_blocks.serial += 1;
        self.statement_blocks.current = self.statement_blocks.serial;
        self.report_unreachable_after_return(body);
        for (index, stmt) in body.iter().enumerate() {
            // Documentation has no effect and never reaches Body IR, so it has nothing to check and leaves no fact for
            // a checker record to anchor.
            if crate::documentation::is_documentation(stmt, &body[index + 1..]) {
                continue;
            }
            self.check_statement(stmt);
        }
        self.reject_unread_open_rust_generic_bindings_of_block(self.statement_blocks.current);
        self.statement_blocks.branch_pattern_names.truncate(outer_pattern_names);
        self.statement_blocks.current = enclosing_block;
    }

    /// Warn about the block's unreachable tail without checking its statements.
    ///
    /// Separate from [`TypeChecker::check_statement_block`] for the one block form that cannot use it: a block whose
    /// trailing statement doubles as the block's value expression, and so must be checked differently from the rest.
    pub fn report_unreachable_after_return(&mut self, body: &[Spanned<Statement>]) {
        if let Some(tail) = unreachable_tail(body) {
            self.warnings.push(lints::unreachable_code_after_return(
                tail.unreachable_span,
                tail.return_span,
            ));
        }
    }
}
