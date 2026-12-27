//! A value-returning function that can reach the end of its body without a value is refused by the checker, naming the
//! path that falls through, rather than by lowering.
//!
//! The body's last statement gives its result: an expression there is returned, an `if` with an `else` returns through
//! each branch, and a `match` with a value arm is returned as a value. A path ends without a value where it reaches the
//! end of the body past anything else: an `if` with no `else` none of whose conditions is known true, a `for` loop, a
//! `while` loop whose condition is not the literal `true`, a `loop` or `while true` that a `break` can leave, a `match`
//! of block arms one of which can end, or any other statement. Only those shapes are refused; a body whose end is not
//! proved reachable is left to lowering.
//!
//! Lowering keeps its own refusal of an open end, so this rule follows lowering's code shape for shape:
//!
//! - an `if` condition lowering folds to a constant runs only the branch it selects (`constant_boolean` in lowering's
//!   statements): the literal `true` or `false`, a name that earlier statements of the same block bind to a literal
//!   with nothing between that lowering would end the block at, and an `isinstance` test whose value the checker's
//!   narrowing has already proved to be of the tested type (`lower_union_isinstance` folds it to `true`), or whose
//!   union-typed name earlier `if` statements of the same block that returned for its other members leave with only the
//!   tested type (Body IR's residual types);
//! - a block ends at `return`, `break`, `continue`, `assert false` (lowered as a failure with no way on), a call whose
//!   type is `Never`, an endless loop with no `break` out of it, and a branch or match whose every way on ends.
//!
//! The tests in `fall_through_tests.rs` name each shape, and the compiler's pass over every Loaf checks that nothing
//! lowering builds is refused here.

use crate::ast::{
    AssertKind, AssertStmt, CallArg, Condition, Expr, IfStmt, Literal, MatchBody, Pattern, Span, Spanned, Statement,
};
use crate::diagnostics::CompileError;
use crate::symbols::{ResolvedType, UNION_TYPE_NAME};

use super::TypeChecker;
use super::helpers::is_trivial_body;
use super::reachability::block_leaves;

/// The stable code of a value-returning function that can reach the end of its body without returning a value.
pub(super) const FALLS_THROUGH_CODE: &str = "INCAN-T0155";

impl TypeChecker {
    /// Refuse the checked `body` of a function declared to return `declared` when a path reaches its end without a
    /// value. A body written as a stub, `...` or `pass` with or without a docstring before it, declares a signature
    /// and is not refused here.
    pub(super) fn refuse_value_body_fall_through(&mut self, body: &[Spanned<Statement>], declared: &ResolvedType) {
        if is_trivial_body(body) {
            return;
        }
        let Some(end) = self.fall_through_at(body) else {
            return;
        };
        let name = self.current_body_identity().map_or_else(
            || "this function".to_owned(),
            |identity| format!("`{}`", identity.declaration_name),
        );
        let declared = self.diagnostic_type(declared);
        self.errors.push(
            CompileError::type_error(
                format!("Function {name} can reach the end of its body without returning a value"),
                end,
            )
            .with_stable_code(FALLS_THROUGH_CODE)
            .with_note(format!(
                "{name} is declared to return `{declared}`, and this path ends here with no value"
            ))
            .with_hint(format!(
                "Return a value on this path, or end it with an expression of type `{declared}`"
            )),
        );
    }

    /// The statement at which a path through `body` reaches its end with no value, when one surely does.
    fn fall_through_at(&self, body: &[Spanned<Statement>]) -> Option<Span> {
        let last = body.last()?;
        match &last.node {
            Statement::Expr(expr) => match &expr.node {
                Expr::Match(_, arms) if !arms.iter().any(|arm| matches!(arm.node.body, MatchBody::Expr(_))) => arms
                    .iter()
                    .find(|arm| matches!(&arm.node.body, MatchBody::Block(block) if !self.block_ends_body(block)))
                    .map(|arm| arm.span),
                _ => None,
            },
            Statement::If(branch) => self.if_falls_through_at(branch, last.span, &body[..body.len() - 1]),
            Statement::Assert(assertion) if asserts_false(assertion) => None,
            Statement::Loop(endless) => breaks_out(&endless.body).then_some(last.span),
            Statement::While(looped) => {
                (!condition_is_true(&looped.condition) || breaks_out(&looped.body)).then_some(last.span)
            }
            Statement::For(_)
            | Statement::Pass
            | Statement::Assignment(_)
            | Statement::FieldAssignment(_)
            | Statement::IndexAssignment(_)
            | Statement::CompoundAssignment(_)
            | Statement::TupleUnpack(_)
            | Statement::TupleAssign(_)
            | Statement::ChainedAssignment(_)
            | Statement::Assert(_) => Some(last.span),
            Statement::Return(_)
            | Statement::Break(_)
            | Statement::Continue
            | Statement::Unsafe(_)
            | Statement::Surface(_)
            | Statement::VocabBlock(_)
            | Statement::VocabExpressionItem(_) => None,
        }
    }

    /// The statement at which a path through the `if` statement `branch` at `at`, after the statements `before` of its
    /// block, reaches the end with no value, when one surely does. A branch whose condition is known false never runs;
    /// one known true runs and no later branch does; a `with` suite always runs its body.
    fn if_falls_through_at(&self, branch: &IfStmt, at: Span, before: &[Spanned<Statement>]) -> Option<Span> {
        if branch.with_context {
            return self.fall_through_at(&branch.then_body);
        }
        for (position, (condition, body)) in branch.branches().enumerate() {
            let before = if position == 0 { before } else { &[] };
            match self.condition_value(condition, before) {
                Some(false) => {}
                Some(true) => return self.fall_through_at(body),
                None => {
                    if let Some(end) = self.fall_through_at(body) {
                        return Some(end);
                    }
                }
            }
        }
        match &branch.else_body {
            Some(otherwise) => self.fall_through_at(otherwise),
            None => Some(at),
        }
    }

    /// Whether no path through the `if` statement `branch`, after the statements `before` of its block, reaches its
    /// end: every branch that can run ends the body, and a known-true condition or the `else` closes the chain.
    fn if_ends_body(&self, branch: &IfStmt, before: &[Spanned<Statement>]) -> bool {
        if branch.with_context {
            return self.block_ends_body(&branch.then_body);
        }
        for (position, (condition, body)) in branch.branches().enumerate() {
            let before = if position == 0 { before } else { &[] };
            match self.condition_value(condition, before) {
                Some(false) => {}
                Some(true) => return self.block_ends_body(body),
                None => {
                    if !self.block_ends_body(body) {
                        return false;
                    }
                }
            }
        }
        branch
            .else_body
            .as_ref()
            .is_some_and(|otherwise| self.block_ends_body(otherwise))
    }

    /// The value lowering folds `condition` to, after the statements `before` of its block, when it folds it at all:
    /// a boolean literal, a name the nearest of those statements bind to one, or an `isinstance` test of a value the
    /// checker already narrowed to the tested type.
    fn condition_value(&self, condition: &Condition, before: &[Spanned<Statement>]) -> Option<bool> {
        let Condition::Expr(expr) = condition else {
            return None;
        };
        match &unparenthesized(expr).node {
            Expr::Literal(Literal::Bool(flag)) => Some(*flag),
            Expr::Ident(name) => literal_binding(name, before),
            Expr::Call(..) => {
                let (value, target) = self.isinstance_test(expr)?;
                let tested = match &value.node {
                    Expr::Ident(name) => self.residual_type(name, before),
                    _ => None,
                };
                let tested = tested.as_ref().or_else(|| self.type_info.expr_type(value.span))?;
                (tested == target).then_some(true)
            }
            _ => None,
        }
    }

    /// The value and the checked target type of `condition` when it is an `isinstance` test.
    fn isinstance_test<'a>(&'a self, condition: &'a Spanned<Expr>) -> Option<(&'a Spanned<Expr>, &'a ResolvedType)> {
        let condition = unparenthesized(condition);
        let Expr::Call(_, _, arguments) = &condition.node else {
            return None;
        };
        let target = self.type_info.isinstance_target(condition.span)?;
        let Some(CallArg::Positional(value)) = arguments.first() else {
            return None;
        };
        Some((value, &target.ty))
    }

    /// The type lowering knows the union-typed name `name` to have after the statements `before` of its block, when an
    /// `if` among them returned for one of its members (`retain_residual_types` in Body IR's representation facts).
    ///
    /// Each `if` with no `elif` or `else` whose condition is an `isinstance` test of `name` and whose body returns
    /// removes the tested member, and a single remaining member is the type itself. An `if` that tests another name
    /// leaves the residual as it is. Any other statement, or an `if` of another shape, may write the name or end the
    /// straight-line path, so the residual starts again from the next such `if`.
    fn residual_type(&self, name: &str, before: &[Spanned<Statement>]) -> Option<ResolvedType> {
        let mut residual: Option<ResolvedType> = None;
        for statement in before {
            let Statement::If(branch) = &statement.node else {
                residual = None;
                continue;
            };
            let tested = match &branch.condition {
                Condition::Expr(condition) => self.isinstance_test(condition),
                Condition::Let { .. } => None,
            };
            let plain = !branch.with_context && branch.elif_branches.is_empty() && branch.else_body.is_none();
            let Some((value, target)) = tested.filter(|_| plain && statements_return(&branch.then_body)) else {
                residual = None;
                continue;
            };
            if !matches!(&value.node, Expr::Ident(tested) if tested == name) {
                continue;
            }
            let before_test = residual.as_ref().or_else(|| self.type_info.expr_type(value.span));
            residual = before_test.and_then(|ty| without_member(ty, target));
        }
        residual
    }

    /// Whether no path through `block` reaches its end: it leaves (see [`block_leaves`]), or ends in a call that never
    /// returns, a `loop` or `while true` with no `break` out of it, an `if` with an `else` whose branches all end the
    /// body, or a match whose arms are all blocks that do.
    fn block_ends_body(&self, block: &[Spanned<Statement>]) -> bool {
        if block_leaves(block) {
            return true;
        }
        let Some(last) = block.last() else {
            return false;
        };
        match &last.node {
            Statement::Expr(expr) => match &expr.node {
                Expr::Match(_, arms) => {
                    !arms.is_empty()
                        && arms
                            .iter()
                            .all(|arm| matches!(&arm.node.body, MatchBody::Block(body) if self.block_ends_body(body)))
                }
                _ => matches!(self.type_info.expr_type(expr.span), Some(ResolvedType::Never)),
            },
            Statement::If(branch) => self.if_ends_body(branch, &block[..block.len() - 1]),
            Statement::Assert(assertion) => asserts_false(assertion),
            Statement::Loop(endless) => !breaks_out(&endless.body),
            Statement::While(looped) => condition_is_true(&looped.condition) && !breaks_out(&looped.body),
            _ => false,
        }
    }
}

/// `union` with the member `member` removed, or the one member that remains; `None` when `union` is no union that holds
/// `member`, or when nothing remains.
fn without_member(union: &ResolvedType, member: &ResolvedType) -> Option<ResolvedType> {
    let members = union.union_members()?;
    if !members.contains(member) {
        return None;
    }
    let remaining: Vec<ResolvedType> = members.iter().filter(|kept| *kept != member).cloned().collect();
    match remaining.as_slice() {
        [] => None,
        [only] => Some(only.clone()),
        _ => Some(ResolvedType::Generic(UNION_TYPE_NAME.to_owned(), remaining)),
    }
}

/// Whether normal execution surely returns before the end of `block`, as Body IR's `statements_return` proves it: a
/// `return` reached before any `break` or `continue`, an `if` with an `else` whose branches all return, an `unsafe`
/// region that returns, or a match with an unguarded wildcard or binding arm whose arms all return.
fn statements_return(block: &[Spanned<Statement>]) -> bool {
    for statement in block {
        match &statement.node {
            Statement::Return(_) => return true,
            Statement::If(branch)
                if !branch.with_context
                    && branch.else_body.as_deref().is_some_and(statements_return)
                    && statements_return(&branch.then_body)
                    && branch.elif_branches.iter().all(|(_, body)| statements_return(body)) =>
            {
                return true;
            }
            Statement::Unsafe(region) if statements_return(&region.body) => return true,
            Statement::Expr(expr) if match_returns(expr) => return true,
            Statement::Break(_) | Statement::Continue => return false,
            _ => {}
        }
    }
    false
}

/// Whether `expr` is a match with an unguarded wildcard or binding arm whose block arms all return.
fn match_returns(expr: &Spanned<Expr>) -> bool {
    let Expr::Match(_, arms) = &expr.node else {
        return false;
    };
    let catches_all = |pattern: &Pattern| {
        matches!(
            pattern,
            Pattern::Wildcard | Pattern::Binding(_) | Pattern::MutBinding(_)
        )
    };
    arms.iter()
        .any(|arm| arm.node.guard.is_none() && catches_all(&arm.node.pattern.node))
        && arms
            .iter()
            .all(|arm| matches!(&arm.node.body, MatchBody::Block(block) if statements_return(block)))
}

/// `expr` without the parentheses around it.
fn unparenthesized(mut expr: &Spanned<Expr>) -> &Spanned<Expr> {
    while let Expr::Paren(inner) = &expr.node {
        expr = inner;
    }
    expr
}

/// Whether `assertion` is `assert false`, with or without a message: lowering ends its block at the failure.
fn asserts_false(assertion: &AssertStmt) -> bool {
    matches!(&assertion.kind, AssertKind::Condition(condition)
        if matches!(unparenthesized(condition).node, Expr::Literal(Literal::Bool(false))))
}

/// The literal the statements `before` last bind `name` to, read back from the nearest one. Lowering reads the binding
/// only within one block, so any statement between that may end the block (anything but an assignment of a value with
/// no call in it) leaves the value unknown.
fn literal_binding(name: &str, before: &[Spanned<Statement>]) -> Option<bool> {
    for statement in before.iter().rev() {
        let Statement::Assignment(assignment) = &statement.node else {
            return None;
        };
        if assignment.name == name {
            return match unparenthesized(&assignment.value).node {
                Expr::Literal(Literal::Bool(flag)) => Some(flag),
                _ => None,
            };
        }
        if !calls_nothing(&assignment.value) {
            return None;
        }
    }
    None
}

/// Whether `expr` is built of literals, names and operators only, so lowering evaluates it without a call.
fn calls_nothing(expr: &Spanned<Expr>) -> bool {
    match &expr.node {
        Expr::Literal(_) | Expr::Ident(_) => true,
        Expr::Paren(inner) | Expr::Unary(_, inner) => calls_nothing(inner),
        Expr::Binary(left, _, right) => calls_nothing(left) && calls_nothing(right),
        _ => false,
    }
}

/// Whether the condition is the literal `true`.
fn condition_is_true(condition: &Condition) -> bool {
    matches!(condition, Condition::Expr(expr) if matches!(expr.node, Expr::Literal(Literal::Bool(true))))
}

/// Whether a `break` in `body` leaves the loop that holds it: one outside any loop nested in `body`.
fn breaks_out(body: &[Spanned<Statement>]) -> bool {
    body.iter().any(|statement| match &statement.node {
        Statement::Break(_) => true,
        Statement::If(branch) => {
            breaks_out(&branch.then_body)
                || branch.elif_branches.iter().any(|(_, body)| breaks_out(body))
                || branch.else_body.as_deref().is_some_and(breaks_out)
        }
        Statement::Unsafe(region) => breaks_out(&region.body),
        Statement::Expr(expr) => match &expr.node {
            Expr::Match(_, arms) => arms
                .iter()
                .any(|arm| matches!(&arm.node.body, MatchBody::Block(block) if breaks_out(block))),
            _ => false,
        },
        _ => false,
    })
}

#[cfg(test)]
#[path = "fall_through_tests.rs"]
mod tests;
