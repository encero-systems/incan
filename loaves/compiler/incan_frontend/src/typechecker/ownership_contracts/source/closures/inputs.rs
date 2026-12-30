//! Transfer the environment at a selected native owned-input boundary, independently of its invocation guarantee.
//! Borrowed captures remain dependencies; the call's existing result relation decides whether they survive the call.

use super::super::retained_results::RetainedResult;
use super::super::{Path, Place, Root};
use super::{Access, Builder, Event, Expr, InputEvaluation, InvocationArgument, Spanned, Unavailable};
use crate::typechecker::ownership_contracts::InputCallKind;
use incan_lang::interop::capabilities::CallableReceiver;
use incan_semantics_core::IncanInputAccess;

impl Builder<'_> {
    /// An owning native parameter receives the whole checked environment independently of how often its body may
    /// invoke it. Incan inputs still require the consuming guarantee; arbitrary callable places keep their own route.
    pub(in crate::typechecker::ownership_contracts::source) fn owns_closure_input(
        &self,
        kind: InputCallKind,
        expression: &Spanned<Expr>,
    ) -> bool {
        let expression = Self::closure_input_expression(expression);
        if let Some(local) = self.closure_local(expression) {
            return kind == InputCallKind::Native || self.closures[&local].consumes_environment;
        }
        matches!(expression.node, Expr::Closure(..))
            && (kind == InputCallKind::Native
                || self.checker.closure_receiver(expression.span) == CallableReceiver::Consuming)
    }

    /// The place of a named Callable, or of its alias, that a native call boxes from a copy of its reusable view.
    pub(in crate::typechecker::ownership_contracts::source) fn reusable_callable_input(
        &self,
        kind: InputCallKind,
        expression: &Spanned<Expr>,
    ) -> Option<Path> {
        let expression = Self::closure_input_expression(expression);
        if kind != InputCallKind::Native || !matches!(expression.node, Expr::Ident(_)) {
            return None;
        }
        let identity = self.checker.type_info.resolved_identity(expression.span)?;
        let alias = self.aliases.get(identity);
        let local = match alias {
            Some(path) if path.place.projection.is_empty() => match &path.place.root {
                Root::Binding(local) => local,
                _ => return None,
            },
            Some(_) => return None,
            None => identity,
        };
        if !self.closures.get(local).is_some_and(|closure| closure.reusable) {
            return None;
        }
        // Only a selected reusable view needs an owned path for its retained source event.
        Some(alias.cloned().unwrap_or_else(|| Path {
            place: Place {
                root: Root::Binding(identity.clone()),
                projection: Vec::new(),
            },
            through: None,
        }))
    }

    /// Read a reusable Callable where a native call boxes it. The name and its aliases keep the view they hold.
    pub(in crate::typechecker::ownership_contracts::source) fn reusable_callable_argument(
        &mut self,
        path: Path,
        expression: &Spanned<Expr>,
        position: (usize, usize),
        incoming: Vec<usize>,
    ) -> Result<(Vec<usize>, InvocationArgument), Unavailable> {
        let source = match &path.place.root {
            Root::Binding(identity) => self.root(identity, expression.span)?,
            _ => path.place,
        };
        let start_node = self.graph.nodes.len();
        let incoming = self.event(incoming, Event::Nothing, expression.span);
        let source_node = self.graph.nodes.len();
        let read = Event::Access {
            place: source.clone(),
            access: Access::Read,
            through: path.through,
        };
        let incoming = self.event(incoming, read, Self::closure_input_expression(expression).span);
        let end_node = self.graph.nodes.len();
        let incoming = self.event(incoming, Event::Nothing, expression.span);
        let argument = InvocationArgument {
            span: expression.span,
            slot: position.0,
            written_position: position.1,
            access: IncanInputAccess::Owned,
            loan: None,
            source: Some(source),
            dependencies: Vec::new(),
            closed_enum_parameter_observer: false,
            evaluation: InputEvaluation {
                start_node,
                end_node,
                source_node: Some(source_node),
            },
        };
        Ok((incoming, argument))
    }

    /// Admit the selected owned input before generic place evaluation. Native checking has already proved its
    /// invocation guarantee. A bare Incan Callable does not yet retain that guarantee, even when its input is owned.
    pub(in crate::typechecker::ownership_contracts::source) fn owned_closure_argument(
        &mut self,
        kind: InputCallKind,
        expression: &Spanned<Expr>,
        position: (usize, usize),
        incoming: Vec<usize>,
    ) -> Result<(Vec<usize>, InvocationArgument), Unavailable> {
        if kind != InputCallKind::Native {
            return Err(Unavailable {
                span: expression.span,
                reason: "an owned Callable input has no consuming invocation guarantee".into(),
            });
        }
        let local = self.closure_local(Self::closure_input_expression(expression));
        let source = local.map(|local| self.root(&local, expression.span)).transpose()?;
        let start_node = self.graph.nodes.len();
        let incoming = self.event(incoming, Event::Nothing, expression.span);
        let result = self.owned_closure_input(expression, incoming)?;
        let source_node = if source.is_some() {
            Some(*result.incoming.last().ok_or_else(|| Unavailable {
                span: expression.span,
                reason: "owned closure input has no transfer event".into(),
            })?)
        } else {
            None
        };
        let end_node = self.graph.nodes.len();
        let incoming = self.event(result.incoming, Event::Nothing, expression.span);
        let argument = InvocationArgument {
            span: expression.span,
            slot: position.0,
            written_position: position.1,
            access: IncanInputAccess::Owned,
            loan: None,
            source,
            dependencies: result.loans,
            closed_enum_parameter_observer: false,
            evaluation: InputEvaluation {
                start_node,
                end_node,
                source_node,
            },
        };
        Ok((incoming, argument))
    }

    /// Transfer the callable's existing environment once, or construct an inline owned environment once. The capture
    /// proof stays attached to its construction; passing it cannot copy a consumed capture or discard a reader loan.
    pub(in crate::typechecker::ownership_contracts::source) fn owned_closure_input(
        &mut self,
        expression: &Spanned<Expr>,
        incoming: Vec<usize>,
    ) -> Result<RetainedResult, Unavailable> {
        let expression = Self::closure_input_expression(expression);
        let Some(local) = self.closure_local(expression) else {
            let mut captured = self.evaluate_closure_captures(expression, false, incoming)?;
            // An owned input keeps its borrowed captures; it never replaces them with snapshots.
            captured.snapshot_candidates.clear();
            let copied = self.copied_capture_loans(&captured.reads);
            let mut result = self.record_inline_closure(expression, captured);
            result.loans.extend(copied);
            result.incoming = self.finish_value_inputs(expression.span, result.loans.iter().copied(), result.incoming);
            return Ok(result);
        };
        let binding = &self.closures[&local];
        let mut loans: Vec<_> = binding.borrowed.iter().filter_map(|path| path.through).collect();
        let capture_span = binding.expression;
        if let Some(captures) = self.graph.closures.get(&capture_span) {
            loans.extend(self.copied_capture_loans(&captures.reads));
        }
        if let Some(captures) = self.graph.closures.get_mut(&capture_span) {
            captures.snapshot_candidates.clear();
        }
        let incoming = self.finish_value_inputs(expression.span, loans.iter().copied(), incoming);
        let place = self.root(&local, expression.span)?;
        self.constrained.insert(place.root.clone());
        let incoming = self.event(
            incoming,
            Event::Access {
                place,
                access: Access::Move,
                through: None,
            },
            expression.span,
        );
        Ok(RetainedResult { incoming, loans })
    }

    /// A captured reference copies its reference slot, so the construction read's authenticated loan travels with
    /// the owned environment. This uses the existing capture events, without selecting storage again by syntax.
    fn copied_capture_loans(&self, reads: &[(incan_semantics_core::CanonicalSymbolId, usize)]) -> Vec<super::LoanId> {
        reads
            .iter()
            .filter_map(|(_, node)| match self.graph.nodes.get(*node)?.event {
                Event::Access {
                    through: Some(loan),
                    access: Access::Read,
                    ..
                } => Some(loan),
                _ => None,
            })
            .collect()
    }

    /// Parentheses preserve the callable value and its capture identity; other wrappers keep their own evaluation.
    pub(in crate::typechecker::ownership_contracts::source) fn closure_input_expression(
        expression: &Spanned<Expr>,
    ) -> &Spanned<Expr> {
        match &expression.node {
            Expr::Paren(inner) => Self::closure_input_expression(inner),
            _ => expression,
        }
    }
}
