//! The statement walks of a body: one immutable and one mutable traversal of the same lexical control flow, each
//! entering closure and generator bodies only when asked to.

use super::bir;

/// Traverse lexical control flow while leaving closure and generator frames independent.
pub(in crate::body_ir) fn walk(statements: &[bir::Statement], visit: &mut impl FnMut(&bir::Statement)) {
    walk_neighbors(statements, &mut |statement, _next| visit(statement));
}

/// Visit the statements of a body's own frame, then those of each closure inside it. A closure is a frame of its own,
/// but its locals live in the body's table.
pub(in crate::body_ir) fn walk_frames<'a>(
    statements: &'a [bir::Statement],
    visit: &mut dyn FnMut(&'a [bir::Statement]),
) {
    visit(statements);
    walk_neighbors(statements, &mut |statement, _next| {
        if let bir::StatementKind::Assign {
            rvalue: bir::Rvalue::Closure { body, .. },
            ..
        } = &statement.kind
        {
            walk_frames(&body.stmts, visit);
        }
    });
}

/// Visit each lexical statement with its next sibling, never treating the end of one branch as adjacent to another.
pub(in crate::body_ir) fn walk_neighbors<'a>(
    statements: &'a [bir::Statement],
    visit: &mut impl FnMut(&'a bir::Statement, Option<&'a bir::Statement>),
) {
    walk_statements(statements, false, visit);
}

/// Read every call site of one body, including the calls inside its closure and generator bodies, without copying
/// its statements or changing their checked facts.
pub(in crate::body_ir) fn walk_calls(statements: &[bir::Statement], visit: &mut impl FnMut(&bir::Statement)) {
    walk_statements(statements, true, &mut |statement, _next| visit(statement));
}

/// The one immutable statement walk, the shape of [`walk_statements_mut`]: lexical control flow always, closure and
/// generator bodies when `enter_callables`, each statement with its next sibling.
fn walk_statements<'a>(
    statements: &'a [bir::Statement],
    enter_callables: bool,
    visit: &mut impl FnMut(&'a bir::Statement, Option<&'a bir::Statement>),
) {
    for (index, statement) in statements.iter().enumerate() {
        visit(statement, statements.get(index + 1));
        match &statement.kind {
            bir::StatementKind::Assign {
                rvalue: bir::Rvalue::Match { arms, .. },
                ..
            } => {
                for arm in arms {
                    walk_statements(&arm.guard_stmts, enter_callables, visit);
                    walk_statements(&arm.body_stmts, enter_callables, visit);
                }
            }
            bir::StatementKind::Assign {
                rvalue: bir::Rvalue::Closure { body, .. },
                ..
            } if enter_callables => walk_statements(&body.stmts, enter_callables, visit),
            bir::StatementKind::Assign {
                rvalue: bir::Rvalue::Generator { body, .. },
                ..
            } if enter_callables => walk_statements(&body.stmts, enter_callables, visit),
            bir::StatementKind::If {
                then_block, else_block, ..
            } => {
                walk_statements(&then_block.stmts, enter_callables, visit);
                if let Some(block) = else_block {
                    walk_statements(&block.stmts, enter_callables, visit);
                }
            }
            bir::StatementKind::Loop { body } | bir::StatementKind::UnsafeRegion { body, .. } => {
                walk_statements(&body.stmts, enter_callables, visit)
            }
            bir::StatementKind::Race { arms, .. } => {
                for arm in arms {
                    walk_statements(&arm.body.stmts, enter_callables, visit);
                }
            }
            _ => {}
        }
    }
}

/// Rewrite the same lexical statement surface without allowing a nested callable to share frame-local identities.
pub(in crate::body_ir) fn walk_mut(statements: &mut [bir::Statement], visit: &mut impl FnMut(&mut bir::Statement)) {
    walk_statements_mut(statements, false, visit);
}

/// Rewrite every call site of one body, including the calls inside its closure and generator bodies.
pub(in crate::body_ir) fn walk_calls_mut(
    statements: &mut [bir::Statement],
    visit: &mut impl FnMut(&mut bir::Statement),
) {
    walk_statements_mut(statements, true, visit);
}

/// The one mutable statement walk, the shape of [`walk_statements`]: lexical control flow always, closure and generator
/// bodies when `enter_callables`.
fn walk_statements_mut(
    statements: &mut [bir::Statement],
    enter_callables: bool,
    visit: &mut impl FnMut(&mut bir::Statement),
) {
    for statement in statements {
        visit(statement);
        match &mut statement.kind {
            bir::StatementKind::Assign {
                rvalue: bir::Rvalue::Match { arms, .. },
                ..
            } => {
                for arm in arms {
                    walk_statements_mut(&mut arm.guard_stmts, enter_callables, visit);
                    walk_statements_mut(&mut arm.body_stmts, enter_callables, visit);
                }
            }
            bir::StatementKind::Assign {
                rvalue: bir::Rvalue::Closure { body, .. },
                ..
            } if enter_callables => walk_statements_mut(&mut body.stmts, enter_callables, visit),
            bir::StatementKind::Assign {
                rvalue: bir::Rvalue::Generator { body, .. },
                ..
            } if enter_callables => walk_statements_mut(&mut body.stmts, enter_callables, visit),
            bir::StatementKind::If {
                then_block, else_block, ..
            } => {
                walk_statements_mut(&mut then_block.stmts, enter_callables, visit);
                if let Some(block) = else_block {
                    walk_statements_mut(&mut block.stmts, enter_callables, visit);
                }
            }
            bir::StatementKind::Loop { body } | bir::StatementKind::UnsafeRegion { body, .. } => {
                walk_statements_mut(&mut body.stmts, enter_callables, visit)
            }
            bir::StatementKind::Race { arms, .. } => {
                for arm in arms {
                    walk_statements_mut(&mut arm.body.stmts, enter_callables, visit);
                }
            }
            _ => {}
        }
    }
}
