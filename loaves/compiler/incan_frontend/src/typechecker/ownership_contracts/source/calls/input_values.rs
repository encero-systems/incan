//! Call inputs either lend a checked place or evaluate one value whose dependencies live through the invocation.

use super::super::retained_results::RetainedResult;
use super::{Builder, Expr, Path, Permission, Place, Root, Span, Spanned, Unavailable};
use crate::symbols::ResolvedType;

impl Builder<'_> {
    /// Evaluate fresh storage for an inferred callable slot. The slot may borrow or take ownership of the
    /// temporary, which represents neither a caller-owned place nor a value carrying a retained loan.
    pub(in crate::typechecker::ownership_contracts::source) fn evaluate_independent_callable_argument(
        &mut self,
        expression: &Spanned<Expr>,
        incoming: Vec<usize>,
    ) -> Result<RetainedResult, Unavailable> {
        let value = self.evaluate_input_value(expression, incoming, true)?;
        if !value.loans.is_empty() {
            return Err(Unavailable {
                span: expression.span,
                reason: "an inferred callable input cannot take a value retaining a loan".into(),
            });
        }
        Ok(value)
    }

    /// Whether a local needs the stored-environment route. Borrow identities while selecting it; unrelated
    /// calls neither copy their incoming CFG edges nor allocate a retained value.
    pub(super) fn stored_callable_callee(&self, callee: &Spanned<Expr>) -> bool {
        matches!(callee.node, Expr::Ident(_))
            && !self.graph.dependent_locals.is_empty()
            && self
                .checker
                .type_info
                .resolved_identity(callee.span)
                .is_some_and(|identity| {
                    !self.closures.contains_key(identity) && self.graph.dependent_locals.contains_key(identity)
                })
    }

    /// Evaluate a prospective value input once. Only checked result relations may carry loans out of evaluation.
    pub(in crate::typechecker::ownership_contracts::source) fn evaluate_input_value(
        &mut self,
        expression: &Spanned<Expr>,
        incoming: Vec<usize>,
        consume: bool,
    ) -> Result<RetainedResult, Unavailable> {
        self.evaluate_call_value(expression, incoming, consume)
            .map(|(value, _)| value)
    }

    /// Evaluate a temporary value or a direct view once. Only direct views lend the original place when the
    /// enclosing slot is borrowed. Owned carriers keep the recorded loans without becoming aliases.
    fn evaluate_call_value(
        &mut self,
        expression: &Spanned<Expr>,
        incoming: Vec<usize>,
        consume: bool,
    ) -> Result<(RetainedResult, Option<Path>), Unavailable> {
        let value = |incoming, loans| (RetainedResult { incoming, loans }, None);
        if self.checker.type_info.immutable_ownership_value(expression) {
            return Ok(value(incoming, Vec::new()));
        }
        if let Some(result) = self.retained_result(expression, incoming.clone(), false)? {
            return Ok((result, None));
        }
        if let Some(view) = self.view_source(expression)? {
            let (incoming, path) = self.evaluate_view_source(expression, view, incoming)?;
            return Ok((
                RetainedResult {
                    incoming,
                    loans: path.through.into_iter().collect(),
                },
                Some(path),
            ));
        }
        if matches!(expression.node, Expr::Field(..) | Expr::Index(..))
            && let Some((incoming, path)) = self.projected_view_place(expression, incoming.clone())?
        {
            return Ok((
                RetainedResult {
                    incoming,
                    loans: path.through.into_iter().collect(),
                },
                Some(path),
            ));
        }
        if let Some(result) = self.retained_projection(expression, incoming.clone())? {
            return Ok((result, None));
        }
        if let Some(relation) = self.call_relation(expression)? {
            if !relation.component.is_empty() && relation.carried.is_none() {
                let (incoming, loans) = self.evaluate_aggregate_view_call(expression, relation, incoming)?;
                return Ok(value(incoming, loans));
            }
            if relation.component.is_empty() && relation.carried.is_some() {
                let (incoming, path) = self.evaluate_view_call(expression, relation, incoming)?;
                return Ok(value(incoming, path.through.into_iter().collect()));
            }
        }
        if let Some(relation) = self.owned_relation(expression)? {
            let (incoming, path) = self.evaluate_view_call(expression, relation, incoming)?;
            return Ok(value(incoming, path.through.into_iter().collect()));
        }
        if let Some(slot) = self.generic_result_slot(expression) {
            return self
                .evaluate_generic_result(expression, slot, incoming)
                .map(|result| (result, None));
        }
        if let Some(relation) = self.native_result_relation(expression)? {
            let (incoming, loans) = self.evaluate_native_input(expression, &relation, incoming)?;
            let place = match loans.as_slice() {
                [loan] if relation.holds_direct_loan() => Some(Path {
                    place: self.graph.loans[loan.0].source.clone(),
                    through: Some(*loan),
                }),
                _ => None,
            };
            return Ok((RetainedResult { incoming, loans }, place));
        }
        let ty = self.checker.type_info.expr_type(expression.span).ok_or(Unavailable {
            span: expression.span,
            reason: "call input has no checked type".into(),
        })?;
        if (matches!(ty, ResolvedType::Function(..)) && matches!(expression.node, Expr::Closure(..)))
            || self.bound_method_value(expression)
        {
            return self
                .inline_closure_input(expression, incoming)
                .map(|result| (result, None));
        }
        if let Some(closure) = self.closure_local(expression) {
            let loans = self.closures[&closure]
                .borrowed
                .iter()
                .filter_map(|path| path.through)
                .collect();
            return Ok(value(self.expression(expression, incoming, false)?, loans));
        }
        if !self.graph.dependent_locals.is_empty()
            && let Some(place) = self.optional_place(expression)?
        {
            let loans = self.graph.stored_dependencies(&place.place);
            if !loans.is_empty() {
                let loans = loans.to_vec();
                return Ok(value(self.expression(expression, incoming, consume)?, loans));
            }
        }
        if (self.checker.type_holds_borrow(ty) || self.checker.type_holds_source_storage_loan(ty))
            && !self
                .checker
                .native_result_is_independent(super::super::super::builtins::view_call(expression).span)
        {
            return Err(Unavailable {
                span: expression.span,
                reason: "call input value has no checked retained source".into(),
            });
        }
        self.expression(expression, incoming, consume)
            .map(|incoming| value(incoming, Vec::new()))
    }

    /// Lend the input's checked place or give its evaluated value storage bounded by this call. A direct view
    /// still lends its source place. A temporary holding a dependent value keeps the value's loans separately.
    pub(in crate::typechecker::ownership_contracts::source) fn borrowed_call_input(
        &mut self,
        expression: &Spanned<Expr>,
        invocation: Span,
        incoming: Vec<usize>,
    ) -> Result<(Path, RetainedResult), Unavailable> {
        let evaluated = |incoming| RetainedResult {
            incoming,
            loans: Vec::new(),
        };
        if let Some(path) = self.optional_place(expression)? {
            return Ok((path, evaluated(self.evaluate_place(expression, incoming)?)));
        }
        let (value, view) = self.evaluate_call_value(expression, incoming, true)?;
        match view {
            Some(path) => Ok((path, evaluated(value.incoming))),
            None => Ok((self.call_temporary(expression.span, invocation), value)),
        }
    }

    /// Give an evaluated value distinct storage available only to its consuming invocation.
    pub(super) fn call_temporary(&mut self, expression: Span, invocation: Span) -> Path {
        let root = Root::Temporary {
            owner: self.owner.clone(),
            expression,
            invocation,
        };
        self.graph.permissions.insert(
            root.clone(),
            Permission {
                exclusive: true,
                writable: true,
                transferable: true,
                caller_visible: false,
            },
        );
        Path {
            place: Place {
                root,
                projection: Vec::new(),
            },
            through: None,
        }
    }
}
