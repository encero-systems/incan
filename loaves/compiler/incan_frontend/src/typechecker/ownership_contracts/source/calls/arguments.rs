/// Call arguments: each argument is evaluated by its selected slot, mutable and fresh ordinary arguments are
/// recognized, and a closed enum parameter's argument is classified. Included by `calls.rs` so the methods stay in
/// its module.
/// Materialized source input, or an ordinary slot left for passing-mode settlement.
enum ArgumentEvaluation {
    Selected(Vec<usize>, Option<LoanId>),
    /// A returned view accessed as its source place, which the invocation records as the argument's source.
    ViewPlace(Vec<usize>, Place),
    Inferred(Vec<usize>),
}

impl Builder<'_> {
    /// Evaluate one argument according to its selected slot. A borrowed place is evaluated once before taking its
    /// loan; an explicit ownership request constrains even an otherwise ordinary source binding. Unresolved
    /// duckborrow or ordinary mutable adapters refuse rather than cloning or guessing an access mode.
    fn call_argument(
        &mut self,
        expression: &Spanned<Expr>,
        parameter: &CallableParam,
        mode: Option<OwnershipMode>,
        ordinary_argument: Option<super::value_uses::OrdinaryArgumentKind>,
        closed_enum_parameter_observer: bool,
        selected_result_map_err: bool,
        accepts_fresh_inferred: bool,
        invocation: Span,
        incoming: Vec<usize>,
    ) -> Result<ArgumentEvaluation, Unavailable> {
        let ordinary_callee = matches!(ordinary_argument, Some(super::value_uses::OrdinaryArgumentKind::Direct));
        match mode {
            Some(OwnershipMode::Borrowed | OwnershipMode::BorrowedMut) => {
                let (source, incoming) = self.borrowed_input_source(expression, invocation, incoming)?;
                let loan = self.call_loan(
                    source,
                    mode == Some(OwnershipMode::BorrowedMut),
                    parameter.is_mut,
                    expression.span,
                );
                Ok(ArgumentEvaluation::Selected(
                    self.event(incoming, Event::Borrow(loan), expression.span),
                    Some(loan),
                ))
            }
            Some(OwnershipMode::Owned) => {
                // A returned view is its source place under the view's loan, as a bound view is: taking it moves
                // through that loan, which the loan does not grant (RFC 164: owned materialization stays explicit).
                if let Some(view) = self.view_source(expression)? {
                    return self
                        .access_view_argument(expression, view, Access::Move, incoming)
                        .map(|(outgoing, place)| ArgumentEvaluation::ViewPlace(outgoing, place));
                }
                // The entry `setdefault` returns is a view of the stored value under the call's exclusive loan, so
                // taking it moves through that loan too.
                if let Some((path, incoming)) = self.setdefault_receiver(expression, &incoming)? {
                    let outgoing = self.event(
                        incoming,
                        Event::Access {
                            place: path.place.clone(),
                            access: Access::Move,
                            through: path.through,
                        },
                        expression.span,
                    );
                    return Ok(ArgumentEvaluation::ViewPlace(outgoing, path.place));
                }
                if let Some(source) = self.optional_place(expression)? {
                    self.constrained.insert(source.place.root);
                }
                self.expression(expression, incoming, true)
                    .map(|outgoing| ArgumentEvaluation::Selected(outgoing, None))
            }
            // A returned view is its source place: a plain slot, or a scalar `mut` slot that changes only its own
            // copy, reads that place under the view's result loan, which ends with this argument's read.
            None if ordinary_callee
                && (!parameter.is_mut || self.copy_value(&parameter.ty))
                && let Some(view) = self.view_source(expression)?
                && self.argument_supplies_copy(expression) =>
            {
                self.access_view_argument(expression, view, Access::Read, incoming)
                    .map(|(outgoing, place)| ArgumentEvaluation::ViewPlace(outgoing, place))
            }
            None if self.copy_value(&parameter.ty) && !parameter.is_mut => self
                .expression(expression, incoming, false)
                .map(|outgoing| ArgumentEvaluation::Selected(outgoing, None)),
            // A selected function item has no caller-owned storage or capture to check. The checked call already
            // validated its signature against the receiving Callable slot.
            None if ordinary_callee && self.is_direct_callable_value(expression, parameter) => {
                Ok(ArgumentEvaluation::Selected(incoming, None))
            }
            // `Result.map_err` invokes its one checked callback without retaining it. A capture-free closure literal
            // therefore evaluates no caller-owned storage; capturing callbacks still need the ordinary local-closure
            // route so their loans remain live through invocation.
            None if selected_result_map_err && self.capture_free_callback(expression, parameter) => Ok(
                ArgumentEvaluation::Selected(self.event(incoming, Event::Nothing, expression.span), None),
            ),
            // One exact canonical field may be taken from a selected dependency-free direct call result. This must
            // precede every fallible optional-place guard because its authenticated source shape is Field(Call), not
            // stored caller storage. Persist the outer value while evaluating only the inner invocation.
            None if ordinary_callee
                && !parameter.is_mut
                && let Some(plan) = self.classify_call_result_field_projection(expression, &parameter.ty) =>
            {
                self.apply_value_use(expression, plan, incoming)
                    .map(|outgoing| ArgumentEvaluation::Selected(outgoing, None))
            }
            // A fresh closed value has no caller-owned source to conflict with. Explicit boundaries and an ordinary
            // model constructor argument retain that checked independence without inventing a copy or loan.
            None if accepts_fresh_inferred
                && self.fresh_inferred_argument(expression, parameter, ordinary_callee)? =>
            {
                self.expression(expression, incoming, true)
                    .map(|outgoing| ArgumentEvaluation::Selected(outgoing, None))
            }
            // A private helper's ordinary slot may receive a fresh value whose checked type cannot hold a borrow.
            // Its expression still proves every nested element; stored and reference-carrying values stay refused.
            None if ordinary_callee && !parameter.is_mut && self.fresh_borrow_free_display(expression)? => self
                .expression(expression, incoming, true)
                .map(|outgoing| ArgumentEvaluation::Selected(outgoing, None)),
            // One exact whole mutable Local may be read into an ordinary mutable slot when its cloneable checked
            // value has no alias, loan, dependency or prior constraint. Mutation settlement remains authoritative;
            // this route invents neither an ownership transfer nor an input loan.
            None if self.mutable_ordinary_local_argument(expression, parameter, ordinary_callee)? => self
                .expression(expression, incoming, false)
                .map(|outgoing| ArgumentEvaluation::Selected(outgoing, None)),
            // A literal, variant construction or independent projection on a temporary can supply an ordinary slot
            // without exposing a caller-owned source place.
            None if self.fresh_ordinary_argument(expression, parameter, ordinary_callee)? => self
                .expression(expression, incoming, false)
                .map(|outgoing| ArgumentEvaluation::Selected(outgoing, None)),
            // A checked whole enum Parameter is an observation, not a generic non-Copy transfer. This exact route
            // must precede current-source ordinary_move so a later constructor field may still consume the value.
            None if closed_enum_parameter_observer => self
                .expression(expression, incoming, false)
                .map(|outgoing| ArgumentEvaluation::Selected(outgoing, None)),
            // Current-source classification is the one authority for exact independent stored reads. Restored
            // records carry no classification and therefore retain the existing ordinary-argument refusal.
            None if !parameter.is_mut
                && let Some(kind) = ordinary_argument
                && let Some(plan) = self.classify_value_use(
                    expression,
                    super::value_uses::ValueUseContext::OrdinaryArgument(parameter, kind),
                )? =>
            {
                self.apply_value_use(expression, plan, incoming)
                    .map(|outgoing| ArgumentEvaluation::Selected(outgoing, None))
            }
            // A checked local or parameter, including a field-only path, may be observed by an immutable ordinary
            // helper while its body retains storage. An alias can supply that slot when the referent can be copied.
            None if ordinary_callee && !parameter.is_mut && self.observed_stored_binding(expression)? => self
                .expression(expression, incoming, false)
                .map(|outgoing| ArgumentEvaluation::Selected(outgoing, None)),
            _ => Ok(ArgumentEvaluation::Inferred(incoming)),
        }
    }

    /// Admit a selected immutable function item without caller-owned storage or a capture environment.
    fn is_direct_callable_value(&self, expression: &Spanned<Expr>, parameter: &CallableParam) -> bool {
        !parameter.is_mut
            && matches!(
                parameter.ty.stored_callable_signature().unwrap_or(&parameter.ty),
                ResolvedType::Function(..)
            )
            && self
                .checker
                .type_info
                .resolved_identity(expression.span)
                .is_some_and(|identity| identity.kind == incan_semantics_core::SemanticSourceTargetKind::Function)
            && self.checker.type_info.immutable_ownership_value(expression)
    }

    /// Whether an immutable slot receives a capture-free closure literal of exactly the parameter's checked type.
    fn capture_free_callback(&self, expression: &Spanned<Expr>, parameter: &CallableParam) -> bool {
        !parameter.is_mut
            && matches!(expression.node, Expr::Closure(..))
            && self.checker.type_info.expr_type(expression.span) == Some(&parameter.ty)
            && self
                .checker
                .closure_captures(expression.span)
                .is_some_and(|captures| captures.is_empty())
    }

    /// Whether an immutable slot receives a fresh value with no caller-owned source: a plain result, or an ordinary
    /// model constructor argument.
    fn fresh_inferred_argument(
        &mut self,
        expression: &Spanned<Expr>,
        parameter: &CallableParam,
        ordinary_callee: bool,
    ) -> Result<bool, Unavailable> {
        Ok(!parameter.is_mut
            && self.optional_place(expression)?.is_none()
            && (self
                .checker
                .type_info
                .expr_type(expression.span)
                .is_some_and(plain_result)
                || (ordinary_callee
                    && self
                        .checker
                        .type_info
                        .constructor_field_binding(expression.span)
                        .is_some())))
    }

    /// Whether an argument is a fresh list, tuple, set or dict display whose checked type cannot hold a borrow.
    fn fresh_borrow_free_display(&mut self, expression: &Spanned<Expr>) -> Result<bool, Unavailable> {
        Ok(self.optional_place(expression)?.is_none()
            && matches!(
                expression.node,
                Expr::List(_) | Expr::Tuple(_) | Expr::Set(_) | Expr::Dict(_)
            )
            && self
                .checker
                .type_info
                .expr_type(expression.span)
                .is_some_and(|ty| !self.checker.type_holds_borrow(ty) && !self.checker.type_holds_native_loan(ty)))
    }

    /// An ordinary immutable slot observes a stored local or parameter field. For a read through a loan, both the
    /// callee's shared route and a by-value route that can copy the referent leave that loan and its owner intact.
    fn observed_stored_binding(&mut self, expression: &Spanned<Expr>) -> Result<bool, Unavailable> {
        Ok(self.optional_place(expression)?.is_some_and(|path| {
            if path.through.is_some() {
                return self.argument_supplies_copy(expression);
            }
            path.place
                .projection
                .iter()
                .all(|projection| matches!(projection, Projection::Field(_)))
                && matches!(&path.place.root, Root::Binding(identity)
                    if identity.kind == incan_semantics_core::SemanticSourceTargetKind::Local
                        || (identity.kind == incan_semantics_core::SemanticSourceTargetKind::Parameter
                            && !path.place.projection.is_empty()))
        }))
    }

    /// Whether one ordinary mutable slot reads an exact whole cloneable mutable Local without taking ownership.
    fn mutable_ordinary_local_argument(
        &mut self,
        expression: &Spanned<Expr>,
        parameter: &CallableParam,
        ordinary_callee: bool,
    ) -> Result<bool, Unavailable> {
        if !ordinary_callee
            || !parameter.is_mut
            || !self.checker.is_clone_type(&parameter.ty)
            || self.checker.type_holds_borrow(&parameter.ty)
            || self.checker.type_holds_native_loan(&parameter.ty)
            || !self.checker.type_info.expr_type(expression.span).is_some_and(|actual| {
                super::super::projection::same_checked_value_type_in(&self.nominal_scope, actual, &parameter.ty)
            })
        {
            return Ok(false);
        }
        let Some(path) = self.optional_place(expression)? else {
            return Ok(false);
        };
        if path.through.is_some() || !path.place.projection.is_empty() {
            return Ok(false);
        }
        let Root::Binding(identity) = &path.place.root else {
            return Ok(false);
        };
        Ok(identity.kind == incan_semantics_core::SemanticSourceTargetKind::Local
            && !self.aliases.contains_key(identity)
            && !self.aliases.values().any(|alias| alias.place.root == path.place.root)
            && !self.borrowed_inputs.contains(&path.place.root)
            && !self.graph.local_loans.contains_key(identity)
            && !self.graph.dependent_locals.contains_key(identity)
            && !self.graph.owned_locals.contains_key(identity)
            && !self.constrained.contains(&path.place.root)
            && self
                .graph
                .permissions
                .get(&path.place.root)
                .is_some_and(|permission| permission.exclusive && permission.writable && permission.transferable))
    }

    /// Whether an immutable ordinary slot receives an exact fresh value without borrowing caller storage.
    pub(super) fn fresh_ordinary_argument(
        &mut self,
        expression: &Spanned<Expr>,
        parameter: &CallableParam,
        ordinary_callee: bool,
    ) -> Result<bool, Unavailable> {
        let literal = matches!(
            expression.node,
            Expr::Literal(Literal::Bytes(_) | Literal::String(_) | Literal::None)
        );
        let empty_option = matches!(expression.node, Expr::Literal(Literal::None)) && parameter.ty.is_option();
        let checked_variant = matches!(expression.node, Expr::Field(..) | Expr::MethodCall(..))
            && self
                .checker
                .type_info
                .resolved_identity(expression.span)
                .is_some_and(|identity| identity.kind == incan_semantics_core::SemanticSourceTargetKind::Variant)
            && matches!(&parameter.ty,
            ResolvedType::Named(owner) | ResolvedType::Generic(owner, _)
                if matches!(self.checker.lookup_type_info(owner), Some(TypeInfo::Enum(_)))
                    || super::super::projection::checked_nominal_identity_in(&self.nominal_scope, owner)
                        .is_some_and(|identity| {
                            identity.kind == incan_semantics_core::SemanticSourceTargetKind::Enum
                        }));
        let fresh_projection =
            super::call_results::call_result_projection(&self.checker.type_info, expression).is_some();
        if !literal && !checked_variant && !fresh_projection {
            return Ok(false);
        }
        if !ordinary_callee
            || parameter.is_mut
            || !self.checker.type_info.expr_type(expression.span).is_some_and(|actual| {
                super::super::projection::same_checked_value_type_in(&self.nominal_scope, actual, &parameter.ty)
                    || (empty_option && actual.is_option())
            })
            || self.checker.type_holds_borrow(&parameter.ty)
            || self.checker.type_holds_native_loan(&parameter.ty)
        {
            return Ok(false);
        }
        Ok(self.optional_place(expression)?.is_none())
    }

    /// Authenticate the only whole non-Copy Parameter observation currently retained by an ordinary inferred slot.
    fn closed_enum_parameter_argument(
        &mut self,
        expression: &Spanned<Expr>,
        parameter: &CallableParam,
        ordinary_callee: bool,
    ) -> Result<bool, Unavailable> {
        if !ordinary_callee || parameter.is_mut {
            return Ok(false);
        }
        let Some(path) = self.optional_place(expression)? else {
            return Ok(false);
        };
        if path.through.is_some()
            || !path.place.projection.is_empty()
            || !matches!(&path.place.root, Root::Binding(identity)
                if identity.kind == incan_semantics_core::SemanticSourceTargetKind::Parameter)
        {
            return Ok(false);
        }
        Ok(self.checker.type_info.expr_type(expression.span).is_some_and(|ty| {
            super::super::projection::same_checked_value_type_in(&self.nominal_scope, ty, &parameter.ty)
                && match &parameter.ty {
                    ResolvedType::Named(owner) | ResolvedType::Generic(owner, _) => {
                        matches!(self.checker.lookup_type_info(owner), Some(TypeInfo::Enum(_)))
                            || super::super::projection::checked_nominal_identity_in(&self.nominal_scope, owner)
                                .is_some_and(|identity| {
                                    identity.kind == incan_semantics_core::SemanticSourceTargetKind::Enum
                                })
                    }
                    _ => false,
                }
                && !self.checker.type_holds_borrow(ty)
                && !self.checker.type_holds_native_loan(ty)
        }))
    }
}
