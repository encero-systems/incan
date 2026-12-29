//! Returned-view and native-result call relations and their evaluated source places.

use super::super::retained_results::RetainedResult;
use super::super::{
    Access, Builder, Event, LoanId, LoanKind, OwnershipMode, Path, Place, Projection, Root, SourceSlot, Unavailable,
    ViewRelation, ViewSource, error_view_try,
};
use crate::ast::{Expr, Receiver, Spanned};
use crate::typechecker::ownership_contracts::{InputCallKind, builtins, native};
use crate::typechecker::type_info::CheckedCallTarget;
use incan_semantics_core::IncanInputAccess;

impl Builder<'_> {
    /// Select the checked generic source slot without evaluating the call or its inputs.
    pub(in crate::typechecker::ownership_contracts::source) fn generic_result_slot(
        &self,
        expression: &Spanned<Expr>,
    ) -> Option<SourceSlot> {
        self.checker
            .type_info
            .retained_generic_result_source(builtins::view_call(expression).span)
            .cloned()
    }

    /// Evaluate a result whose checked generic argument carries an existing input loan. The call's temporary
    /// receiver or argument borrow ends with the invocation. Only the loans already stored in that input survive.
    pub(in crate::typechecker::ownership_contracts::source) fn evaluate_generic_result(
        &mut self,
        expression: &Spanned<Expr>,
        slot: SourceSlot,
        incoming: Vec<usize>,
    ) -> Result<RetainedResult, Unavailable> {
        let call = builtins::view_call(expression);
        let unavailable = || Unavailable {
            span: call.span,
            reason: "generic result input has no stored source dependency".into(),
        };
        let mut incoming = self.apply_result_invocation(call, incoming, "generic result needs a checked call")?;
        let invocation = self.graph.invocations.get(&call.span).ok_or_else(unavailable)?;
        let stored = match slot {
            SourceSlot::Receiver if !invocation.receiver_dependencies.is_empty() => {
                invocation.receiver_dependencies.as_slice()
            }
            SourceSlot::Receiver => invocation
                .receiver
                .and_then(|id| self.graph.loans.get(id.0))
                .map(|loan| self.graph.stored_dependencies(&loan.source))
                .ok_or_else(unavailable)?,
            SourceSlot::Parameter(slot) => invocation
                .arguments
                .iter()
                .find(|argument| argument.slot == slot)
                .map(|argument| {
                    if argument.dependencies.is_empty() {
                        argument
                            .source
                            .as_ref()
                            .map_or(&[] as &[LoanId], |place| self.graph.stored_dependencies(place))
                    } else {
                        argument.dependencies.as_slice()
                    }
                })
                .ok_or_else(unavailable)?,
        };
        if stored.is_empty() {
            if self.checker.type_info.expr_type(expression.span).is_some_and(|ty| {
                (super::super::retained_results::holds_lazy_reader(ty) && !self.checker.type_holds_borrow(ty))
                    || matches!(ty, crate::symbols::ResolvedType::Function(..))
            }) {
                return Ok(RetainedResult {
                    incoming,
                    loans: Vec::new(),
                });
            }
            return Err(unavailable());
        }
        let mut loans = Vec::with_capacity(stored.len());
        for parent in stored.to_vec() {
            let source = self.graph.loans.get(parent.0).ok_or_else(unavailable)?;
            let path = Path {
                place: source.source.clone(),
                through: Some(parent),
            };
            let loan = self.call_loan(path, source.kind == LoanKind::Exclusive, source.writable, call.span);
            incoming = self.event(incoming, Event::Borrow(loan), call.span);
            loans.push(loan);
        }
        Ok(RetainedResult { incoming, loans })
    }

    /// The place view an expression produces: a selected call returning a direct view, or `?` taking a carried view
    /// out of its `Result` or `Option` success payload. A call returning a carried view is itself a carrier value, not
    /// a place. `?` on a call whose error carries the view would pass that view on out of this body, and `?` in a body
    /// whose own error carries its view would return another error; neither executes yet.
    pub(in crate::typechecker::ownership_contracts::source) fn view_relation(
        &self,
        expression: &Spanned<Expr>,
    ) -> Result<Option<ViewRelation>, Unavailable> {
        match &expression.node {
            Expr::Paren(inner) => self.view_relation(inner),
            Expr::Try(inner) => match self.call_relation(inner)? {
                Some(relation) if relation.carried == Some(1) => Err(Unavailable {
                    span: expression.span,
                    reason: "`?` passing on an error that carries a view".into(),
                }),
                _ if self.view_carried == Some(1) => Err(error_view_try(expression.span)),
                Some(relation) if relation.carried == Some(0) => Ok(Some(ViewRelation {
                    carried: None,
                    ..relation
                })),
                _ => Ok(None),
            },
            _ => Ok(self
                .call_relation(expression)?
                .filter(|relation| relation.component.is_empty())),
        }
    }

    /// The place view an expression produces, from a call as `view_relation` selects it or from `?` on a local still
    /// holding a carried call. `?` on such a local takes the view out as `?` on the call does.
    pub(in crate::typechecker::ownership_contracts::source) fn view_source(
        &self,
        expression: &Spanned<Expr>,
    ) -> Result<Option<ViewSource>, Unavailable> {
        if let Some(relation) = self.view_relation(expression)? {
            return Ok(Some(ViewSource::Call(relation)));
        }
        match &expression.node {
            Expr::Paren(inner) => self.view_source(inner),
            Expr::Try(inner) => {
                let Some((identity, carrier)) = self.bound_carrier(inner) else {
                    return Ok(None);
                };
                if carrier.payload != 0 {
                    return Err(Unavailable {
                        span: expression.span,
                        reason: "`?` passing on an error that carries a view".into(),
                    });
                }
                if self.view_carried == Some(1) {
                    return Err(error_view_try(expression.span));
                }
                Ok((!carrier.stores_reference).then_some(ViewSource::Carrier(identity)))
            }
            _ => Ok(None),
        }
    }

    /// Evaluate the place view `view_source` selected, then borrow the caller's place under its result loan.
    pub(in crate::typechecker::ownership_contracts::source) fn evaluate_view_source(
        &mut self,
        expression: &Spanned<Expr>,
        source: ViewSource,
        incoming: Vec<usize>,
    ) -> Result<(Vec<usize>, Path), Unavailable> {
        match (source, &expression.node) {
            (ViewSource::Call(relation), _) => self.evaluate_view_call(expression, relation, incoming),
            (source @ ViewSource::Carrier(_), Expr::Paren(inner)) => self.evaluate_view_source(inner, source, incoming),
            (ViewSource::Carrier(identity), Expr::Try(inner)) => self.take_bound_view(inner, identity, incoming),
            (ViewSource::Carrier(_), _) => Err(Unavailable {
                span: expression.span,
                reason: "bound carried view needs `?` or a match to take the view out".into(),
            }),
        }
    }

    /// Access a returned view passed as an argument as its substituted source place, through the view's result loan.
    /// The view call takes that loan and it ends with this one access, as the access of a place argument ends its
    /// use of the place. A read observes the place; a move is what an `Owned[T]` slot asks, which the loan does not
    /// grant, so the conflict analysis refuses it as it refuses a bound view. Returns the access event's outgoing
    /// edge and the place, which the invocation records as the argument's source; refuses when the view cannot be
    /// evaluated as a place.
    pub(in crate::typechecker::ownership_contracts::source) fn access_view_argument(
        &mut self,
        expression: &Spanned<Expr>,
        view: ViewSource,
        access: Access,
        incoming: Vec<usize>,
    ) -> Result<(Vec<usize>, Place), Unavailable> {
        let (incoming, path) = self.evaluate_view_source(expression, view, incoming)?;
        let outgoing = self.event(
            incoming,
            Event::Access {
                place: path.place.clone(),
                access,
                through: path.through,
            },
            expression.span,
        );
        Ok((outgoing, path.place))
    }

    /// The returned view relation of a selected call itself, direct or carried, read from its callee's contract
    /// without its body. Await and grouping preserve the selected call's relationship.
    pub(in crate::typechecker::ownership_contracts::source) fn call_relation(
        &self,
        expression: &Spanned<Expr>,
    ) -> Result<Option<ViewRelation>, Unavailable> {
        let expression = builtins::view_call(expression);
        match &expression.node {
            Expr::Call(..) | Expr::MethodCall(..) => {}
            Expr::Field(..)
                if self
                    .checker
                    .type_info
                    .computed_property_access(expression.span)
                    .is_some() => {}
            _ => return Ok(None),
        }
        let span = expression.span;
        let Some(call) = self.checker.type_info.protocols.explicit_input_calls.get(&span) else {
            return Ok(None);
        };
        let refusal = |reason: &'static str| Unavailable {
            span,
            reason: reason.into(),
        };
        let contract = self.selected_call_contract(call).map_err(refusal)?;
        if self.prospective && builtins::selects_mutable_option_payload(&self.checker.type_info, span) {
            return Ok(Some(ViewRelation {
                exclusive: true,
                slot: SourceSlot::Receiver,
                fields: Vec::new(),
                component: Vec::new(),
                carried: Some(0),
            }));
        }
        Ok(crate::ownership_metadata::returned_view(contract)
            .map_err(refusal)?
            .map(|view| ViewRelation {
                exclusive: view.access == IncanInputAccess::Exclusive,
                slot: view.source.slot.clone(),
                fields: view.source.fields.clone(),
                component: view.component.to_vec(),
                carried: view.carried,
            }))
    }

    /// The retained dependency declared by a selected top-level `Owned[T] from source` result. Its source input
    /// determines whether the result keeps shared or exclusive access; the owned result itself is ordinary value
    /// storage, not an alias of that source.
    pub(in crate::typechecker::ownership_contracts::source) fn owned_relation(
        &self,
        expression: &Spanned<Expr>,
    ) -> Result<Option<ViewRelation>, Unavailable> {
        let expression = builtins::view_call(expression);
        if !matches!(expression.node, Expr::Call(..) | Expr::MethodCall(..)) {
            return Ok(None);
        }
        let span = expression.span;
        let Some(call) = self.checker.type_info.protocols.explicit_input_calls.get(&span) else {
            return Ok(None);
        };
        let refusal = |reason: &'static str| Unavailable {
            span,
            reason: reason.into(),
        };
        let contract = self.selected_call_contract(call).map_err(refusal)?;
        let Some((_, source)) = crate::ownership_metadata::owned_result_source(contract).map_err(refusal)? else {
            return Ok(None);
        };
        let exclusive = match source.slot {
            SourceSlot::Receiver => call.receiver == Some(Receiver::Mutable),
            SourceSlot::Parameter(slot) => contract
                .and_then(|contract| {
                    contract
                        .modes
                        .iter()
                        .find(|mode| mode.component.parameter == Some(slot) && mode.component.children.is_empty())
                })
                .is_some_and(|mode| mode.mode == OwnershipMode::BorrowedMut),
        };
        Ok(Some(ViewRelation {
            exclusive,
            slot: source.slot.clone(),
            fields: source.fields.clone(),
            component: Vec::new(),
            carried: None,
        }))
    }

    /// The exact retained owners of a native call result, including a builtin carrier payload when one holds the
    /// borrowed value. Static results return an empty source set and need no caller-owned loan.
    pub(in crate::typechecker::ownership_contracts::source) fn native_result_relation(
        &self,
        expression: &Spanned<Expr>,
    ) -> Result<Option<native::NativeResultDependencies>, Unavailable> {
        let expression = builtins::view_call(expression);
        if !matches!(expression.node, Expr::Call(..) | Expr::MethodCall(..)) {
            return Ok(None);
        }
        let is_native = self
            .checker
            .type_info
            .protocols
            .explicit_input_calls
            .get(&expression.span)
            .is_some_and(|call| call.kind == InputCallKind::Native);
        if !is_native && !self.checker.ordinary_borrowed_result(expression.span) {
            return Ok(None);
        }
        self.checker
            .native_result_dependencies(expression.span)
            .map_err(|reason| Unavailable {
                span: expression.span,
                reason,
            })
    }

    /// Evaluate a native call once, then retain one result loan for every rustc-proven caller-owned input. The
    /// invocation's temporary loans end with the call; each result loan starts from the same admitted source place.
    pub(in crate::typechecker::ownership_contracts::source) fn evaluate_native_result(
        &mut self,
        expression: &Spanned<Expr>,
        relation: &native::NativeResultDependencies,
        incoming: Vec<usize>,
    ) -> Result<(Vec<usize>, Vec<LoanId>), Unavailable> {
        self.evaluate_native_result_loans(expression, relation, incoming, false)
    }

    /// Keep a direct native result loan while its value is used as another input in the same statement.
    pub(super) fn evaluate_native_input(
        &mut self,
        expression: &Spanned<Expr>,
        relation: &native::NativeResultDependencies,
        incoming: Vec<usize>,
    ) -> Result<(Vec<usize>, Vec<LoanId>), Unavailable> {
        self.evaluate_native_result_loans(
            expression,
            relation,
            incoming,
            self.prospective && relation.holds_direct_loan(),
        )
    }

    /// Retain the checked native source loans. Only an enclosing input evaluation can keep a direct call
    /// temporary live. A binding or returned value requires storage that survives that evaluation.
    fn evaluate_native_result_loans(
        &mut self,
        expression: &Spanned<Expr>,
        relation: &native::NativeResultDependencies,
        incoming: Vec<usize>,
        temporary_inputs: bool,
    ) -> Result<(Vec<usize>, Vec<LoanId>), Unavailable> {
        let expression = builtins::view_call(expression);
        let span = expression.span;
        let incoming =
            self.apply_result_invocation(expression, incoming, "native borrowed result needs a checked call")?;
        let invocation = self.graph.invocations.get(&span).cloned().ok_or(Unavailable {
            span,
            reason: "native borrowed result has no checked invocation".into(),
        })?;
        let mut incoming = incoming;
        let mut retained = Vec::with_capacity(relation.sources.len());
        for source in &relation.sources {
            let invocation_loans = match source {
                SourceSlot::Receiver => invocation
                    .receiver
                    .into_iter()
                    .chain(invocation.receiver_dependencies.iter().copied())
                    .collect::<Vec<_>>(),
                SourceSlot::Parameter(slot) => invocation
                    .arguments
                    .iter()
                    .find(|argument| argument.slot == *slot)
                    .into_iter()
                    .flat_map(|argument| argument.loan.into_iter().chain(argument.dependencies.iter().copied()))
                    .collect(),
            };
            if invocation_loans.is_empty() {
                let input = match source {
                    SourceSlot::Receiver => "its receiver".to_string(),
                    SourceSlot::Parameter(slot) => format!("argument {}", slot + 1),
                };
                return Err(Unavailable {
                    span,
                    reason: format!("native call `{}` has no checked loan for {input}", relation.call),
                });
            }
            for invocation_loan in invocation_loans {
                let base = self.graph.loans.get(invocation_loan.0).cloned().ok_or(Unavailable {
                    span,
                    reason: "native borrowed result source is not an admitted borrowed input".into(),
                })?;
                if matches!(base.source.root, Root::Temporary { .. }) && !temporary_inputs {
                    return Err(Unavailable {
                        span,
                        reason: format!("native call `{}` returns a borrow of temporary storage", relation.call),
                    });
                }
                let exclusive = base.kind == LoanKind::Exclusive;
                let loan = self.call_loan(
                    Path {
                        place: base.source,
                        through: base.parent,
                    },
                    exclusive,
                    base.writable,
                    span,
                );
                incoming = self.event(incoming, Event::Borrow(loan), span);
                retained.push(loan);
            }
        }
        Ok((incoming, retained))
    }

    /// Evaluate a call that returns a view, then borrow the substituted place: the invocation's receiver or
    /// argument source with the declared fields. The invocation's own loans cover the whole input during the call
    /// and end with it; afterwards only the narrower result loan stays live, under the source's parent loan.
    pub(in crate::typechecker::ownership_contracts::source) fn evaluate_view_call(
        &mut self,
        expression: &Spanned<Expr>,
        relation: ViewRelation,
        incoming: Vec<usize>,
    ) -> Result<(Vec<usize>, Path), Unavailable> {
        let span = expression.span;
        let aggregate = !relation.component.is_empty();
        match &expression.node {
            // `?` continues on the carried view's place; its error path leaves the body carrying no loan.
            Expr::Paren(inner) | Expr::Try(inner) => {
                return self.evaluate_view_call(inner, relation, incoming);
            }
            Expr::Surface(surface) if builtins::awaited(surface).is_some() => {
                let awaited = builtins::awaited(surface).ok_or(Unavailable {
                    span,
                    reason: "await has no returned-view expression".into(),
                })?;
                let call = builtins::view_call(awaited);
                self.awaited.insert(call.span);
                return self.evaluate_view_call(awaited, relation, incoming);
            }
            _ => {}
        }
        let incoming =
            self.apply_result_invocation(expression, incoming, "returned view call needs a checked callee")?;
        let invocation = self.graph.invocations.get(&span).ok_or(Unavailable {
            span,
            reason: "returned view call has no checked invocation".into(),
        })?;
        let base = match relation.slot {
            SourceSlot::Receiver => invocation.receiver,
            SourceSlot::Parameter(slot) => invocation
                .arguments
                .iter()
                .find(|argument| argument.slot == slot)
                .and_then(|argument| argument.loan),
        }
        .and_then(|loan| self.graph.loans.get(loan.0))
        .cloned()
        .ok_or(Unavailable {
            span,
            reason: "returned view source was not borrowed by its invocation".into(),
        })?;
        if matches!(base.source.root, Root::Temporary { .. }) && !aggregate {
            return Err(Unavailable {
                span,
                reason: "a returned view of a temporary cannot outlive its invocation".into(),
            });
        }
        let mut place = base.source;
        place
            .projection
            .extend(relation.fields.into_iter().map(Projection::Field));
        let loan = self.call_loan(
            Path {
                place: place.clone(),
                through: base.parent,
            },
            relation.exclusive,
            relation.exclusive,
            span,
        );
        let incoming = self.event(incoming, Event::Borrow(loan), span);
        Ok((
            incoming,
            Path {
                place,
                through: Some(loan),
            },
        ))
    }

    /// Evaluate the invocation selected by checking before retaining its result loans.
    ///
    /// Bracketed generic calls borrow through the declaration or receiver that checking selected. Indexing used
    /// as a callable value keeps its separate access rules.
    fn apply_result_invocation(
        &mut self,
        expression: &Spanned<Expr>,
        incoming: Vec<usize>,
        missing_callee: &'static str,
    ) -> Result<Vec<usize>, Unavailable> {
        let unavailable = || Unavailable {
            span: expression.span,
            reason: missing_callee.into(),
        };
        if let Expr::Field(receiver, _) = &expression.node
            && self
                .checker
                .type_info
                .computed_property_access(expression.span)
                .is_some()
        {
            return self.apply_call(Some(receiver), &[], expression.span, incoming);
        }
        let arguments = match &expression.node {
            Expr::Call(_, _, arguments) | Expr::MethodCall(_, _, _, arguments) => arguments,
            _ => return Err(unavailable()),
        };
        let receiver = match self.checker.type_info.checked_expr_call_target(&expression.node) {
            Some(CheckedCallTarget::Method(receiver, _)) => Some(receiver),
            Some(CheckedCallTarget::Direct(callee)) if matches!(callee.node, Expr::Ident(_)) => None,
            _ => return Err(unavailable()),
        };
        self.apply_call(receiver, arguments, expression.span, incoming)
    }

    /// Evaluate an aggregate returned view and retain both its immediate source storage and every dependency stored
    /// by that source value. A cursor borrowing a selection therefore keeps the selection local alive and carries
    /// the selection's graph loan forward; neither dependency may be reconstructed from the nominal field shape.
    pub(in crate::typechecker::ownership_contracts::source) fn evaluate_aggregate_view_call(
        &mut self,
        expression: &Spanned<Expr>,
        relation: ViewRelation,
        incoming: Vec<usize>,
    ) -> Result<(Vec<usize>, Vec<LoanId>), Unavailable> {
        let source_slot = relation.slot.clone();
        let (mut incoming, path) = self.evaluate_view_call(expression, relation, incoming)?;
        let direct = path.through.ok_or(Unavailable {
            span: expression.span,
            reason: "aggregate view has no retained source loan".into(),
        })?;
        let call = builtins::view_call(expression);
        let invocation = self.graph.invocations.get(&call.span).ok_or(Unavailable {
            span: call.span,
            reason: "aggregate view call has no checked invocation".into(),
        })?;
        let source = match &source_slot {
            SourceSlot::Receiver => invocation.receiver,
            SourceSlot::Parameter(slot) => invocation
                .arguments
                .iter()
                .find(|argument| argument.slot == *slot)
                .and_then(|argument| argument.loan),
        }
        .and_then(|loan| self.graph.loans.get(loan.0))
        .ok_or(Unavailable {
            span: call.span,
            reason: "aggregate view source was not borrowed by its invocation".into(),
        })?;
        let dependencies = match &source.source.root {
            Root::Binding(root) => self.graph.dependent_locals.get(root).cloned().unwrap_or_default(),
            Root::Temporary { .. } if source_slot == SourceSlot::Receiver => invocation.receiver_dependencies.clone(),
            Root::Temporary { .. } | Root::DeferredEnvironment { .. } => Vec::new(),
        };
        let mut loans = vec![direct];
        for dependency in dependencies {
            let (next, _, loan) = self.carry_dependency(dependency, call.span, incoming)?;
            incoming = next;
            loans.push(loan);
        }
        Ok((incoming, loans))
    }

    /// Recover the substituted source place of an already evaluated view call without creating another result loan.
    /// Aggregate-return validation uses this after ordinary value evaluation so its graph matches the stored value's
    /// execution while still proving the declaration's exact `from` relationship.
    pub(in crate::typechecker::ownership_contracts::source) fn evaluated_view_call_place(
        &self,
        expression: &Spanned<Expr>,
        relation: &ViewRelation,
    ) -> Result<Place, Unavailable> {
        let expression = builtins::view_call(expression);
        let invocation = self.graph.invocations.get(&expression.span).ok_or(Unavailable {
            span: expression.span,
            reason: "aggregate view call has no checked invocation".into(),
        })?;
        let base = match relation.slot {
            SourceSlot::Receiver => invocation.receiver,
            SourceSlot::Parameter(slot) => invocation
                .arguments
                .iter()
                .find(|argument| argument.slot == slot)
                .and_then(|argument| argument.loan),
        }
        .and_then(|loan| self.graph.loans.get(loan.0))
        .ok_or(Unavailable {
            span: expression.span,
            reason: "aggregate view source was not borrowed by its invocation".into(),
        })?;
        let mut place = base.source.clone();
        place
            .projection
            .extend(relation.fields.iter().cloned().map(Projection::Field));
        Ok(place)
    }
}
