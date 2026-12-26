//! Where a local partial may go, by how it holds its presets (RFC 154's preset slice).
//!
//! - A partial whose target keeps a preset (`Owned[T]`) gives that value to its first call, so it is called at most
//!   once: a second call, a call in a loop, and any use that could call it again (passed on, stored, returned,
//!   captured) are refused, with the closure that copies at the call as the fix.
//! - A partial that borrows a place cannot be returned while it holds a loan of an explicit borrow or an exclusive
//!   loan. A plain place or a receiver it borrows is moved into a returned partial instead, since the return is that
//!   place's last use.
//!
//! Each body is walked once, after it is checked and before its ownership flow is built.

use crate::ast::{Condition, Expr, PartialExpr, Span, Spanned, Statement};
use crate::ast_walk::any_spanned_expr_in_expr;
use crate::diagnostics::CompileError;
use crate::typechecker::TypeChecker;
use crate::typechecker::type_info::PresetHold;
use std::collections::HashMap;

/// A local bound to a partial that is called at most once, with the words its refusal needs.
struct CallOnce<'a> {
    name: &'a str,
    binding: Span,
    refusal: CallOnceRefusal,
}

/// The preset a call-once partial gives away, and the closure the refusal offers instead.
struct CallOnceRefusal {
    preset: String,
    target: String,
    fix: String,
}

/// The calls and other uses of one call-once local in a run of statements.
#[derive(Default)]
struct Uses {
    /// Call sites in source order, a call that a loop repeats counted twice.
    calls: Vec<Span>,
    /// A use other than a call, by its span.
    held: Option<Span>,
}

impl Uses {
    /// Add the uses of a run that follows this one.
    fn then(mut self, next: Uses) -> Uses {
        self.calls.extend(next.calls);
        self.held = self.held.or(next.held);
        self
    }

    /// Keep the branch with more calls: only one branch of a choice runs.
    fn or(self, other: Uses) -> Uses {
        let held = self.held.or(other.held);
        let mut chosen = if other.calls.len() > self.calls.len() {
            other
        } else {
            self
        };
        chosen.held = held;
        chosen
    }

    /// A loop runs its body any number of times, so one call in it is a call that repeats.
    fn repeated(mut self) -> Uses {
        if let Some(first) = self.calls.first().copied() {
            self.calls.push(first);
        }
        self
    }
}

impl TypeChecker {
    /// Check where each local partial of a body goes, by how it holds its presets.
    pub(in crate::typechecker) fn check_partial_uses(&mut self, body: &[Spanned<Statement>]) {
        let mut bound = Vec::new();
        let mut returned = Vec::new();
        collect_partials(body, &mut bound, &mut returned);
        let bound_spans = bound.iter().map(|(_, value)| value.span).collect::<Vec<_>>();
        for (name, value) in &bound {
            let Expr::Partial(partial) = &value.node else {
                continue;
            };
            if let Some(refusal) = self.call_once_refusal(partial) {
                let local = CallOnce {
                    name: *name,
                    binding: value.span,
                    refusal,
                };
                let uses = local_uses(body, &local);
                self.refuse_repeated_calls(&local, &uses);
            }
        }
        for value in &returned {
            match &value.node {
                Expr::Partial(partial) => {
                    if let Some(refusal) = self.call_once_refusal(partial) {
                        self.errors.push(call_once_error(
                            &refusal,
                            "this partial",
                            value.span,
                            "it is returned as a Callable, which can be called again",
                        ));
                    }
                    self.settle_returned_partial(partial, value.span);
                }
                Expr::Ident(name) => {
                    let partial = bound.iter().rev().find_map(|(bound_name, value)| match &value.node {
                        Expr::Partial(partial) if *bound_name == name.as_str() => Some(partial.as_ref()),
                        _ => None,
                    });
                    if let Some(partial) = partial {
                        self.settle_returned_partial(partial, value.span);
                    }
                }
                _ => {}
            }
        }
        // A partial that is neither bound to a local nor returned is held by whatever holds it, which may call it
        // again.
        let mut inline = Vec::new();
        for statement in body {
            inline_partials(
                statement,
                &bound_spans,
                &self.type_info.expressions.local_partial_presets,
                &mut inline,
            );
        }
        for (partial, span) in inline {
            if let Some(refusal) = self.call_once_refusal(&partial) {
                self.errors.push(call_once_error(
                    &refusal,
                    "this partial",
                    span,
                    "it is held here as a value that can be called again",
                ));
            }
        }
    }

    /// The preset that makes a partial callable once, with the words of its refusal, if any preset's target keeps it.
    fn call_once_refusal(&self, partial: &PartialExpr) -> Option<CallOnceRefusal> {
        let kept = partial.args.iter().find(|arg| {
            self.type_info.expressions.local_partial_presets.get(&arg.value.span) == Some(&PresetHold::Kept)
        })?;
        let target = match &partial.target.node {
            Expr::Ident(name) => name.to_string(),
            Expr::Field(_, member) => member.to_string(),
            _ => "the target".to_string(),
        };
        let presets = partial
            .args
            .iter()
            .map(|arg| {
                let value = match &arg.value.node {
                    Expr::Ident(name) if arg.name == kept.name => format!("{name}.clone()"),
                    Expr::Ident(name) => name.to_string(),
                    _ if arg.name == kept.name => "value.clone()".to_string(),
                    _ => "value".to_string(),
                };
                format!("{}={value}", arg.name)
            })
            .collect::<Vec<_>>()
            .join(", ");
        Some(CallOnceRefusal {
            preset: kept.name.to_string(),
            fix: format!("() => {target}({presets})"),
            target,
        })
    }

    /// Refuse the second call of a call-once local, a call a loop repeats, and a use that could call it again.
    fn refuse_repeated_calls(&mut self, local: &CallOnce<'_>, uses: &Uses) {
        let subject = format!("`{}`", local.name);
        if let Some(span) = uses.held {
            self.errors.push(
                call_once_error(
                    &local.refusal,
                    &subject,
                    span,
                    "it is used here as a value that can be called again",
                )
                .with_related_span(local.binding, "the partial is built here"),
            );
        } else if let [first, second, ..] = uses.calls.as_slice() {
            let (span, note) = if first == second {
                (*first, "this call runs again on each pass of its loop")
            } else {
                (*second, "this is a second call")
            };
            self.errors.push(
                call_once_error(&local.refusal, &subject, span, note)
                    .with_related_span(*first, "the first call takes the preset"),
            );
        }
    }

    /// A returned partial outlives the body. A plain place it borrows is moved in, since the return is that place's
    /// last use; a loan of an explicit borrow cannot leave the body, so it is refused.
    fn settle_returned_partial(&mut self, partial: &PartialExpr, returned: Span) {
        let receiver = Self::partial_receiver_span(partial);
        let lent = std::iter::once((receiver, None))
            .chain(partial.args.iter().map(|arg| (arg.value.span, Some(arg))))
            .filter_map(|(span, arg)| {
                let hold = *self.type_info.expressions.local_partial_presets.get(&span)?;
                Some((span, arg, hold))
            })
            .collect::<Vec<_>>();
        for (span, arg, hold) in lent {
            match hold {
                PresetHold::LentPlain => {
                    self.type_info.expressions.local_partial_presets.remove(&span);
                }
                // A receiver is a place of this body, as a plain input is, so it moves in as well.
                PresetHold::Lent if arg.is_none() => {
                    self.type_info.expressions.local_partial_presets.remove(&span);
                }
                PresetHold::Lent | PresetHold::LentExclusive => {
                    let (preset, place) = match arg {
                        Some(arg) => (arg.name.to_string(), source_name(&arg.value)),
                        None => ("self".to_string(), "the receiver".to_string()),
                    };
                    let hint = match arg {
                        Some(arg) => format!(
                            "Preset a copy the partial owns, `{preset}={}.clone()`, or take the value as `Owned[...]`",
                            source_name(&arg.value).trim_matches('`')
                        ),
                        None => "Return a closure that owns a copy of the receiver instead".to_string(),
                    };
                    self.errors.push(
                        CompileError::type_error(format!("This partial borrows {place} and outlives it"), returned)
                            .with_stable_code("INCAN-T0123")
                            .with_related_span(span, format!("the partial borrows {place} here"))
                            .with_hint(hint),
                    );
                }
                PresetHold::Kept => {}
            }
        }
    }
}

/// The source spelling of a preset's place, for a diagnostic.
fn source_name(value: &Spanned<Expr>) -> String {
    match &value.node {
        Expr::Ident(name) => format!("`{name}`"),
        Expr::SelfExpr => "`self`".to_string(),
        Expr::Field(base, member) => match &base.node {
            Expr::Ident(name) => format!("`{name}.{member}`"),
            Expr::SelfExpr => format!("`self.{member}`"),
            _ => format!("`{member}`"),
        },
        Expr::Paren(inner) => source_name(inner),
        _ => "its preset".to_string(),
    }
}

/// The refusal of a use of a call-once partial, at `span`.
fn call_once_error(refusal: &CallOnceRefusal, subject: &str, span: Span, note: &str) -> CompileError {
    CompileError::type_error(
        format!(
            "{subject} can be called once: `{}` keeps its preset `{}`, which the partial gives to its first call",
            refusal.target, refusal.preset
        ),
        span,
    )
    .with_stable_code("INCAN-T0126")
    .with_note(note.to_string())
    .with_hint(format!(
        "Write a closure that copies the value at each call instead, for example `{}`",
        refusal.fix
    ))
}

/// Collect every local bound to a partial and every returned value, in source order, through nested blocks.
fn collect_partials<'a>(
    body: &'a [Spanned<Statement>],
    bound: &mut Vec<(&'a str, &'a Spanned<Expr>)>,
    returned: &mut Vec<&'a Spanned<Expr>>,
) {
    for statement in body {
        match &statement.node {
            Statement::Assignment(assignment) if matches!(assignment.value.node, Expr::Partial(_)) => {
                bound.push((assignment.name.as_str(), &assignment.value));
            }
            Statement::Return(Some(value)) => returned.push(unparenthesized(value)),
            _ => {}
        }
        for block in blocks(&statement.node) {
            collect_partials(block, bound, returned);
        }
    }
}

/// The expression inside any parentheses.
fn unparenthesized(value: &Spanned<Expr>) -> &Spanned<Expr> {
    match &value.node {
        Expr::Paren(inner) => unparenthesized(inner),
        _ => value,
    }
}

/// The statement blocks a statement holds, in source order.
fn blocks(statement: &Statement) -> Vec<&[Spanned<Statement>]> {
    match statement {
        Statement::If(branch) => std::iter::once(branch.then_body.as_slice())
            .chain(branch.elif_branches.iter().map(|(_, body)| body.as_slice()))
            .chain(branch.else_body.as_deref())
            .collect(),
        Statement::While(looped) => vec![looped.body.as_slice()],
        Statement::Loop(looped) => vec![looped.body.as_slice()],
        Statement::For(looped) => vec![looped.body.as_slice()],
        Statement::Unsafe(region) => vec![region.body.as_slice()],
        _ => Vec::new(),
    }
}

/// Count the calls and other uses of a call-once local in a run of statements.
fn local_uses(body: &[Spanned<Statement>], local: &CallOnce<'_>) -> Uses {
    let mut uses = Uses::default();
    for statement in body {
        uses = uses.then(statement_uses(statement, local));
    }
    uses
}

/// The uses of a call-once local in one statement. A loop repeats its body's calls, unless the body builds the
/// partial again on each pass.
fn statement_uses(statement: &Spanned<Statement>, local: &CallOnce<'_>) -> Uses {
    let builds = |body: &[Spanned<Statement>]| {
        body.iter()
            .any(|statement| statement.span.start <= local.binding.start && local.binding.end <= statement.span.end)
    };
    let looped = |body: &[Spanned<Statement>]| {
        let uses = local_uses(body, local);
        if builds(body) { uses } else { uses.repeated() }
    };
    match &statement.node {
        Statement::If(branch) => {
            let mut uses = condition_uses(&branch.condition, local);
            let mut chosen = local_uses(&branch.then_body, local);
            for (condition, body) in &branch.elif_branches {
                uses = uses.then(condition_uses(condition, local));
                chosen = chosen.or(local_uses(body, local));
            }
            if let Some(body) = &branch.else_body {
                chosen = chosen.or(local_uses(body, local));
            }
            uses.then(chosen)
        }
        // A loop condition runs again on each pass.
        Statement::While(looped_statement) => condition_uses(&looped_statement.condition, local)
            .repeated()
            .then(looped(&looped_statement.body)),
        Statement::Loop(looped_statement) => looped(&looped_statement.body),
        Statement::For(looped_statement) => {
            expression_uses(&looped_statement.iter, local).then(looped(&looped_statement.body))
        }
        Statement::Unsafe(region) => local_uses(&region.body, local),
        Statement::Assignment(assignment) if assignment.value.span == local.binding => Uses::default(),
        _ => {
            let mut uses = Uses::default();
            for value in statement_expressions(&statement.node) {
                uses = uses.then(expression_uses(value, local));
            }
            uses
        }
    }
}

/// The uses of a call-once local in a condition.
fn condition_uses(condition: &Condition, local: &CallOnce<'_>) -> Uses {
    match condition {
        Condition::Expr(value) | Condition::Let { value, .. } => expression_uses(value, local),
    }
}

/// The uses of a call-once local in an expression: each call of it, and the first other read of it. A closure that
/// names it may call it any number of times, so it is a use that could call it again.
fn expression_uses(value: &Spanned<Expr>, local: &CallOnce<'_>) -> Uses {
    let mut uses = Uses::default();
    let mut callees = Vec::new();
    any_spanned_expr_in_expr(value, |expression, span| {
        match expression {
            Expr::Call(callee, _, _) if matches!(&callee.node, Expr::Ident(name) if name.as_str() == local.name) => {
                uses.calls.push(span);
                callees.push(callee.span);
            }
            Expr::Ident(name) if name.as_str() == local.name && !callees.contains(&span) => {
                uses.held.get_or_insert(span);
            }
            Expr::Closure(_, body)
                if any_spanned_expr_in_expr(
                    body,
                    |inner, _| matches!(inner, Expr::Ident(name) if name.as_str() == local.name),
                ) =>
            {
                uses.held.get_or_insert(span);
            }
            _ => {}
        }
        false
    });
    uses
}

/// The expressions a statement without blocks evaluates.
fn statement_expressions(statement: &Statement) -> Vec<&Spanned<Expr>> {
    match statement {
        Statement::Assignment(assignment) => vec![&assignment.value],
        Statement::FieldAssignment(assignment) => vec![&assignment.object, &assignment.value],
        Statement::IndexAssignment(assignment) => vec![&assignment.object, &assignment.index, &assignment.value],
        Statement::Return(Some(value)) | Statement::Break(Some(value)) | Statement::Expr(value) => vec![value],
        Statement::CompoundAssignment(assignment) => vec![&assignment.value],
        Statement::TupleUnpack(unpack) => vec![&unpack.value],
        Statement::TupleAssign(assignment) => vec![&assignment.value],
        Statement::ChainedAssignment(assignment) => vec![&assignment.value],
        _ => Vec::new(),
    }
}

/// Collect a copy of each partial expression of a statement that is not the value of a binding or a `return` and gives
/// a preset to a target that keeps it (`presets`), for its diagnostic.
fn inline_partials(
    statement: &Spanned<Statement>,
    bound: &[Span],
    presets: &HashMap<Span, PresetHold>,
    found: &mut Vec<(PartialExpr, Span)>,
) {
    let returned = match &statement.node {
        Statement::Return(Some(value)) => Some(unparenthesized(value).span),
        _ => None,
    };
    for value in statement_expressions(&statement.node) {
        any_spanned_expr_in_expr(value, |expression, span| {
            if let Expr::Partial(partial) = expression
                && !bound.contains(&span)
                && returned != Some(span)
                && partial
                    .args
                    .iter()
                    .any(|arg| presets.get(&arg.value.span) == Some(&PresetHold::Kept))
            {
                found.push((partial.as_ref().clone(), span));
            }
            false
        });
    }
    for block in blocks(&statement.node) {
        for statement in block {
            inline_partials(statement, bound, presets, found);
        }
    }
}
