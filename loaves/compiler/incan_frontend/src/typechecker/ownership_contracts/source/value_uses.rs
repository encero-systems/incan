//! One current-source classification for stored reads, moves, materializations and independent call results.

use incan_lang::lang::types::collections::{self, CollectionTypeId};
use incan_lang::lang::types::ownership::OwnershipMode;
use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind};

use super::super::flow::{ResultMapErrUse, ValueUse, ValueUseAccess, ValueUseKind, ValueUseRole};
use super::{Builder, Path, ResolvedType, Root, Unavailable};
use crate::ast::{AssignmentStmt, BindingKind, CallArg, Expr, MatchArm, MatchBody, Pattern, PatternArg, Span, Spanned};
use crate::symbols::{CallableParam, TypeInfo};

mod call_results;

/// A checked argument whose inferred value use can be projected from current source.
#[derive(Clone, Copy)]
pub(super) enum OrdinaryArgumentKind {
    /// An ordinary direct declaration can observe or transfer the selected place.
    Direct,
    /// A fixed callable slot takes one whole local text value by value.
    CallbackText,
}

/// The source context that requests one value classification.
pub(super) enum ValueUseContext<'a> {
    /// A first unannotated local declaration may own one independently materialized value.
    LocalInitializer {
        assignment: &'a AssignmentStmt,
        destination: &'a CanonicalSymbolId,
        source: &'a Path,
    },
    /// One immutable ordinary slot observes or transfers its checked value.
    OrdinaryArgument(&'a CallableParam, OrdinaryArgumentKind),
    /// One exact constructor field stores the classified value.
    ConstructorField(&'a ResolvedType),
    /// One builtin aggregate element owns a fresh call result or a checked transferable place.
    AggregateElement(&'a ResolvedType),
    /// One selected builtin call observes a direct independent source-call result as its receiver.
    CallReceiver { invocation: Span, arguments: &'a [CallArg] },
    /// One inferred assignment extracts a single independent enum payload.
    MatchAssignment(&'a [Spanned<MatchArm>]),
}

/// A classification plan whose graph event is retained only after source evaluation succeeds.
pub(super) struct ValueUsePlan {
    kind: ValueUseKind,
    /// Exact invocation evaluated for a source-less result. It equals the classified span for whole calls and names
    /// the inner direct call for the one authenticated field projection.
    call_result: Option<Span>,
    independent_local: Option<CanonicalSymbolId>,
    match_payload: Option<CanonicalSymbolId>,
    result_map_err: Option<ResultMapErrUse>,
}

/// Whether a place reads through at least one element and otherwise only stored fields: a value the caller can copy
/// out without passing the parameter on.
fn element_field_path(projection: &[super::Projection]) -> bool {
    projection
        .iter()
        .any(|step| matches!(step, super::Projection::Element(_)))
        && projection.iter().all(|step| match step {
            super::Projection::Element(_) => true,
            super::Projection::Field(field) => field.kind == SemanticSourceTargetKind::Field,
            _ => false,
        })
}

impl Builder<'_> {
    /// Index formal-parameter reads once, without resolving names or visiting the event graph per value use. This
    /// selects where a plain value may need an independent copy; it never ends a loan or grants transfer permission.
    pub(super) fn index_parameter_reads(&mut self, body: &[Spanned<crate::ast::Statement>]) {
        if self.prospective {
            return;
        }
        for root in self.graph.permissions.keys() {
            if let Root::Binding(identity) = root
                && identity.kind == SemanticSourceTargetKind::Parameter
                && !self.declared_constrained_inputs.contains(root)
            {
                self.parameter_last_reads
                    .insert(identity.clone(), identity.declaration_span.start);
            }
        }
        if self.parameter_last_reads.is_empty() {
            return;
        }
        crate::ast_walk::any_spanned_expr_in_body(body, |_, span| {
            if let Some(identity) = self.checker.type_info.resolved_identity(span)
                && let Some(last) = self.parameter_last_reads.get_mut(identity)
            {
                *last = (*last).max(span.start);
            }
            false
        });
    }

    /// Compare two checked value types through the nominal scope this builder retained.
    pub(super) fn same_source_value_type(&self, actual: &ResolvedType, expected: &ResolvedType) -> bool {
        super::super::projection::same_checked_value_type_in(&self.nominal_scope, actual, expected)
    }

    /// Resolve a nominal spelling to its one canonical identity in the builder's retained nominal scope; `None` when it
    /// is unknown or ambiguous.
    fn source_nominal_identity(&self, name: &str) -> Option<&CanonicalSymbolId> {
        super::super::projection::checked_nominal_identity_in(&self.nominal_scope, name)
    }

    /// Classify one value from current checked source facts. The result is not persisted and grants no authority to a
    /// restored body; every supported context consumes this same read/move/call-result vocabulary.
    pub(super) fn classify_value_use(
        &mut self,
        value: &Spanned<Expr>,
        context: ValueUseContext<'_>,
    ) -> Result<Option<ValueUsePlan>, Unavailable> {
        match context {
            ValueUseContext::LocalInitializer {
                assignment,
                destination,
                source,
            } => Ok(self
                .independent_parameter_index(assignment, destination, source)
                .then(|| ValueUsePlan {
                    kind: ValueUseKind::Read,
                    call_result: None,
                    independent_local: Some(destination.clone()),
                    match_payload: None,
                    result_map_err: None,
                })),
            ValueUseContext::OrdinaryArgument(parameter, route) => {
                let direct = matches!(route, OrdinaryArgumentKind::Direct);
                let kind = if direct && self.immutable_projection_read(value, &parameter.ty, true) {
                    Some(ValueUseKind::Read)
                } else if direct && self.closed_call_result(value, &parameter.ty) {
                    Some(ValueUseKind::CallResult)
                } else if self.ordinary_move(value, parameter, route)? {
                    Some(
                        if !self.prospective && self.ordinary_value_copy(value, &parameter.ty)? {
                            ValueUseKind::Read
                        } else {
                            ValueUseKind::Move
                        },
                    )
                } else {
                    None
                };
                Ok(kind.map(|kind| ValueUsePlan {
                    kind,
                    call_result: (kind == ValueUseKind::CallResult).then_some(value.span),
                    independent_local: None,
                    match_payload: None,
                    result_map_err: None,
                }))
            }
            ValueUseContext::ConstructorField(expected) => {
                // A closure's captured invocation inputs own their stored projections. Ordinary constructors keep
                // their existing source-input admission; capture transfer does not grant another body that authority.
                let moves = if crate::closure_body::is_closure(&self.owner) {
                    self.aggregate_move(value, expected)?
                } else {
                    self.constructor_move(value, expected)?
                };
                let kind = if moves {
                    Some(if self.ordinary_value_copy(value, expected)? {
                        ValueUseKind::Read
                    } else {
                        ValueUseKind::Move
                    })
                } else if self.constructor_read(value, expected)? {
                    Some(ValueUseKind::Read)
                } else if self.closed_call_result(value, expected) {
                    Some(ValueUseKind::CallResult)
                } else {
                    None
                };
                Ok(kind.map(|kind| ValueUsePlan {
                    kind,
                    call_result: (kind == ValueUseKind::CallResult).then_some(value.span),
                    independent_local: None,
                    match_payload: None,
                    result_map_err: None,
                }))
            }
            ValueUseContext::AggregateElement(expected) => {
                let kind = if self.closed_call_result(value, expected) {
                    Some(ValueUseKind::CallResult)
                } else if self.aggregate_move(value, expected)? {
                    Some(if self.ordinary_value_copy(value, expected)? {
                        ValueUseKind::Read
                    } else {
                        ValueUseKind::Move
                    })
                } else {
                    None
                };
                Ok(kind.map(|kind| ValueUsePlan {
                    kind,
                    call_result: (kind == ValueUseKind::CallResult).then_some(value.span),
                    independent_local: None,
                    match_payload: None,
                    result_map_err: None,
                }))
            }
            ValueUseContext::CallReceiver { invocation, arguments } => Ok(self
                .closed_source_result_receiver(value, invocation, arguments)
                .map(|callback| ValueUsePlan {
                    kind: ValueUseKind::CallResult,
                    call_result: Some(value.span),
                    independent_local: None,
                    match_payload: None,
                    result_map_err: Some(ResultMapErrUse {
                        invocation,
                        receiver: value.span,
                        callback,
                    }),
                })),
            ValueUseContext::MatchAssignment(arms) => {
                Ok(self.match_payload(value, arms)?.map(|(payload, copied)| ValueUsePlan {
                    kind: if copied { ValueUseKind::Read } else { ValueUseKind::Move },
                    call_result: None,
                    independent_local: None,
                    match_payload: Some(payload),
                    result_map_err: None,
                }))
            }
        }
    }

    /// Ordinary bindings retain their checked copy adaptation in either source profile. An invocation's captured
    /// input is already owned by its environment, so storing it transfers that input unless the source explicitly
    /// clones it.
    fn ordinary_value_copy(&mut self, value: &Spanned<Expr>, expected: &ResolvedType) -> Result<bool, Unavailable> {
        if !self.source_can_copy(expected) {
            return Ok(false);
        }
        if !self.prospective {
            // Explicit bodies keep ordinary parameters' value contracts. A source with a recorded loan retains the
            // established transfer-and-holder proof instead, including its refusal for a declared view.
            return Ok(self.optional_place(value)?.is_some_and(|path| {
                matches!(&path.place.root, Root::Binding(identity)
                    if self.parameter_last_reads.get(identity).is_some_and(|last| *last > value.span.start)
                        || (!self.loops.is_empty() && identity.kind == SemanticSourceTargetKind::Parameter))
                    && !self.graph.captured_input(&path.place.root)
                    && self.plain_whole_value(&path, expected)
                    && !self.graph.loans.iter().any(|loan| loan.source.overlaps(&path.place))
            }));
        }
        Ok(!self.captured_owner(value)?)
    }

    /// Classify one ordinary immutable argument that takes a canonical field from a fresh, dependency-free direct
    /// call result. The persisted authority belongs to the outer value while evaluation executes the inner call once.
    pub(super) fn classify_call_result_field_projection(
        &self,
        value: &Spanned<Expr>,
        expected: &ResolvedType,
    ) -> Option<ValueUsePlan> {
        let base = super::call_results::direct_call_field_projection(&self.checker.type_info, value)?;
        let outer = self.checker.type_info.expr_type(value.span)?;
        let base_type = self.checker.type_info.expr_type(base.span)?;
        if !self.same_source_value_type(outer, expected)
            || self.checker.type_holds_borrow(outer)
            || self.checker.type_holds_native_loan(outer)
            || self.checker.type_holds_borrow(base_type)
            || self.checker.type_holds_native_loan(base_type)
            || !self.closed_call_result(base, base_type)
        {
            return None;
        }
        Some(ValueUsePlan {
            kind: ValueUseKind::CallResult,
            call_result: Some(base.span),
            independent_local: None,
            match_payload: None,
            result_map_err: None,
        })
    }

    /// A checked newtype slot projected from a fresh call evaluates that call once and has no stored base place.
    pub(super) fn fresh_newtype_slot(&self, value: &Spanned<Expr>) -> Option<ValueUsePlan> {
        if !matches!(value.node, Expr::Field(..))
            || self.checker.type_info.resolved_identity(value.span)?.kind != SemanticSourceTargetKind::Newtype
        {
            return None;
        }
        self.classify_call_result_field_projection(value, self.checker.type_info.expr_type(value.span)?)
    }

    /// Evaluate and retain one classification. Stored routes require one exact final event; a selected call result
    /// retains no stored access and is replayed only while this non-persisted classification exists.
    pub(super) fn apply_value_use(
        &mut self,
        value: &Spanned<Expr>,
        plan: ValueUsePlan,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let outgoing = match plan.kind {
            ValueUseKind::Read => self.expression(value, incoming, false)?,
            ValueUseKind::Move => {
                let path = self.optional_place(value)?.ok_or(Unavailable {
                    span: value.span,
                    reason: "classified move has no checked source place".into(),
                })?;
                // An inferred transfer of a plain value is the program's last use of its name; a live loan of the
                // value at the transfer turns it into a copy (`flow::copied_transfers`).
                let copyable = self
                    .checker
                    .type_info
                    .expr_type(value.span)
                    .is_some_and(|ty| self.plain_whole_value(&path, ty));
                self.constrained.insert(path.place.root.clone());
                let first = self.graph.nodes.len();
                let outgoing = self.expression(value, incoming, true)?;
                if copyable {
                    self.record_copyable_transfer(&path.place, first);
                }
                outgoing
            }
            ValueUseKind::CallResult => {
                let call_span = plan.call_result.ok_or(Unavailable {
                    span: value.span,
                    reason: "call-result classification has no exact invocation".into(),
                })?;
                let evaluated = if call_span == value.span {
                    value
                } else {
                    super::call_results::direct_call_field_projection(&self.checker.type_info, value)
                        .filter(|base| base.span == call_span)
                        .ok_or(Unavailable {
                            span: value.span,
                            reason: "call-result field projection changed after classification".into(),
                        })?
                };
                self.independent_call_results.insert(call_span);
                let result = self.expression(evaluated, incoming, false);
                self.independent_call_results.remove(&call_span);
                result?
            }
        };
        let accesses = if plan.kind == ValueUseKind::CallResult {
            Vec::new()
        } else {
            let [node] = outgoing.as_slice() else {
                return Err(Unavailable {
                    span: value.span,
                    reason: "classified stored value needs one final access".into(),
                });
            };
            vec![self.retained_value_access(*node, ValueUseRole::Stored)?]
        };
        let value_type = self
            .checker
            .type_info
            .expr_type(value.span)
            .cloned()
            .ok_or(Unavailable {
                span: value.span,
                reason: "classified value has no checked type".into(),
            })?;
        if self
            .graph
            .value_uses
            .insert(
                value.span,
                ValueUse {
                    value_type,
                    kind: plan.kind,
                    accesses,
                    result_map_err: plan.result_map_err,
                },
            )
            .is_some()
        {
            return Err(Unavailable {
                span: value.span,
                reason: "value has more than one source classification".into(),
            });
        }
        if let Some(local) = plan.independent_local {
            self.independent_locals.insert(local);
        }
        Ok(outgoing)
    }

    /// Evaluate one classified match extraction and retain its exact subject and payload moves under the outer
    /// expression span. The shared `Move` classification, rather than a second replay classifier, owns both events.
    /// A subject read through a bare declaration's read-only loan keeps its storage: the `Read` classification owns
    /// the subject read and the payload copy instead.
    pub(super) fn apply_match_value_use(
        &mut self,
        value: &Spanned<Expr>,
        scrutinee: &Spanned<Expr>,
        arms: &[Spanned<MatchArm>],
        plan: ValueUsePlan,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let payload = plan.match_payload.ok_or(Unavailable {
            span: value.span,
            reason: "match extraction has no classified payload".into(),
        })?;
        let subject = self.optional_place(scrutinee)?.ok_or(Unavailable {
            span: scrutinee.span,
            reason: "match extraction has no stored subject".into(),
        })?;
        let (usage, expected) = if plan.kind == ValueUseKind::Read {
            (super::matches::MatchUse::Copy(&payload), super::Access::Read)
        } else {
            self.constrained.insert(subject.place.root.clone());
            (super::matches::MatchUse::Bind(&payload), super::Access::Move)
        };
        let first = self.graph.nodes.len();
        let outgoing = self.match_statement(scrutinee, arms, usage, incoming)?;
        let payload_place = super::Place {
            root: Root::Binding(payload.clone()),
            projection: Vec::new(),
        };
        let mut subject_access = None;
        let mut payload_access = None;
        for (index, node) in self.graph.nodes.iter().enumerate().skip(first) {
            let super::Event::Access { place, access, .. } = &node.event else {
                continue;
            };
            if *access != expected {
                continue;
            }
            if place == &subject.place {
                subject_access = Some(index);
            } else if place == &payload_place {
                payload_access = Some(index);
            }
        }
        let (Some(subject_access), Some(payload_access)) = (subject_access, payload_access) else {
            return Err(Unavailable {
                span: value.span,
                reason: "match extraction needs exact subject and payload moves".into(),
            });
        };
        let accesses = vec![
            self.retained_value_access(subject_access, ValueUseRole::MatchSubject)?,
            self.retained_value_access(payload_access, ValueUseRole::MatchPayload)?,
        ];
        let value_type = self
            .checker
            .type_info
            .expr_type(value.span)
            .cloned()
            .ok_or(Unavailable {
                span: value.span,
                reason: "match extraction has no checked result type".into(),
            })?;
        if self
            .graph
            .value_uses
            .insert(
                value.span,
                ValueUse {
                    value_type,
                    kind: plan.kind,
                    accesses,
                    result_map_err: None,
                },
            )
            .is_some()
        {
            return Err(Unavailable {
                span: value.span,
                reason: "match extraction has more than one source classification".into(),
            });
        }
        Ok(outgoing)
    }

    /// Snapshot the exact access event that one current-source classification owns.
    fn retained_value_access(&self, node: usize, role: ValueUseRole) -> Result<ValueUseAccess, Unavailable> {
        let retained = self.graph.nodes.get(node).ok_or(Unavailable {
            span: self.owner.declaration_span,
            reason: "classified access is outside callable".into(),
        })?;
        let super::Event::Access { place, access, through } = &retained.event else {
            return Err(Unavailable {
                span: retained.span,
                reason: "classified value has no retained access".into(),
            });
        };
        Ok(ValueUseAccess {
            node,
            place: place.clone(),
            access: *access,
            through: *through,
            role,
        })
    }

    /// Whether one first immutable local owns the builtin index result cloned from a plain transferable parameter.
    fn independent_parameter_index(
        &self,
        assignment: &AssignmentStmt,
        destination: &CanonicalSymbolId,
        source: &Path,
    ) -> bool {
        let Expr::Index(base, _) = &assignment.value.node else {
            return false;
        };
        let Some(result) = self.checker.type_info.expr_type(assignment.value.span) else {
            return false;
        };
        destination.kind == SemanticSourceTargetKind::Local
            && destination.declaration_span == assignment.name_span
            && !matches!(assignment.binding, BindingKind::Mutable | BindingKind::Reassign)
            && self
                .locals
                .get(destination)
                .is_some_and(|permission| !permission.exclusive && !permission.writable && permission.transferable)
            && self
                .checker
                .type_info
                .resolved_operator_call(assignment.value.span)
                .is_none()
            && self
                .checker
                .type_info
                .resolved_write_type(assignment.name_span, &assignment.name)
                == Some(result)
            && self.checker.is_clone_type(result)
            && !self.checker.type_holds_borrow(result)
            && !self.checker.type_holds_native_loan(result)
            && matches!(self.checker.type_info.expr_type(base.span),
                Some(ResolvedType::Generic(name, arguments))
                    if collections::from_str(name) == Some(CollectionTypeId::List)
                        && arguments.as_slice() == std::slice::from_ref(result))
            && source.through.is_none()
            && matches!(&source.place.root,
                Root::Binding(identity) if identity.kind == SemanticSourceTargetKind::Parameter)
            && source.place.projection.len() == 1
            && self
                .graph
                .permissions
                .get(&source.place.root)
                .is_some_and(|permission| !permission.exclusive && !permission.writable && permission.transferable)
            && !self.borrowed_inputs.contains(&source.place.root)
            && !self.constrained.contains(&source.place.root)
    }

    /// Whether an immutable slot may read this checked projection. Observing a scalar argument does not give a
    /// constructor authority to retain the same element in a new object. An observation of a plain parameter's element
    /// field reads it in place, also through a read-only view of that parameter.
    fn immutable_projection_read(
        &mut self,
        value: &Spanned<Expr>,
        expected: &ResolvedType,
        observation_only: bool,
    ) -> bool {
        if !self
            .checker
            .type_info
            .expr_type(value.span)
            .is_some_and(|actual| self.same_source_value_type(actual, expected))
            || !self.checker.is_clone_type(expected)
            || self.checker.type_holds_borrow(expected)
            || self.checker.type_holds_native_loan(expected)
        {
            return false;
        }
        let Ok(Some(path)) = self.optional_place(value) else {
            return false;
        };
        let Root::Binding(identity) = &path.place.root else {
            return false;
        };
        let element_loan = path
            .through
            .is_some_and(|loan| self.independent_element_loan(loan, &path.place));
        // A plain parameter only: explicit ownership keeps its own transfer and borrow rules.
        let parameter_read = observation_only
            && identity.kind == SemanticSourceTargetKind::Parameter
            && !self.constrained.contains(&path.place.root)
            && !self.dispatched_projection(value)
            && path
                .through
                .is_none_or(|loan| self.parameter_view_loan(loan, &path.place));
        if (path.through.is_some() && !element_loan && !parameter_read)
            || self.borrowed_inputs.contains(&path.place.root)
            || self.graph.local_loans.contains_key(identity)
            || self.graph.dependent_locals.contains_key(identity)
            || self.graph.owned_locals.contains_key(identity)
            || !self
                .graph
                .permissions
                .get(&path.place.root)
                .is_some_and(|permission| !permission.exclusive && !permission.writable && permission.transferable)
        {
            return false;
        }
        if parameter_read {
            return element_field_path(&path.place.projection);
        }
        match path.place.projection.as_slice() {
            [super::Projection::Element(_)] => {
                if self.independent_locals.contains(identity) {
                    return true;
                }
                // Indexing an immutable local list of byte or text values yields a clone of the scalar. Retain
                // the indexed read and its index evaluation so a conflicting live loan still rejects the call.
                let Expr::Index(base, _) = &value.node else {
                    return false;
                };
                observation_only
                    && identity.kind == SemanticSourceTargetKind::Local
                    && !self.constrained.contains(&path.place.root)
                    && matches!(expected, ResolvedType::Bytes | ResolvedType::Str)
                    && self.checker.type_info.resolved_operator_call(value.span).is_none()
                    && matches!(self.checker.type_info.expr_type(base.span), Some(ResolvedType::Generic(name, args))
                        if collections::from_str(name) == Some(CollectionTypeId::List)
                            && args.as_slice() == std::slice::from_ref(expected))
            }
            [super::Projection::Element(_), super::Projection::Field(field)] => {
                identity.kind == SemanticSourceTargetKind::Local
                    && field.kind == SemanticSourceTargetKind::Field
                    && self
                        .checker
                        .type_info
                        .expr_type(value.span)
                        .is_some_and(|actual| self.same_source_value_type(actual, expected))
            }
            [super::Projection::Element(_), super::Projection::Element(_)] => element_loan,
            _ => false,
        }
    }

    /// Whether a loan is the read-only borrow a bare declaration takes of one element of an immutable ordinary list
    /// parameter (RFC 129). That borrow replaced an independent snapshot of the element, so reading one of its
    /// elements observes the same value, while the loan keeps the parameter borrowed for the flow analysis.
    fn independent_element_loan(&self, loan: super::LoanId, place: &super::Place) -> bool {
        let Some(lent) = self.declared_read_loan(loan) else {
            return false;
        };
        matches!(lent.source.projection.as_slice(), [super::Projection::Element(_)])
            && place.root == lent.source.root
            && place.projection.starts_with(&lent.source.projection)
            && matches!(&lent.source.root,
                Root::Binding(parameter) if parameter.kind == SemanticSourceTargetKind::Parameter)
            && !self.borrowed_inputs.contains(&lent.source.root)
            && !self.constrained.contains(&lent.source.root)
    }

    /// Whether a place expression passes through an operator the checker dispatched to a method, such as an authored
    /// `__getitem__`: its value is that call's result, not the stored place.
    fn dispatched_projection(&self, mut expression: &Spanned<Expr>) -> bool {
        loop {
            if self.checker.type_info.resolved_operator_call(expression.span).is_some() {
                return true;
            }
            match &expression.node {
                Expr::Paren(base) | Expr::Field(base, _) | Expr::Index(base, _) => expression = base,
                _ => return false,
            }
        }
    }

    /// Whether a loan is a read-only view of the parameter the place reads, such as the view a call returns
    /// (`view = table.entry_view()`). The parameter is immutable, so reading through the view observes its storage.
    fn parameter_view_loan(&self, loan: super::LoanId, place: &super::Place) -> bool {
        self.graph.loans.get(loan.0).is_some_and(|lent| {
            lent.kind == super::LoanKind::Shared
                && !lent.writable
                && lent.source.root == place.root
                && place.projection.starts_with(&lent.source.projection)
        })
    }

    /// The read-only loan a bare `name = place` declaration takes of its place (RFC 129), when this is one.
    fn declared_read_loan(&self, loan: super::LoanId) -> Option<&super::Loan> {
        let lent = self.graph.loans.get(loan.0)?;
        let declared = self.graph.local_loans.iter().any(|(local, id)| {
            *id == loan
                && self
                    .checker
                    .type_info
                    .protocols
                    .explicit_local_modes
                    .get(local)
                    .is_some_and(|mode| {
                        mode.mode == OwnershipMode::Borrowed
                            && !mode.writable
                            && mode.annotation == local.declaration_span
                    })
        });
        (declared && lent.kind == super::LoanKind::Shared && !lent.writable && lent.parent.is_none()).then_some(lent)
    }

    /// Classify a whole-value transfer for a direct parameter or a fixed callback text slot. The callback takes
    /// only independent local storage and shares the constructor's test for a transferable whole local.
    fn ordinary_move(
        &mut self,
        value: &Spanned<Expr>,
        parameter: &CallableParam,
        route: OrdinaryArgumentKind,
    ) -> Result<bool, Unavailable> {
        if parameter.is_mut
            || !self
                .checker
                .type_info
                .expr_type(value.span)
                .is_some_and(|actual| self.same_source_value_type(actual, &parameter.ty))
            || self.copy_value(&parameter.ty)
            || self.checker.type_holds_borrow(&parameter.ty)
            || self.checker.type_holds_native_loan(&parameter.ty)
        {
            return Ok(false);
        }
        let Some(path) = self.optional_place(value)? else {
            return Ok(false);
        };
        if path.through.is_some()
            || !path.place.projection.is_empty()
            || self.borrowed_inputs.contains(&path.place.root)
            || (self.constrained.contains(&path.place.root) && !self.graph.captured_input(&path.place.root))
        {
            return Ok(false);
        }
        let Root::Binding(identity) = &path.place.root else {
            return Ok(false);
        };
        Ok(self.graph.permissions.get(&path.place.root).is_some_and(|permission| {
            permission.transferable
                && match route {
                    OrdinaryArgumentKind::Direct => {
                        (identity.kind == SemanticSourceTargetKind::Parameter
                            || self.graph.captured_input(&path.place.root))
                            && !permission.exclusive
                            && !permission.writable
                    }
                    OrdinaryArgumentKind::CallbackText => self.independent_local(identity, &path.place.root),
                }
        }))
    }

    /// Whether the checked field consumes an exact whole non-Copy owner. A Copy field reads its source even
    /// when that source is independently owned. The retained Move constrains a non-Copy root against later reuse.
    fn constructor_move(&mut self, value: &Spanned<Expr>, expected: &ResolvedType) -> Result<bool, Unavailable> {
        if !self
            .checker
            .type_info
            .expr_type(value.span)
            .is_some_and(|actual| self.same_source_value_type(actual, expected))
            || self.copy_value(expected)
        {
            return Ok(false);
        }
        let Some(path) = self.optional_place(value)? else {
            return Ok(false);
        };
        if path.through.is_some()
            || !path.place.projection.is_empty()
            || self.borrowed_inputs.contains(&path.place.root)
        {
            return Ok(false);
        }
        let Root::Binding(identity) = &path.place.root else {
            return Ok(false);
        };
        let transferable = self
            .graph
            .permissions
            .get(&path.place.root)
            .is_some_and(|permission| permission.transferable);
        let plain_parameter = identity.kind == SemanticSourceTargetKind::Parameter
            && !self.declared_constrained_inputs.contains(&path.place.root)
            && !self.checker.type_holds_borrow(expected)
            && !self.checker.type_holds_native_loan(expected);
        let owned_input = self.explicit_owned_input(&path);
        // An explicitly owned local has the same transfer authority as an owned input. Its initializer is already
        // authenticated by source coverage; moving it into a field must not take the ordinary copy adaptation route.
        let owned_local = identity.kind == SemanticSourceTargetKind::Local
            && self.graph.owned_locals.contains_key(identity)
            && !self.aliases.contains_key(identity);
        let held_owner = identity.kind == SemanticSourceTargetKind::Local
            && self.graph.dependent_locals.contains_key(identity)
            && !self.aliases.contains_key(identity);
        Ok(transferable
            && (owned_input
                || owned_local
                || plain_parameter
                || held_owner
                || self.independent_local(identity, &path.place.root)))
    }

    /// A whole local owns independent storage only while no alias, retained loan, or explicit mode constrains it.
    fn independent_local(&self, identity: &CanonicalSymbolId, root: &Root) -> bool {
        identity.kind == SemanticSourceTargetKind::Local
            && !self.aliases.contains_key(identity)
            && !self.graph.local_loans.contains_key(identity)
            && !self.graph.dependent_locals.contains_key(identity)
            && !self.graph.owned_locals.contains_key(identity)
            && !self.constrained.contains(root)
    }

    /// A borrowed field observes the referent it stores. An owned field may read a scalar element from an
    /// authenticated independent local snapshot. Both retain an exact read for source-access authentication.
    fn constructor_read(&mut self, value: &Spanned<Expr>, expected: &ResolvedType) -> Result<bool, Unavailable> {
        if let Some((_, inner)) = self.borrowed_field_type(expected)
            && self.checker.type_info.expr_type(value.span).is_some_and(|actual| {
                self.same_source_value_type(actual, inner) || self.same_source_value_type(actual, expected)
            })
        {
            return Ok(self.optional_place(value)?.is_some());
        }

        if !self.immutable_projection_read(value, expected, false) {
            return Ok(false);
        }
        Ok(matches!(value.node, Expr::Index(..)))
    }

    /// Whether an aggregate element consumes an exact owned input or field-only stored projection.
    fn aggregate_move(&mut self, value: &Spanned<Expr>, expected: &ResolvedType) -> Result<bool, Unavailable> {
        if self.constructor_move(value, expected)? {
            return Ok(true);
        }
        if !self
            .checker
            .type_info
            .expr_type(value.span)
            .is_some_and(|actual| self.same_source_value_type(actual, expected))
            || self.checker.type_holds_borrow(expected)
            || self.checker.type_holds_native_loan(expected)
        {
            return Ok(false);
        }
        let Some(path) = self.optional_place(value)? else {
            return Ok(false);
        };
        if self.explicit_owned_input(&path) {
            return Ok(!self.copy_value(expected));
        }
        Ok(path.through.is_none()
            && !self.borrowed_inputs.contains(&path.place.root)
            && matches!(&path.place.root,
                Root::Binding(identity)
                    if matches!(identity.kind,
                        SemanticSourceTargetKind::Local | SemanticSourceTargetKind::Parameter))
            && !path.place.projection.is_empty()
            && path
                .place
                .projection
                .iter()
                .all(|projection| matches!(projection, super::Projection::Field(_)))
            && self
                .graph
                .permissions
                .get(&path.place.root)
                .is_some_and(|permission| permission.transferable))
    }

    /// A declared parameter or captured invocation input transfers its whole value only under an owned permission.
    /// The input registry supplies its role; borrowed parameters and paths through a loan cannot transfer.
    fn explicit_owned_input(&self, path: &Path) -> bool {
        path.through.is_none()
            && path.place.projection.is_empty()
            && self.declared_constrained_inputs.contains(&path.place.root)
            && self
                .graph
                .permissions
                .get(&path.place.root)
                .is_some_and(|permission| permission.transferable)
    }

    /// A match may own the fresh carrier of a dependency-free call. Its existing invocation proof still evaluates
    /// every input once; neither a stored carrier nor a call whose result retains a loan gains this authority.
    pub(super) fn independent_call_result(&self, value: &Spanned<Expr>) -> bool {
        let Some(result_type) = self.checked_independent_result(value.span) else {
            return false;
        };
        let mut call = value;
        while let Expr::Paren(inner) | Expr::Try(inner) = &call.node {
            call = inner;
        }
        // The entire carrier must be independent, including the error paths taken by any `?` wrappers. Check the
        // outer result and whole call once, rather than revisiting every nested carrier type through the wrappers.
        let call_type = if call.span == value.span {
            result_type
        } else if let Some(ty) = self.checked_independent_result(call.span) {
            ty
        } else {
            return false;
        };
        self.checker.native_result_is_independent(call.span) || self.closed_call_result(call, call_type)
    }

    /// Whether one exact selected call, optionally unwrapped by `?`, has a dependency-free result equal to the
    /// ordinary slot. This classifies the fresh result itself; stored results retain the ordinary-place refusal.
    fn closed_call_result(&self, value: &Spanned<Expr>, expected: &ResolvedType) -> bool {
        let (call_expression, tried) = match &value.node {
            Expr::Call(..) | Expr::MethodCall(..) => (value, false),
            Expr::Try(inner) if matches!(inner.node, Expr::Call(..) | Expr::MethodCall(..)) => (inner.as_ref(), true),
            _ => return false,
        };
        if !self
            .checker
            .type_info
            .expr_type(value.span)
            .is_some_and(|actual| self.same_source_value_type(actual, expected))
            || self.checker.type_holds_borrow(expected)
            || self.checker.type_holds_native_loan(expected)
        {
            return false;
        }
        let Some(call) = self
            .checker
            .type_info
            .protocols
            .explicit_input_calls
            .get(&call_expression.span)
        else {
            return false;
        };
        let Ok(contract) = self.selected_call_contract(call) else {
            return false;
        };
        matches!(
            call.kind,
            super::super::InputCallKind::Ordinary | super::super::InputCallKind::Explicit
        ) && call.owner.as_ref() == Some(&self.owner)
            && crate::ownership_metadata::returned_view(contract).is_ok_and(|view| view.is_none())
            && crate::ownership_metadata::owned_result(contract)
                .is_ok_and(|owned| owned.is_none() || contract.is_some_and(|contract| contract.result_source.is_none()))
            && if tried {
                matches!(self.checker.type_info.expr_type(call_expression.span),
                    Some(ResolvedType::Generic(name, arguments))
                        if collections::from_str(name) == Some(CollectionTypeId::Result)
                            && arguments
                                .first()
                                .is_some_and(|actual| self.same_source_value_type(actual, expected))
                            && arguments.len() == 2)
            } else {
                self.checker
                    .type_info
                    .expr_type(call_expression.span)
                    .is_some_and(|actual| self.same_source_value_type(actual, expected))
            }
            && self
                .checker
                .native_result_dependencies(call_expression.span)
                .is_ok_and(|dependencies| dependencies.is_none())
            && !self.checker.native_result_is_independent(call_expression.span)
            && !self.checked_clone_call(call_expression.span)
    }

    /// Select one continuing canonical enum-payload arm; every other arm binds no payload and terminates. The flag
    /// is set when the subject is read through a bare declaration's read-only loan, so the payload is copied.
    fn match_payload(
        &mut self,
        value: &Spanned<Expr>,
        arms: &[Spanned<MatchArm>],
    ) -> Result<Option<(CanonicalSymbolId, bool)>, Unavailable> {
        let Expr::Match(scrutinee, _) = &value.node else {
            return Ok(None);
        };
        let Some(path) = self.optional_place(scrutinee)? else {
            return Ok(None);
        };
        let Root::Binding(subject) = &path.place.root else {
            return Ok(None);
        };
        let copied = path.through.is_some();
        if copied
            && (path.through.and_then(|loan| self.declared_read_loan(loan)).is_none()
                || !self
                    .checker
                    .type_info
                    .expr_type(value.span)
                    .is_some_and(|ty| self.source_can_copy(ty)))
        {
            return Ok(None);
        }
        let enum_subject = matches!(self.checker.type_info.expr_type(scrutinee.span),
            Some(ResolvedType::Named(owner) | ResolvedType::Generic(owner, _))
                if matches!(self.checker.lookup_type_info(owner), Some(TypeInfo::Enum(_)))
                    || self.checker.type_info.declarations.enum_derives.contains_key(owner)
                    || self.source_nominal_identity(owner)
                        .is_some_and(|identity| identity.kind == SemanticSourceTargetKind::Enum));
        if subject.kind != SemanticSourceTargetKind::Local
            || self.graph.local_loans.contains_key(subject)
            || self.graph.dependent_locals.contains_key(subject)
            || !enum_subject
            || self
                .checker
                .type_info
                .expr_type(scrutinee.span)
                .is_some_and(|ty| self.checker.type_holds_borrow(ty) || self.checker.type_holds_native_loan(ty))
            || !self.checker.type_info.scrutinee_holds_no_loan(scrutinee.span)
        {
            return Ok(None);
        }
        let mut payload = None;
        for arm in arms {
            if arm.node.guard.is_some() {
                return Ok(None);
            }
            match (&arm.node.pattern.node, &arm.node.body) {
                (Pattern::Constructor(name, arguments), MatchBody::Expr(result))
                    if self
                        .checker
                        .type_info
                        .resolved_identity(name.span)
                        .is_some_and(|identity| identity.kind == SemanticSourceTargetKind::Variant)
                        && arguments.len() == 1 =>
                {
                    let [PatternArg::Positional(binding)] = arguments.as_slice() else {
                        return Ok(None);
                    };
                    let Pattern::Binding(name) = &binding.node else {
                        return Ok(None);
                    };
                    let Some(identity) = self
                        .checker
                        .type_info
                        .resolved_write_identity(binding.span, name)
                        .cloned()
                    else {
                        return Ok(None);
                    };
                    if payload.is_some()
                        || self.checker.type_info.resolved_identity(result.span) != Some(&identity)
                        || self.checker.type_info.expr_type(result.span)
                            != self.checker.type_info.resolved_write_type(binding.span, name)
                    {
                        return Ok(None);
                    }
                    payload = Some(identity);
                }
                (Pattern::Wildcard | Pattern::Literal(_), MatchBody::Block(_)) => {}
                _ => return Ok(None),
            }
        }
        Ok(payload.map(|payload| (payload, copied)))
    }
}
