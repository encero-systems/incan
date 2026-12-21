//! Traverse reached checked statements, retaining the native helper's original lexical path.

use incan_semantics_core::IncanPrimitiveType;
use incan_semantics_core::IncanType;
use incan_semantics_core::body_ir::{Block, Body, Callee, Constant, Operand, ScopeId, Statement};
use internal_models_native::namespace_nominal_records::{ClosureBranch, ClosureRegion};

use super::selected_native_call;

/// A reached statement visitor that settles callable inputs before native dependencies are recorded.
pub(super) type StatementSites<'body, 'visit> =
    dyn FnMut(usize, &'body Statement, &[ClosureBranch]) -> StatementSelection + 'visit;

/// Callable facts already selected at this statement by the lexical projection.
#[derive(Default)]
pub(crate) struct StatementSelection {
    /// The evaluator already has an independent demand record.
    pub(crate) scoped_evaluator: bool,
    /// The named item's supplying slot when this statement returns its owned view.
    pub(crate) named_return_source: Option<usize>,
}

/// A reached statement's original lexical address and the loops that can lend its text checkpoints.
#[derive(Clone, Copy)]
pub(crate) struct ReachedStatement<'a> {
    pub(super) position: usize,
    pub(super) branches: &'a [ClosureBranch],
    pub(super) text_loops: &'a [(usize, usize)],
    pub(super) inside_unsafe: bool,
    pub(super) named_return_source: Option<usize>,
    /// The value a reached match arm stores after its body falls through.
    pub(super) match_result: Option<&'a Operand>,
    pub(super) generator_expression: Option<crate::frame_generator_expressions::GeneratorExpressionSite<'a>>,
}

impl<'a> ReachedStatement<'a> {
    /// Lend the same source position used to build the checked lexical directory.
    pub(crate) fn lexical_address(self) -> (&'a [ClosureBranch], usize) {
        (self.branches, self.position)
    }
}

/// A declaration input and the original statement's position within its active executable.
pub(super) type DeclarationVisit<'body, 'visit> = dyn FnMut(&'body Statement, Option<ReachedStatement<'_>>) + 'visit;

/// The conditional path shared by reached statements in one checked callable.
pub(super) struct ReachedSites<'body, 'visit> {
    pub(super) branches: Vec<ClosureBranch>,
    pub(super) text_loops: Vec<(usize, usize)>,
    pub(super) visit: Option<&'visit mut StatementSites<'body, 'visit>>,
    pub(super) named_return_source: Option<usize>,
}

/// Project literal branches, runtime branches and authorized unsafe regions before opening another executable.
/// A stopped branch contributes no following statements. A region whose lowering is not yet projected stops here.
pub(super) fn visit_block<'a>(
    frame: &Body,
    statements: &'a [Statement],
    scope: Option<ScopeId>,
    inside_unsafe: bool,
    loop_exit: &mut bool,
    visit: &mut DeclarationVisit<'a, '_>,
    mut reached: Option<&mut ReachedSites<'a, '_>>,
) -> bool {
    use incan_semantics_core::body_ir::{Rvalue, StatementKind};

    for (position, statement) in statements.iter().enumerate() {
        let selection = reached
            .as_deref_mut()
            .map_or_else(StatementSelection::default, |sites| {
                let selection = sites.visit.as_mut().map_or_else(StatementSelection::default, |visit| {
                    visit(position, statement, &sites.branches)
                });
                sites.named_return_source = selection.named_return_source;
                selection
            });
        match &statement.kind {
            StatementKind::Call {
                callee: Callee::CheckedForeign(_),
                ..
            } if !inside_unsafe => return false,
            StatementKind::If {
                cond,
                then_block,
                else_block,
            } => {
                if !matches!(cond, Operand::Constant(Constant::Bool(_))) {
                    visit(
                        statement,
                        Some(reached_statement(position, inside_unsafe, reached.as_deref())),
                    );
                }
                if !visit_conditional(
                    frame,
                    cond,
                    then_block,
                    else_block.as_ref(),
                    position,
                    inside_unsafe,
                    loop_exit,
                    visit,
                    reached.as_deref_mut(),
                ) {
                    return false;
                }
            }
            StatementKind::UnsafeRegion { .. } => {
                if !visit_unsafe_region(
                    frame,
                    statement,
                    position,
                    scope,
                    loop_exit,
                    visit,
                    reached.as_deref_mut(),
                ) {
                    return false;
                }
            }
            StatementKind::Loop { body } => {
                if !visit_loop(
                    frame,
                    statement,
                    body,
                    position,
                    inside_unsafe,
                    visit,
                    reached.as_deref_mut(),
                ) {
                    return false;
                }
            }
            StatementKind::Break { value: None } => {
                *loop_exit = true;
                return false;
            }
            StatementKind::IterNext { .. } => {
                // Polling falls through on a value and selects the enclosing loop's exit on exhaustion.
                *loop_exit = true;
                visit(
                    statement,
                    Some(reached_statement(position, inside_unsafe, reached.as_deref())),
                );
            }
            StatementKind::Assign {
                rvalue: Rvalue::Closure { body, .. },
                ..
            } => {
                if crate::function_items::is_named_callable(body) {
                    visit(
                        statement,
                        Some(reached_statement(position, inside_unsafe, reached.as_deref())),
                    );
                }
                if !selection.scoped_evaluator {
                    visit_evaluator_inputs(frame, &body.stmts, visit);
                }
            }
            StatementKind::Assign {
                rvalue: Rvalue::Match { arms, .. },
                ..
            } => {
                visit(
                    statement,
                    Some(reached_statement(position, inside_unsafe, reached.as_deref())),
                );
                if !visit_match_arms(
                    frame,
                    statement,
                    arms,
                    position,
                    scope,
                    inside_unsafe,
                    loop_exit,
                    visit,
                    reached.as_deref_mut(),
                ) {
                    return false;
                }
            }
            _ if !visit_leaf(statement, position, inside_unsafe, visit, reached.as_deref()) => return false,
            _ => {}
        }
    }
    true
}

/// Enter only the unsafe region authorized for this exact owner, location and scope.
fn visit_unsafe_region<'a>(
    frame: &Body,
    statement: &'a Statement,
    position: usize,
    scope: Option<ScopeId>,
    loop_exit: &mut bool,
    visit: &mut DeclarationVisit<'a, '_>,
    reached: Option<&mut ReachedSites<'a, '_>>,
) -> bool {
    let incan_semantics_core::body_ir::StatementKind::UnsafeRegion { acknowledgment, body } = &statement.kind else {
        return false;
    };
    let Ok(owner) = crate::classes::body_module_identity(frame) else {
        return false;
    };
    if Some(body.scope) != scope
        || !acknowledgment.matches_region(&owner, &statement.span, body.scope)
        || !visit_branch(
            frame,
            body,
            true,
            loop_exit,
            visit,
            reached,
            ClosureBranch {
                statement: position,
                region: ClosureRegion::Block,
            },
        )
    {
        return false;
    }
    true
}

/// Visit a loop with its active text checkpoint selection and record whether control reaches its continuation.
fn visit_loop<'a>(
    frame: &Body,
    statement: &'a Statement,
    body: &'a Block,
    position: usize,
    inside_unsafe: bool,
    visit: &mut DeclarationVisit<'a, '_>,
    mut reached: Option<&mut ReachedSites<'a, '_>>,
) -> bool {
    visit(
        statement,
        Some(reached_statement(position, inside_unsafe, reached.as_deref())),
    );
    if let Some(sites) = reached.as_deref_mut() {
        sites.text_loops.push((body.scope.0 as usize, statement.span.start));
    }
    let mut exits = false;
    visit_branch(
        frame,
        body,
        inside_unsafe,
        &mut exits,
        visit,
        reached.as_deref_mut(),
        ClosureBranch {
            statement: position,
            region: ClosureRegion::Block,
        },
    );
    if let Some(sites) = reached.as_deref_mut() {
        sites.text_loops.pop();
    }
    exits
}

/// Visit a reachable non-region statement. A terminal statement or unsupported route stops its sequence.
fn visit_leaf<'a>(
    statement: &'a Statement,
    position: usize,
    inside_unsafe: bool,
    visit: &mut DeclarationVisit<'a, '_>,
    reached: Option<&ReachedSites<'a, '_>>,
) -> bool {
    use incan_semantics_core::body_ir::{AssertionKind, HelperOp, Rvalue, StatementKind, TryErrorRouting};

    match &statement.kind {
        StatementKind::Assign {
            rvalue: Rvalue::Generator { .. },
            ..
        } => {
            let Some(generator) = crate::frame_generator_expressions::select(statement) else {
                return false;
            };
            let mut site = reached_statement(position, inside_unsafe, reached);
            site.generator_expression = Some(generator);
            visit(statement, Some(site));
        }
        StatementKind::Call {
            callee: Callee::Helper(HelperOp::RaiseValueError),
            ..
        } => {
            visit(statement, Some(reached_statement(position, inside_unsafe, reached)));
            return false;
        }
        StatementKind::Call { .. }
        | StatementKind::Assign { .. }
        | StatementKind::Race { .. }
        | StatementKind::Await { .. }
        | StatementKind::Drop { .. }
        | StatementKind::Expr { .. }
        | StatementKind::Yield { .. } => visit(statement, Some(reached_statement(position, inside_unsafe, reached))),
        StatementKind::TryPropagate {
            error_routing:
                TryErrorRouting::SameType { .. }
                | TryErrorRouting::ConversionRequired {
                    source_error_type: IncanType::Primitive(IncanPrimitiveType::FrozenStr),
                    destination_error_type: IncanType::Primitive(IncanPrimitiveType::Str),
                },
            ..
        } => {
            visit(statement, Some(reached_statement(position, inside_unsafe, reached)));
        }
        StatementKind::Assert {
            kind: AssertionKind::Condition { cond },
            ..
        } => {
            visit(statement, Some(reached_statement(position, inside_unsafe, reached)));
            if matches!(cond, Operand::Constant(Constant::Bool(false))) {
                return false;
            }
        }
        StatementKind::Assert { kind, message, .. }
            if crate::assertions::checked_failure_runtime(kind, message.as_ref()).is_some() =>
        {
            visit(statement, Some(reached_statement(position, inside_unsafe, reached)));
        }
        StatementKind::Return { .. } => {
            visit(statement, Some(reached_statement(position, inside_unsafe, reached)));
            return false;
        }
        _ => return false,
    }
    true
}

/// Lend the active lexical address and nested loop selection without copying either path.
fn reached_statement<'site>(
    position: usize,
    inside_unsafe: bool,
    reached: Option<&'site ReachedSites<'_, '_>>,
) -> ReachedStatement<'site> {
    ReachedStatement {
        position,
        branches: reached.map_or(&[], |sites| sites.branches.as_slice()),
        text_loops: reached.map_or(&[], |sites| sites.text_loops.as_slice()),
        inside_unsafe,
        named_return_source: reached.and_then(|sites| sites.named_return_source),
        match_result: None,
        generator_expression: None,
    }
}

/// Visit only the selected literal arm, or both possible runtime arms in their source order.
fn visit_conditional<'a>(
    frame: &Body,
    condition: &Operand,
    then_block: &'a Block,
    else_block: Option<&'a Block>,
    position: usize,
    inside_unsafe: bool,
    loop_exit: &mut bool,
    visit: &mut DeclarationVisit<'a, '_>,
    mut reached: Option<&mut ReachedSites<'a, '_>>,
) -> bool {
    let mut visit_arm = |block, region| {
        visit_branch(
            frame,
            block,
            inside_unsafe,
            loop_exit,
            visit,
            reached.as_deref_mut(),
            ClosureBranch {
                statement: position,
                region,
            },
        )
    };
    match condition {
        Operand::Constant(Constant::Bool(true)) => visit_arm(then_block, ClosureRegion::Then),
        Operand::Constant(Constant::Bool(false)) => {
            else_block.is_none_or(|block| visit_arm(block, ClosureRegion::Else))
        }
        _ => {
            let reaches = visit_arm(then_block, ClosureRegion::Then);
            let other_reaches = else_block.is_none_or(|block| visit_arm(block, ClosureRegion::Else));
            reaches || other_reaches
        }
    }
}

/// A lifted evaluator owns its control flow and keeps the containing frame's checked local IDs.
fn visit_evaluator_inputs<'a>(frame: &Body, statements: &'a [Statement], visit: &mut DeclarationVisit<'a, '_>) {
    use incan_semantics_core::body_ir::{HelperOp, Rvalue, StatementKind};

    visit_block(
        frame,
        statements,
        None,
        false,
        &mut false,
        &mut |statement, _| match &statement.kind {
            StatementKind::Call { callee, args, .. }
                if matches!(callee, Callee::Helper(HelperOp::RaiseValueError))
                    || selected_native_call(callee, args).is_some()
                    || crate::strings::CheckedTextHelper::for_call(callee, args).is_some() =>
            {
                visit(statement, None);
            }
            StatementKind::Assign {
                rvalue: Rvalue::Format(_) | Rvalue::Use(_),
                ..
            } => visit(statement, None),
            _ => {}
        },
        None,
    );
}

/// Visit each emitted arm's guard before its body and continue only if an arm reaches the join.
fn visit_match_arms<'a>(
    frame: &Body,
    statement: &'a Statement,
    arms: &'a [incan_semantics_core::body_ir::MatchArm],
    position: usize,
    scope: Option<ScopeId>,
    inside_unsafe: bool,
    loop_exit: &mut bool,
    visit: &mut DeclarationVisit<'a, '_>,
    mut reached: Option<&mut ReachedSites<'a, '_>>,
) -> bool {
    use incan_semantics_core::body_ir::Pattern;
    let mut reaches_join = false;
    for (arm_position, arm) in arms.iter().enumerate() {
        let branch = |body| ClosureBranch {
            statement: position,
            region: ClosureRegion::Match {
                arm: arm_position,
                body,
            },
        };
        if arm.guard.is_some()
            && !visit_nested_region(
                frame,
                &arm.guard_stmts,
                scope,
                inside_unsafe,
                loop_exit,
                visit,
                reached.as_deref_mut(),
                branch(false),
            )
        {
            return false;
        }
        if visit_nested_region(
            frame,
            &arm.body_stmts,
            scope,
            inside_unsafe,
            loop_exit,
            visit,
            reached.as_deref_mut(),
            branch(true),
        ) {
            let mut site = reached_statement(position, inside_unsafe, reached.as_deref());
            site.match_result = Some(&arm.result);
            visit(statement, Some(site));
            reaches_join = true;
        }
        if arm.guard.is_none() && matches!(arm.pattern, Pattern::Wildcard | Pattern::Var(_)) {
            break;
        }
    }
    reaches_join
}

/// Carry the checked conditional arm and scope into its nested statement declarations.
fn visit_branch<'a>(
    frame: &Body,
    block: &'a Block,
    inside_unsafe: bool,
    loop_exit: &mut bool,
    visit: &mut DeclarationVisit<'a, '_>,
    reached: Option<&mut ReachedSites<'a, '_>>,
    branch: ClosureBranch,
) -> bool {
    visit_nested_region(
        frame,
        &block.stmts,
        Some(block.scope),
        inside_unsafe,
        loop_exit,
        visit,
        reached,
        branch,
    )
}

/// Enter and leave the exact lexical site regardless of whether the region falls through.
fn visit_nested_region<'a>(
    frame: &Body,
    statements: &'a [Statement],
    scope: Option<ScopeId>,
    inside_unsafe: bool,
    loop_exit: &mut bool,
    visit: &mut DeclarationVisit<'a, '_>,
    reached: Option<&mut ReachedSites<'a, '_>>,
    branch: ClosureBranch,
) -> bool {
    let Some(sites) = reached else {
        return visit_block(frame, statements, scope, inside_unsafe, loop_exit, visit, None);
    };
    sites.branches.push(branch);
    let falls_through = visit_block(
        frame,
        statements,
        scope,
        inside_unsafe,
        loop_exit,
        visit,
        Some(&mut *sites),
    );
    sites.branches.pop();
    falls_through
}
