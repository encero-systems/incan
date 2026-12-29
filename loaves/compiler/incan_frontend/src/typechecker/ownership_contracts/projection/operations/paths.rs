//! Authenticate execution edges from the admitted source statements, including lazy assertion failure messages.

use incan_semantics_core::HirSourceSpan;

use super::super::super::flow;
use crate::ast::{BinaryOp, CallArg, Condition, Expr, MatchBody, Spanned, Statement};
use crate::typechecker::ownership_contracts::CallableSource;

/// Source event regions retain their producer order, but only these reconstructed edges establish execution.
/// This validator does not infer ownership from spans; canonical access and loan validation owns that contract.
pub(super) fn execution_order(graph: &flow::Graph, function: CallableSource<'_>) -> Result<Vec<usize>, &'static str> {
    let entry = graph.nodes.first().ok_or("operation execution has no entry")?;
    if graph.entry != 0 || entry.span != graph.owner.declaration_span || !matches!(entry.event, flow::Event::Nothing) {
        return Err("operation execution has no canonical source entry");
    }
    let mut paths = SourcePaths {
        graph,
        expected: vec![Vec::new(); graph.nodes.len()],
        next: 1,
        loops: Vec::new(),
    };
    let _ = paths.block(function.body(), vec![0])?;
    if paths.next != graph.nodes.len() {
        return Err("operation execution contains events outside reachable source regions");
    }
    for (node, expected) in graph.nodes.iter().zip(paths.expected) {
        if node.successors != expected {
            return Err("operation execution edges differ from the checked source paths");
        }
    }
    // The builder appends events in source-region order. Exact edge validation above authenticates that order;
    // nodes on a failure-only assertion path are not successors of the independent successful continuation.
    Ok((0..graph.nodes.len()).collect())
}

/// Consume complete event regions in AST order and reconstruct their outgoing edges without trusting stored edges.
struct SourcePaths<'a> {
    graph: &'a flow::Graph,
    expected: Vec<Vec<usize>>,
    next: usize,
    /// Each enclosing loop's header node and the paths that leave it through `break`.
    loops: Vec<(usize, Vec<usize>)>,
}

impl SourcePaths<'_> {
    /// Follow source blocks and conditional joins independently of executable admission. A returning arm never
    /// supplies a join predecessor; empty arms retain their condition predecessors without synthetic nodes.
    fn block(
        &mut self,
        statements: &[Spanned<Statement>],
        mut incoming: Vec<usize>,
    ) -> Result<Vec<usize>, &'static str> {
        for statement in statements {
            if incoming.is_empty() {
                break;
            }
            incoming = match &statement.node {
                Statement::Pass => incoming,
                Statement::Expr(Spanned {
                    node: Expr::Match(scrutinee, arms),
                    ..
                }) => self.match_paths(scrutinee, arms, incoming)?,
                Statement::Assignment(value) => {
                    let incoming = self.expression(&value.value, incoming)?;
                    self.region(statement.span, incoming)
                }
                Statement::TupleUnpack(value) => {
                    let incoming = self.expression(&value.value, incoming)?;
                    self.region(statement.span, incoming)
                }
                Statement::ChainedAssignment(value) => {
                    let incoming = self.expression(&value.value, incoming)?;
                    self.region(statement.span, incoming)
                }
                Statement::CompoundAssignment(value) => {
                    let incoming = self.expression(&value.value, incoming)?;
                    self.region(statement.span, incoming)
                }
                Statement::FieldAssignment(value) => {
                    let incoming = self.expression(&value.object, incoming)?;
                    let incoming = self.expression(&value.value, incoming)?;
                    self.region(statement.span, incoming)
                }
                Statement::IndexAssignment(value) => {
                    let incoming = self.expression(&value.object, incoming)?;
                    let incoming = self.expression(&value.index, incoming)?;
                    let incoming = self.expression(&value.value, incoming)?;
                    self.region(statement.span, incoming)
                }
                Statement::Expr(value) => {
                    let incoming = self.expression(value, incoming)?;
                    self.region(statement.span, incoming)
                }
                Statement::Return(value) => {
                    if let Some(value) = value {
                        let _ = self.expression(value, incoming)?;
                    }
                    Vec::new()
                }
                Statement::Assert(assertion) => {
                    let condition = super::super::super::assertion_observation(&assertion.kind)
                        .ok_or("operation execution requires an assertion without payload bindings")?;
                    let success = self.expression(condition, incoming)?;
                    if let Some(message) = &assertion.message {
                        // Failure terminates after its message, including when either region produces no event.
                        let _ = self.expression(message, success.clone())?;
                    }
                    success
                }
                Statement::If(branch) => self.if_paths(branch, incoming)?,
                // Loops follow the source graph's own shape: a header, the condition or the iterable's poll, the
                // body with its back edge to the header, and exits from the condition or poll and each `break`.
                Statement::While(loop_) => {
                    let Condition::Expr(condition) = &loop_.condition else {
                        return Err("operation paths require a checked expression condition");
                    };
                    let header = self.node(incoming)?;
                    let tested = self.expression(condition, vec![header])?;
                    self.repeat(header, &loop_.body, tested)?
                }
                Statement::Loop(loop_) => {
                    let header = self.node(incoming)?;
                    self.repeat(header, &loop_.body, Vec::new())?
                }
                Statement::For(loop_) => {
                    let evaluated = self.expression(&loop_.iter, incoming)?;
                    let header = self.node(evaluated)?;
                    let polled = self.expression(&loop_.iter, vec![header])?;
                    let initialized = self.region(loop_.pattern.span, polled);
                    self.repeat(header, &loop_.body, initialized)?
                }
                Statement::Break(None) => {
                    self.loops
                        .last_mut()
                        .ok_or("operation path break has no enclosing loop")?
                        .1
                        .extend(incoming);
                    Vec::new()
                }
                Statement::Continue => {
                    let header = self
                        .loops
                        .last()
                        .ok_or("operation path continue has no enclosing loop")?
                        .0;
                    self.connect(&incoming, header);
                    Vec::new()
                }
                _ => return Err("operation execution requires the supported statement profile"),
            };
        }
        Ok(incoming)
    }

    /// Later arms can follow a pattern miss or a false guard. Only a successful guard can reach its deferred
    /// payload reads and arm body. Continuing bodies join after the exhaustive match.
    fn match_paths(
        &mut self,
        scrutinee: &Spanned<Expr>,
        arms: &[Spanned<crate::ast::MatchArm>],
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, &'static str> {
        let evaluated = self.expression(scrutinee, incoming)?;
        let mut outgoing = Vec::new();
        let mut remaining = evaluated;
        for arm in arms {
            let pattern = arm.node.pattern.span;
            let arm_input = if let Some(guard) = &arm.node.guard {
                let initialized = self.region_events(pattern, remaining.clone(), |index, graph| {
                    !graph.pattern_reads.contains_key(&index)
                });
                let guarded = self.expression(guard, initialized)?;
                remaining.extend_from_slice(&guarded);
                self.region(pattern, guarded)
            } else {
                self.region(pattern, remaining.clone())
            };
            outgoing.extend(match &arm.node.body {
                MatchBody::Expr(value) => self.expression(value, arm_input)?,
                MatchBody::Block(body) => self.block(body, arm_input)?,
            });
        }
        Ok(outgoing)
    }

    /// Each branch starts from its condition's true edge, each later condition from the previous false edge, and the
    /// branches and a missing else join after the statement.
    fn if_paths(&mut self, branch: &crate::ast::IfStmt, incoming: Vec<usize>) -> Result<Vec<usize>, &'static str> {
        let Condition::Expr(condition) = &branch.condition else {
            return Err("operation paths require a checked expression condition");
        };
        let mut remaining = self.expression(condition, incoming)?;
        let mut outgoing = self.block(&branch.then_body, remaining.clone())?;
        for (condition, body) in &branch.elif_branches {
            let Condition::Expr(condition) = condition else {
                return Err("operation paths require a checked expression condition");
            };
            remaining = self.expression(condition, remaining)?;
            outgoing.extend(self.block(body, remaining.clone())?);
        }
        outgoing.extend(match &branch.else_body {
            Some(body) => self.block(body, remaining)?,
            None => remaining,
        });
        Ok(outgoing)
    }

    /// Run a loop body from its entry paths, linking every completed iteration back to the header. The loop leaves
    /// through `exits` (its failed condition or exhausted poll) and through each `break` in its body.
    fn repeat(
        &mut self,
        header: usize,
        body: &[Spanned<Statement>],
        exits: Vec<usize>,
    ) -> Result<Vec<usize>, &'static str> {
        let entry = if exits.is_empty() { vec![header] } else { exits.clone() };
        self.loops.push((header, Vec::new()));
        let completed = self.block(body, entry)?;
        self.connect(&completed, header);
        let (_, breaks) = self.loops.pop().ok_or("operation path loop has no owner")?;
        Ok(exits.into_iter().chain(breaks).collect())
    }

    /// The one event node the source graph creates for a loop header, after every incoming path.
    fn node(&mut self, incoming: Vec<usize>) -> Result<usize, &'static str> {
        let node = self.next;
        if node >= self.graph.nodes.len() {
            return Err("operation path loop header has no source event");
        }
        self.connect(&incoming, node);
        self.next += 1;
        Ok(node)
    }

    /// Record each predecessor's edge to `next`, as the source graph builder appends it.
    fn connect(&mut self, incoming: &[usize], next: usize) {
        for predecessor in incoming {
            self.expected[*predecessor].push(next);
        }
    }

    /// Reconstruct expression-owned control flow where eager comprehensions contain their own loop back edges.
    /// Other admitted expressions retain the established contiguous-region order.
    fn expression(&mut self, expression: &Spanned<Expr>, incoming: Vec<usize>) -> Result<Vec<usize>, &'static str> {
        match &expression.node {
            Expr::Paren(inner) => {
                let inner = self.expression(inner, incoming)?;
                Ok(self.region(expression.span, inner))
            }
            Expr::Binary(left, BinaryOp::And | BinaryOp::Or, right) => {
                let left = self.expression(left, incoming)?;
                let mut outgoing = self.expression(right, left.clone())?;
                outgoing.extend(left);
                Ok(self.region(expression.span, outgoing))
            }
            Expr::Match(scrutinee, arms) => self.match_paths(scrutinee, arms, incoming),
            Expr::ListComp(comprehension) => {
                self.comprehension(&comprehension.clauses, &[&comprehension.expr], incoming)
            }
            Expr::DictComp(comprehension) => self.comprehension(
                &comprehension.clauses,
                &[&comprehension.key, &comprehension.value],
                incoming,
            ),
            Expr::Try(inner) | Expr::Unary(_, inner) => {
                let incoming = self.expression(inner, incoming)?;
                Ok(self.region(expression.span, incoming))
            }
            Expr::Call(callee, _, arguments) => {
                if self
                    .graph
                    .invocations
                    .get(&expression.span)
                    .is_some_and(|call| call.receiver_evaluation.is_some())
                    && let Expr::Field(receiver, _) = &callee.node
                {
                    self.call_paths(expression.span, Some(receiver), arguments, incoming)
                } else {
                    let incoming = self.expression(callee, incoming)?;
                    self.call_paths(expression.span, None, arguments, incoming)
                }
            }
            Expr::Field(receiver, _) if self.graph.invocations.contains_key(&expression.span) => {
                self.call_paths(expression.span, Some(receiver), &[], incoming)
            }
            Expr::MethodCall(receiver, _, _, arguments) => {
                self.call_paths(expression.span, Some(receiver), arguments, incoming)
            }
            _ => Ok(self.region(expression.span, incoming)),
        }
    }

    /// Reconstruct eager input control flow inside its authenticated invocation markers. In particular, a temporary
    /// comprehension completes its loop before the input borrow and call, rather than flattening its back edge.
    fn call_paths(
        &mut self,
        span: HirSourceSpan,
        receiver: Option<&Spanned<Expr>>,
        arguments: &[CallArg],
        mut incoming: Vec<usize>,
    ) -> Result<Vec<usize>, &'static str> {
        if let Some(receiver) = receiver {
            let start = self
                .graph
                .invocations
                .get(&span)
                .and_then(|call| call.receiver_evaluation.as_ref())
                .map(|evaluation| evaluation.start_node);
            incoming = self.call_input_paths(receiver, start, incoming)?;
        }
        for (position, argument) in arguments.iter().enumerate() {
            let (CallArg::Positional(value) | CallArg::Named(_, value)) = argument else {
                return Err("operation paths require fixed call arguments");
            };
            let start = self
                .graph
                .invocations
                .get(&span)
                .and_then(|call| {
                    call.arguments
                        .get(position)
                        .filter(|argument| argument.written_position == position)
                })
                .map(|argument| argument.evaluation.start_node);
            incoming = self.call_input_paths(value, start, incoming)?;
        }
        Ok(self.region(span, incoming))
    }

    /// Consume the selected input's opening marker before its expression, then its closing accesses. The call
    /// validator authenticates the interval and markers; this walk independently authenticates all execution edges.
    fn call_input_paths(
        &mut self,
        value: &Spanned<Expr>,
        start: Option<usize>,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, &'static str> {
        let incoming = if start == Some(self.next) {
            vec![self.node(incoming)?]
        } else {
            incoming
        };
        let incoming = self.expression(value, incoming)?;
        Ok(self.region(value.span, incoming))
    }

    /// Rebuild nested comprehension loops and filter skip paths from the source clause order.
    fn comprehension(
        &mut self,
        clauses: &[crate::ast::ComprehensionClause],
        output: &[&Spanned<Expr>],
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, &'static str> {
        let Some((clause, remaining)) = clauses.split_first() else {
            let mut incoming = incoming;
            for value in output {
                incoming = self.expression(value, incoming)?;
            }
            return Ok(incoming);
        };
        match clause {
            crate::ast::ComprehensionClause::For { pattern, iter } => {
                let evaluated = self.expression(iter, incoming)?;
                let header = self.node(evaluated)?;
                let polled = self.expression(iter, vec![header])?;
                let initialized = self.region(pattern.span, polled);
                let completed = self.comprehension(remaining, output, initialized.clone())?;
                self.connect(&completed, header);
                Ok(initialized)
            }
            crate::ast::ComprehensionClause::If(condition) => {
                let checked = self.expression(condition, incoming)?;
                let mut accepted = self.comprehension(remaining, output, checked.clone())?;
                accepted.extend(checked);
                Ok(accepted)
            }
        }
    }

    /// Ordinary expressions execute their retained events sequentially. Empty literal regions preserve incoming
    /// predecessors, exactly as the source graph producer does; no synthetic evaluation node is invented.
    fn region(&mut self, span: HirSourceSpan, incoming: Vec<usize>) -> Vec<usize> {
        self.region_events(span, incoming, |_, _| true)
    }

    /// Reconstruct the contiguous part of a source region admitted at this evaluation point.
    fn region_events(
        &mut self,
        span: HirSourceSpan,
        mut incoming: Vec<usize>,
        belongs: impl Fn(usize, &flow::Graph) -> bool,
    ) -> Vec<usize> {
        while belongs(self.next, self.graph)
            && self.graph.nodes.get(self.next).is_some_and(|node| {
                node.span.expansion == span.expansion && span.start <= node.span.start && node.span.end <= span.end
            })
        {
            for predecessor in incoming {
                // Distinct empty arms can retain the same predecessor. Preserve the producer's edge multiplicity.
                self.expected[predecessor].push(self.next);
            }
            incoming = vec![self.next];
            self.next += 1;
        }
        incoming
    }
}
