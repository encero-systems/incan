//! Source graph builder assignments, compound assignments, loops and statements.

use super::super::local_sources::ElementBorrowSource;
use super::{
    Access, AssignmentStmt, BindingKind, Builder, CanonicalSymbolId, CompoundAssignmentStmt, Event, Expr,
    FieldAssignmentStmt, ForStmt, IndexAssignmentStmt, Loan, LoanId, LoanKind, LoopEdges, OwnedInitialization,
    OwnershipMode, Path, Permission, Place, Projection, ResolvedType, Root, SemanticSourceTargetKind, Span, Spanned,
    Statement, Unavailable, matches, view_error,
};

impl Builder<'_> {
    /// Bind a checked local loan to its exact source or transfer an owned value. Reassignment through a borrowed
    /// local writes through without retargeting it.
    pub(super) fn assignment_value(
        &mut self,
        assignment: &AssignmentStmt,
        span: Span,
        mut incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        // A nonreturning initializer evaluates its operands but never initializes or borrows the target.
        if self.checker.type_info.expr_type(assignment.value.span) == Some(&ResolvedType::Never) {
            self.expression(&assignment.value, incoming, false)?;
            return Ok(Vec::new());
        }
        // The checker records the checked value type for a discard without introducing a symbol.
        if assignment.name == "_" && self.checker.type_info.assignment_binding_type(span).is_some() {
            let value = &assignment.value;
            return if self.optional_place(value)?.is_some() {
                self.expression(value, incoming, true)
            } else {
                self.evaluate_input_value(value, incoming, true)
                    .map(|result| result.incoming)
            };
        }
        let root = self
            .checker
            .type_info
            .resolved_write_identity(assignment.name_span, &assignment.name)
            .ok_or(Unavailable {
                span: assignment.name_span,
                reason: "missing checked assignment target".into(),
            })?
            .clone();
        // A native local borrow of a value is the same loan its explicit spelling is (RFC 164).
        let mode = (root.declaration_span == assignment.name_span)
            .then(|| {
                self.checker
                    .type_info
                    .protocols
                    .explicit_local_modes
                    .get(&root)
                    .or_else(|| {
                        self.checker
                            .native_borrow_pass
                            .then(|| self.checker.native_local_borrows.get(&root))
                            .flatten()
                    })
            })
            .flatten();
        if mode.is_none()
            && root.declaration_span == assignment.name_span
            && self
                .checker
                .native_local_borrows
                .get(&root)
                .is_some_and(|mode| mode.mode == OwnershipMode::Borrowed)
            && let Some(Ok(element)) = self.checker.type_info.element_borrow_source(&assignment.value)
        {
            let (incoming, source) = self.local_borrow_place(&assignment.value, incoming, Some(element))?;
            let loan = self.call_loan(source, false, false, assignment.value.span);
            self.root(&root, assignment.name_span)?;
            self.retain_dependent_local(assignment, &root, vec![loan], "local element reference")?;
            return Ok(self.event(incoming, Event::Borrow(loan), assignment.value.span));
        }
        if mode.is_none()
            && root.declaration_span == assignment.name_span
            && root.kind == SemanticSourceTargetKind::Local
        {
            let (next, bound) = self.bind_unannotated_local(assignment, &root, incoming)?;
            incoming = next;
            if bound {
                return Ok(incoming);
            }
        }
        let borrowed =
            mode.is_some_and(|mode| matches!(mode.mode, OwnershipMode::Borrowed | OwnershipMode::BorrowedMut));
        let source = if borrowed {
            None
        } else {
            self.optional_place(&assignment.value)?
        };
        if let Some(mode) = mode {
            let (next, bound) = self.annotated_local(assignment, span, &root, mode, source.as_ref(), incoming)?;
            incoming = next;
            if bound {
                return Ok(incoming);
            }
        }
        let value_use = if mode.is_none() && root.declaration_span == assignment.name_span {
            self.classify_local_initializer(assignment, &root, source.as_ref())?
        } else {
            None
        };
        let mut incoming = match value_use {
            Some(plan) => match &assignment.value.node {
                Expr::Match(scrutinee, arms) => {
                    self.apply_match_value_use(&assignment.value, scrutinee, arms, plan, incoming)?
                }
                _ => self.apply_value_use(&assignment.value, plan, incoming)?,
            },
            None => self.expression(&assignment.value, incoming, true)?,
        };
        if mode.is_some_and(|mode| mode.mode == OwnershipMode::Owned) {
            self.retain_owned_initializer(assignment, &root, source.as_ref(), &incoming)?;
        }
        if root.declaration_span == assignment.name_span
            && let Some(place) = &source
            && let Some(loans) = self.indexed_value_dependencies(&assignment.value, place)
        {
            let result = self.carry_result(loans, assignment.value.span, incoming)?;
            self.retain_dependent_local(assignment, &root, result.loans, "indexed aggregate value")?;
            incoming = result.incoming;
        }
        if mode.is_some()
            || source.is_some_and(|source| source.through.is_some() || self.constrained.contains(&source.place.root))
        {
            self.constrained.insert(Root::Binding(root.clone()));
        }
        self.write_value_name(
            root,
            assignment.binding,
            assignment.name_span,
            &assignment.value,
            incoming,
        )
    }

    /// Retain the checked access of a destination after its value has been evaluated. Aliases write through the
    /// active loan, existing owners are replaced, and new owners simply enter the graph.
    pub(super) fn write_name(
        &mut self,
        root: CanonicalSymbolId,
        binding: BindingKind,
        span: Span,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        if let Some(path) = self.aliases.get(&root).cloned() {
            return Ok(self.event(
                incoming,
                Event::Access {
                    place: path.place,
                    access: Access::Write,
                    through: path.through,
                },
                span,
            ));
        }
        let previously_known = self.graph.permissions.contains_key(&Root::Binding(root.clone()));
        let place = self.root(&root, span)?;
        if !previously_known && !matches!(binding, BindingKind::Reassign) {
            return Ok(incoming);
        }
        Ok(self.event(
            incoming,
            Event::Access {
                place,
                access: Access::Replace,
                through: None,
            },
            span,
        ))
    }

    /// Evaluate an independent tuple or chained value once, then retain each name's checked write in order.
    pub(super) fn write_multiple_names(
        &mut self,
        value: &Spanned<Expr>,
        names: &[String],
        spans: &[Span],
        binding: BindingKind,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        if names.len() != spans.len() {
            return Err(Unavailable {
                span: value.span,
                reason: "assignment names lack target spans".into(),
            });
        }
        let incoming = self.expression(value, incoming, true)?;
        self.write_names(names, spans, binding, incoming)
    }

    /// Write already evaluated targets in authored order, using each checked declaration identity.
    pub(super) fn write_names(
        &mut self,
        names: &[String],
        spans: &[Span],
        binding: BindingKind,
        mut incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        for (name, &span) in names.iter().zip(spans) {
            let identity = self
                .checker
                .type_info
                .resolved_write_identity(span, name)
                .cloned()
                .ok_or(Unavailable {
                    span,
                    reason: "assignment name lacks its checked identity".into(),
                })?;
            incoming = self.write_name(identity, binding, span, incoming)?;
        }
        Ok(incoming)
    }

    /// Check an annotated local declaration against its checked mode. A borrowed or mutably borrowed local takes a
    /// loan of its exact source place and aliases it, completing the binding; an owned local constrains its source and
    /// continues as an ordinary assignment. The boolean says whether the binding completed.
    fn annotated_local(
        &mut self,
        assignment: &AssignmentStmt,
        span: Span,
        root: &CanonicalSymbolId,
        mode: &super::super::LocalMode,
        source: Option<&Path>,
        incoming: Vec<usize>,
    ) -> Result<(Vec<usize>, bool), Unavailable> {
        if root.kind != SemanticSourceTargetKind::Local || mode.owner != self.owner {
            return Err(Unavailable {
                span: mode.annotation,
                reason: "local ownership annotation does not belong to its checked declaration".into(),
            });
        }
        if mode.mode == OwnershipMode::Reference {
            return Err(Unavailable {
                span: mode.annotation,
                reason: "returned-reference local dependency".into(),
            });
        }
        if !mode.declares(self.checker.type_info.assignment_binding_type(span)) {
            return Err(Unavailable {
                span: mode.annotation,
                reason: "local mode and checked value type disagree".into(),
            });
        }
        if mode.mode == OwnershipMode::Owned {
            if let Some(source) = source {
                self.constrained.insert(source.place.root.clone());
            }
            return Ok((incoming, false));
        }
        // A selected native reference already has an evaluated value. Retain the loan with that local slot:
        // the owner may be a native wrapper with a different layout from the borrowed referent.
        if (self.prospective || self.checker.native_borrow_pass)
            && let Some(relation) = self.native_result_relation(&assignment.value)?
        {
            let (incoming, loans) = self.evaluate_native_result(&assignment.value, &relation, incoming)?;
            self.root(root, assignment.name_span)?;
            self.retain_dependent_local(assignment, root, loans, "native borrowed result local")?;
            return Ok((incoming, true));
        }
        let element = self
            .checker
            .type_info
            .element_borrow_source(&assignment.value)
            .transpose()
            .map_err(|span| Unavailable {
                span,
                reason: "local element borrow requires existing storage".into(),
            })?;
        let (incoming, source) = self.local_borrow_place(&assignment.value, incoming, element)?;
        let loan = LoanId(self.graph.loans.len());
        self.graph.loans.push(Loan {
            source: source.place.clone(),
            kind: if mode.mode == OwnershipMode::Borrowed {
                LoanKind::Shared
            } else {
                LoanKind::Exclusive
            },
            writable: mode.writable,
            parent: source.through,
            span: assignment.value.span,
        });
        if self.graph.local_loans.insert(root.clone(), loan).is_some() {
            return Err(Unavailable {
                span: mode.annotation,
                reason: "local declaration has more than one ownership destination".into(),
            });
        }
        self.aliases.insert(
            root.clone(),
            Path {
                place: source.place,
                through: Some(loan),
            },
        );
        Ok((self.event(incoming, Event::Borrow(loan), assignment.value.span), true))
    }

    /// Evaluate a local borrow's exact source path, retaining the returned call's loan when it supplies the owner.
    fn local_borrow_place(
        &mut self,
        source: &Spanned<Expr>,
        incoming: Vec<usize>,
        element: Option<ElementBorrowSource>,
    ) -> Result<(Vec<usize>, Path), Unavailable> {
        if matches!(element, Some(ElementBorrowSource::ReturnedView)) {
            return self.projected_view_place(source, incoming)?.ok_or(Unavailable {
                span: source.span,
                reason: "local element borrow has no checked returned view".into(),
            });
        }
        let place = self.optional_place(source)?.ok_or(Unavailable {
            span: source.span,
            reason: "local borrow requires a checked owner place".into(),
        })?;
        Ok((self.evaluate_place(source, incoming)?, place))
    }

    /// Classify a fresh local's checked source place or executable match extraction. Prospective matches use the
    /// ordinary pattern and stored-value projection, which tracks copies and transfers from checked payload types.
    fn classify_local_initializer(
        &mut self,
        assignment: &AssignmentStmt,
        root: &CanonicalSymbolId,
        source: Option<&Path>,
    ) -> Result<Option<super::value_uses::ValueUsePlan>, Unavailable> {
        if !self.prospective
            && let Expr::Match(_, arms) = &assignment.value.node
        {
            self.classify_value_use(
                &assignment.value,
                super::value_uses::ValueUseContext::MatchAssignment(arms),
            )
        } else if let Some(source) = source {
            self.classify_value_use(
                &assignment.value,
                super::value_uses::ValueUseContext::LocalInitializer {
                    assignment,
                    destination: root,
                    source,
                },
            )
        } else {
            Ok(None)
        }
    }

    /// Bind a fresh unannotated local to a value already evaluated once, which retains no loan, as an ordinary
    /// assignment does after its evaluation: the value's static call effects, then the name's write.
    ///
    /// The value is never evaluated a second time. A second evaluation would record each of its operations again,
    /// and an operation that holds a borrowed operand would be refused as having more than one dependency binding.
    fn bind_evaluated_local(
        &mut self,
        assignment: &AssignmentStmt,
        root: &CanonicalSymbolId,
        incoming: Vec<usize>,
    ) -> Result<(Vec<usize>, bool), Unavailable> {
        let value = &assignment.value;
        let incoming = if self.retains_lazy_value(value) {
            incoming
        } else {
            self.static_call_effects(value.span, incoming)
        };
        let incoming =
            self.write_value_name(root.clone(), assignment.binding, assignment.name_span, value, incoming)?;
        Ok((incoming, true))
    }

    /// Bind a closure capture, direct returned view or carried view to a fresh unannotated local. The boolean
    /// distinguishes a completed binding from an ordinary assignment while returning the source-flow frontier
    /// without cloning it.
    fn bind_unannotated_local(
        &mut self,
        assignment: &AssignmentStmt,
        root: &CanonicalSymbolId,
        incoming: Vec<usize>,
    ) -> Result<(Vec<usize>, bool), Unavailable> {
        // A new local initialized by a closure, a bound method or a local partial holds its captured borrows.
        if matches!(assignment.value.node, Expr::Closure(..) | Expr::Partial(_))
            || self.bound_method_value(&assignment.value)
        {
            let incoming = self.bind_closure(root.clone(), &assignment.value, incoming)?;
            return Ok((incoming, true));
        }
        let value = &assignment.value;
        let stored_callables = if self.checker.type_info.calls.stored_callable_places.get(&value.span) == Some(root) {
            Some(self.stored_callable_collection(value, incoming.clone())?)
        } else {
            self.stored_callable_constructor(value, incoming.clone())?
        };
        if let Some(result) = stored_callables {
            if !result.loans.is_empty() {
                self.root(root, assignment.name_span)?;
                self.retain_dependent_local(assignment, root, result.loans, "stored callable aggregate")?;
            }
            return Ok((result.incoming, true));
        }
        if self.projection_holds_dependency(value)
            && let Some(result) = self.retained_projection(value, incoming.clone())?
        {
            if !result.loans.is_empty() {
                self.retain_dependent_local(assignment, root, result.loans, "computed projection")?;
            }
            return Ok((result.incoming, true));
        }
        // A lazy builtin result owns its runtime cursor while retaining ordinary graph loans to every stored source.
        let lazy_result = matches!(self.checker.type_info.expr_type(assignment.value.span),
            Some(ResolvedType::Generic(name, _))
                if incan_lang::lang::types::collections::from_str(name)
                    == Some(incan_lang::lang::types::collections::CollectionTypeId::Generator))
            || self
                .checker
                .type_info
                .expr_type(assignment.value.span)
                .is_some_and(|ty| ty.iterator_item_type().is_some());
        if (lazy_result || matches!(assignment.value.node, Expr::Try(_)))
            && let Some(result) = self.retained_result(&assignment.value, incoming.clone(), false)?
        {
            if result.loans.is_empty() {
                return self.bind_evaluated_local(assignment, root, result.incoming);
            }
            self.graph.copy_holder_loans.extend(result.loans.iter().copied());
            self.retain_dependent_local(assignment, root, result.loans, "retained result")?;
            return Ok((result.incoming, true));
        }
        if let Some(result) = self.retained_carrier(&assignment.value, incoming.clone(), false)? {
            if result.loans.is_empty() {
                return self.bind_evaluated_local(assignment, root, result.incoming);
            }
            self.graph.copy_holder_loans.extend(result.loans.iter().copied());
            self.retain_dependent_local(assignment, root, result.loans, "lazy carrier")?;
            self.graph.dependent_values.insert(assignment.value.span);
            return Ok((result.incoming, true));
        }
        // A user-defined or nested aggregate stores its physical reference while retaining the substituted source
        // loan on the aggregate local. Unlike a builtin carried view, ordinary field access reads that stored value.
        if let Some(relation) = self
            .call_relation(&assignment.value)?
            .filter(|relation| !relation.component.is_empty() && relation.carried.is_none())
        {
            if let Some(payload) = self.stored_carrier_payload(&assignment.value, &relation) {
                return self.bind_carried_local(assignment, root, relation, payload, true, incoming);
            }
            let (incoming, loans) = self.evaluate_aggregate_view_call(&assignment.value, relation, incoming)?;
            self.retain_dependent_local(assignment, root, loans, "aggregate view")?;
            return Ok((incoming, true));
        }
        // A new local initialized by `setdefault` aliases the stored entry under the call's exclusive loan, as a local
        // initialized by a declared returned view aliases its substituted place. A local not marked `mut` cannot
        // change a copyable entry, so it holds the value's copy and the loan ends with the call.
        let copies_entry = assignment.binding != BindingKind::Mutable
            && self
                .checker
                .type_info
                .expr_type(value.span)
                .is_some_and(|ty| self.copy_value(ty));
        if !copies_entry && let Some((path, incoming)) = self.setdefault_receiver(value, &incoming)? {
            let loan = path.through.ok_or(Unavailable {
                span: value.span,
                reason: "setdefault entry has no loan".into(),
            })?;
            self.retain_local_loan(assignment, root, loan, path)?;
            return Ok((incoming, true));
        }
        // A new local initialized by a returned view aliases its substituted place under the call's result loan.
        if let Some(view) = self.view_source(&assignment.value)? {
            let (incoming, path) = self.evaluate_view_source(&assignment.value, view, incoming)?;
            let loan = path.through.ok_or(Unavailable {
                span: assignment.value.span,
                reason: "returned view has no result loan".into(),
            })?;
            self.retain_local_loan(assignment, root, loan, path)?;
            return Ok((incoming, true));
        }
        if let Some((incoming, path)) = self.try_payload_reference(&assignment.value, &incoming)? {
            let loan = path.through.ok_or(Unavailable {
                span: assignment.value.span,
                reason: "a returned payload reference has no retained loan".into(),
            })?;
            self.retain_dependent_local(assignment, root, vec![loan], "returned payload reference")?;
            return Ok((incoming, true));
        }
        // A native borrowed result keeps its physical Rust value while retaining every caller-owned input named by
        // the checked signature. Unlike a source returned view, it is never replaced by a source-place alias.
        if let Some(relation) = self.native_result_relation(&assignment.value)?
            && !relation.sources.is_empty()
        {
            let (incoming, loans) = self.evaluate_native_result(&assignment.value, &relation, incoming)?;
            self.retain_dependent_local(assignment, root, loans, "native borrowed result local")?;
            return Ok((incoming, true));
        }
        self.bind_unannotated_result_carrier(assignment, root, incoming)
    }

    /// Connect a checked ordinary result or carrier with the loan that survives its assignment to a new local.
    fn bind_unannotated_result_carrier(
        &mut self,
        assignment: &AssignmentStmt,
        root: &CanonicalSymbolId,
        incoming: Vec<usize>,
    ) -> Result<(Vec<usize>, bool), Unavailable> {
        // A top-level owned result keeps its declared source dependency while remaining independent value storage.
        if let Some(relation) = self.owned_relation(&assignment.value)? {
            let (incoming, path) = self.evaluate_view_call(&assignment.value, relation, incoming)?;
            let loan = path.through.ok_or(Unavailable {
                span: assignment.value.span,
                reason: "owned result has no retained source loan".into(),
            })?;
            self.retain_dependent_local(assignment, root, vec![loan], "owned result local")?;
            return Ok((incoming, true));
        }
        if let Some(slot) = self.generic_result_slot(&assignment.value) {
            let result = self.evaluate_generic_result(&assignment.value, slot, incoming)?;
            self.retain_dependent_local(assignment, root, result.loans, "generic result local")?;
            return Ok((result.incoming, true));
        }
        // A list of returned views stores the views themselves, never copies of their referents.
        if let Expr::List(entries) = &assignment.value.node
            && let Some((incoming, loans)) = self.dependent_list(entries, &incoming)?
        {
            self.retain_dependent_local(assignment, root, loans, "reference-carrying list")?;
            self.graph.dependent_values.insert(assignment.value.span);
            return Ok((incoming, true));
        }
        // A Result or Option local keeps the source alias until `?` or a match consumes it; a tuple local keeps the
        // whole carrier through its last use without making its borrowed element directly nameable.
        let Some(relation) = self.call_relation(&assignment.value)? else {
            return Ok((incoming, false));
        };
        let Some(payload) = relation.carried else {
            return Ok((incoming, false));
        };
        self.bind_carried_local(assignment, root, relation, payload, false, incoming)
    }

    /// Track a carrier until its payload is extracted. Its loan follows the source place regardless of whether
    /// lowering aliases that place or loads a reference from the carrier.
    fn bind_carried_local(
        &mut self,
        assignment: &AssignmentStmt,
        root: &CanonicalSymbolId,
        relation: super::ViewRelation,
        payload: usize,
        stores_reference: bool,
        incoming: Vec<usize>,
    ) -> Result<(Vec<usize>, bool), Unavailable> {
        let (incoming, path) = self.evaluate_view_call(&assignment.value, relation, incoming)?;
        let loan = path.through.ok_or(Unavailable {
            span: assignment.value.span,
            reason: "carried view has no result loan".into(),
        })?;
        self.retain_local_loan(assignment, root, loan, path)?;
        if !self.tuple_carrier(&assignment.value) {
            let loop_depth = self.loops.len();
            self.carriers.insert(
                root.clone(),
                matches::BoundCarrier {
                    payload,
                    loop_depth,
                    stores_reference,
                },
            );
        }
        Ok((incoming, true))
    }

    /// Record the loans a fresh local's value depends on. A local has one dependency destination; `subject` names
    /// the initializer in the refusal of a second. A selected aggregate view can adopt its hidden source
    /// temporary when its named result is lowered. Other result kinds have no such storage.
    fn retain_dependent_local(
        &mut self,
        assignment: &AssignmentStmt,
        root: &CanonicalSymbolId,
        loans: Vec<LoanId>,
        subject: &str,
    ) -> Result<(), Unavailable> {
        self.root(root, assignment.name_span)?;
        if loans
            .iter()
            .any(|id| matches!(self.graph.loans[id.0].source.root, Root::Temporary { .. }))
            && self
                .checker
                .type_info
                .selected_aggregate_view(assignment.value.span)
                .is_none()
        {
            return Err(Unavailable {
                span: assignment.value.span,
                reason: "a local cannot retain a loan of statement temporary storage".into(),
            });
        }
        if self.graph.dependent_locals.insert(root.clone(), loans).is_some() {
            return Err(Unavailable {
                span: assignment.name_span,
                reason: format!("{subject} has more than one dependency destination"),
            });
        }
        Ok(())
    }

    /// Retain one result loan and its substituted source alias for a fresh unannotated local.
    fn retain_local_loan(
        &mut self,
        assignment: &AssignmentStmt,
        root: &CanonicalSymbolId,
        loan: LoanId,
        path: Path,
    ) -> Result<(), Unavailable> {
        if self.graph.local_loans.insert(root.clone(), loan).is_some() {
            return Err(Unavailable {
                span: assignment.name_span,
                reason: "local declaration has more than one ownership destination".into(),
            });
        }
        self.aliases.insert(root.clone(), path);
        Ok(())
    }

    /// Retain the exact final source access for an explicit Owned initializer, or no access for a fresh value.
    fn retain_owned_initializer(
        &mut self,
        assignment: &AssignmentStmt,
        root: &CanonicalSymbolId,
        source: Option<&Path>,
        incoming: &[usize],
    ) -> Result<(), Unavailable> {
        let access_node = if source.is_some() {
            let [node] = incoming else {
                return Err(Unavailable {
                    span: assignment.value.span,
                    reason: "owned initializer needs one final stored access".into(),
                });
            };
            Some(*node)
        } else {
            None
        };
        let retained = OwnedInitialization {
            initializer: assignment.value.span,
            source: source.map(|source| source.place.clone()),
            access_node,
        };
        if self.graph.owned_locals.insert(root.clone(), retained).is_some() {
            return Err(Unavailable {
                span: assignment.name_span,
                reason: "owned local has more than one initializer".into(),
            });
        }
        Ok(())
    }

    /// Evaluate a stored field destination before its replacement value. Only canonical stored fields participate;
    /// computed setters remain unavailable. A builtin scalar, text, bytes or list update contains its checked
    /// read/operator expression. A static stored projection can reuse it without repeating an effectful destination.
    pub(super) fn field_assignment(
        &mut self,
        assignment: &FieldAssignmentStmt,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let identity = self
            .checker
            .type_info
            .resolved_identity(assignment.target_span)
            .filter(|identity| identity.kind == SemanticSourceTargetKind::Field)
            .ok_or(Unavailable {
                span: assignment.target_span,
                reason: "field write lacks a checked stored identity".into(),
            })?
            .clone();
        let mut path = self.place(&assignment.object)?;
        path.place.projection.push(Projection::Field(identity));
        if let Some(operation) = assignment.compound_op {
            let info = &self.checker.type_info;
            let target = info.expr_type(assignment.target_span);
            let scalar = matches!(
                target,
                Some(ResolvedType::Int | ResolvedType::Float | ResolvedType::Numeric(_) | ResolvedType::Bool)
            );
            let text = operation == crate::ast::CompoundOp::Add
                && matches!(target, Some(ResolvedType::Str | ResolvedType::Bytes))
                && info.resolved_operator_call(assignment.value.span).is_none();
            let list = self.builtin_list_concat_argument(&assignment.value);
            if (!scalar && !text && !list)
                || path
                    .place
                    .projection
                    .iter()
                    .any(|projection| matches!(projection, Projection::Element(_)))
            {
                return Err(Unavailable {
                    span: assignment.target_span,
                    reason: "compound field destination needs checked builtin single-evaluation facts".into(),
                });
            }
        }
        let incoming = self.evaluate_place(&assignment.object, incoming)?;
        let incoming = self.expression(&assignment.value, incoming, true)?;
        let incoming = self.store_held_value(&assignment.value, &path.place, false, incoming)?;
        Ok(self.event(
            incoming,
            Event::Access {
                place: path.place,
                access: if path.through.is_some() {
                    Access::Write
                } else {
                    Access::Replace
                },
                through: path.through,
            },
            assignment.target_span,
        ))
    }

    /// Evaluate a checked collection index write once in source order, then write through the exact projected
    /// owner. Dynamic element identities conservatively overlap in the flow graph, matching indexed reads.
    pub(super) fn index_assignment(
        &mut self,
        assignment: &IndexAssignmentStmt,
        span: Span,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        if self.checker.type_info.resolved_operator_call(span).is_some() {
            return Err(Unavailable {
                span,
                reason: "overloaded index assignment needs its selected call contract".into(),
            });
        }
        let mut path = self.place(&assignment.object)?;
        path.place.projection.push(Projection::Element(assignment.index.span));
        let incoming = self.evaluate_place(&assignment.object, incoming)?;
        let incoming = self.expression(&assignment.index, incoming, false)?;
        let incoming = self.expression(&assignment.value, incoming, true)?;
        let incoming = self.store_held_value(&assignment.value, &path.place, false, incoming)?;
        Ok(self.event(
            incoming,
            Event::Access {
                place: path.place,
                access: Access::Write,
                through: path.through,
            },
            assignment.index.span,
        ))
    }

    /// Builtin compound assignment reads its selected target before the right operand, then writes the
    /// same place. Overloaded operators remain calls whose access contract cannot be inferred from their spelling.
    pub(super) fn compound_assignment(
        &mut self,
        assignment: &CompoundAssignmentStmt,
        span: Span,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let info = &self.checker.type_info;
        let identity = info
            .resolved_write_identity(assignment.name_span, &assignment.name)
            .ok_or(Unavailable {
                span: assignment.name_span,
                reason: "compound target lacks a checked identity".into(),
            })?
            .clone();
        let target = info.resolved_write_type(assignment.name_span, &assignment.name);
        let scalar_target = match target {
            Some(ResolvedType::RefMut(referent)) if self.aliases.contains_key(&identity) => Some(referent.as_ref()),
            target => target,
        };
        let scalar = matches!(
            scalar_target,
            Some(ResolvedType::Int | ResolvedType::Float | ResolvedType::Numeric(_) | ResolvedType::Bool)
        );
        let checked_local_list = identity.kind == SemanticSourceTargetKind::Local
            && !self.aliases.contains_key(&identity)
            && assignment.op == crate::ast::CompoundOp::Add
            && matches!(target, Some(ResolvedType::Generic(name, _))
                if incan_lang::lang::types::collections::from_str(name)
                    == Some(incan_lang::lang::types::collections::CollectionTypeId::List))
            && info
                .expr_type(assignment.value.span)
                .zip(target)
                .is_some_and(|(value, target)| self.same_source_value_type(value, target));
        // Text and bytes joins read both operands and write a fresh value, so `+=` on either has the same contract.
        let checked_text = assignment.op == crate::ast::CompoundOp::Add
            && info.expr_type(assignment.value.span).is_some_and(|value| match target {
                Some(ResolvedType::Str) => super::super::super::helpers::is_str_like(value),
                Some(ResolvedType::Bytes) => super::super::super::helpers::is_bytes_like(value),
                _ => false,
            });
        if info.resolved_operator_call(span).is_some() || (!scalar && !checked_local_list && !checked_text) {
            return Err(Unavailable {
                span,
                reason: "compound operator needs selected callable access facts".into(),
            });
        }
        let path = match self.aliases.get(&identity) {
            Some(path) => path.clone(),
            None => Path {
                place: self.root(&identity, assignment.name_span)?,
                through: None,
            },
        };
        let incoming = self.event(
            incoming,
            Event::Access {
                place: path.place.clone(),
                access: Access::Read,
                through: path.through,
            },
            assignment.name_span,
        );
        let incoming = self.expression(&assignment.value, incoming, false)?;
        // A list extended in place keeps every loan its new elements hold, as an append does.
        let incoming = self.store_held_value(&assignment.value, &path.place, false, incoming)?;
        Ok(self.event(
            incoming,
            Event::Access {
                place: path.place,
                access: Access::Write,
                through: path.through,
            },
            assignment.name_span,
        ))
    }

    /// Build the common header and poll edges of a statement loop or eager comprehension. A stored iterable remains
    /// shared-borrowed through every poll, while an iterator result reuses the loans retained by that result.
    pub(super) fn for_header(
        &mut self,
        pattern: &Spanned<crate::ast::Pattern>,
        iter: &Spanned<Expr>,
        span: Span,
        incoming: Vec<usize>,
    ) -> Result<(usize, Vec<usize>), Unavailable> {
        if self.checker.type_info.protocols.iterations.contains_key(&iter.span)
            || self.checker.type_info.protocols.iterations.contains_key(&span)
        {
            return Err(Unavailable {
                span: iter.span,
                reason: "protocol iteration needs checked callable access facts".into(),
            });
        }
        let fresh_pattern_items = self.register_fresh_loop_pattern(pattern);
        let candidate = self.checker.loop_item_candidates.get(&iter.span).cloned();
        let takes_items = self.checker.type_info.for_loop_takes_items(iter.span);
        let iterable = if takes_items { None } else { self.optional_place(iter)? };
        // A static reader written in the loop header is the loop's own lazy value: it retains its source like a
        // bound reader, rather than taking the ordinary iteration access of a call.
        let static_reader = self.static_effects.is_some() && self.retains_lazy_value(iter);
        let retained = if takes_items || (self.uses_ordinary_iteration_access(iter.span) && !static_reader) {
            None
        } else {
            self.retained_result(iter, incoming.clone(), false)?
        };
        let mut evaluated = match &retained {
            Some(result) => result.incoming.clone(),
            None => self.expression(iter, incoming, takes_items)?,
        };
        let direct_read = evaluated.first().copied().filter(|_| evaluated.len() == 1);
        // A static reader carries its loans in the retained result, added after the poll below.
        let (mut item_loans, item_sources, mut evaluated) = if static_reader && retained.is_some() {
            (Default::default(), Default::default(), evaluated)
        } else {
            self.iterable_holdings(iter, evaluated)?
        };
        let iteration = match iterable {
            Some(path) => {
                let place = path.place.clone();
                let loan = self.call_loan(path, false, false, iter.span);
                self.graph.direct_iteration_loans.insert(loan);
                evaluated = self.event(evaluated, Event::Borrow(loan), iter.span);
                Some((loan, place))
            }
            None => None,
        };
        let transfer = self.event(evaluated, Event::Nothing, iter.span)[0];
        let header = self.event(vec![transfer], Event::Nothing, span)[0];
        // The poll reads the iterable through its loan; exhaustion leaves the loop from here.
        let mut poll = match &iteration {
            Some((loan, place)) => self.event(
                vec![header],
                Event::Access {
                    place: place.clone(),
                    access: Access::Read,
                    through: Some(*loan),
                },
                iter.span,
            ),
            None => vec![header],
        };
        let retained_loans = retained.as_ref().map(|result| result.loans.clone()).unwrap_or_else(|| {
            super::super::checked_graph_place(iter, &self.checker.type_info)
                .map(|place| self.graph.stored_dependencies(&place).to_vec())
                .unwrap_or_default()
        });
        poll = self.poll_static_environments(&retained_loans, iter.span, poll);
        if let Some(result) = retained {
            item_loans.extend(result.loans.iter().copied());
            poll = self.poll_retained_loans(&result.loans, iter.span, poll)?;
        }
        if let Some(candidate) = candidate {
            for item in &candidate.items {
                let root = Root::Binding(item.clone());
                // The loop scope has closed before the callable graph is projected, so its ephemeral item bindings
                // are no longer in the symbol table's local inventory. The header creates each item as a fresh,
                // transferable owner; register that permission from the retained checked identity.
                self.graph.permissions.insert(
                    root.clone(),
                    Permission {
                        exclusive: false,
                        // The source binding remains immutable to authored assignments; the graph needs write
                        // permission only for the loop header's producer-owned replacement on every poll.
                        writable: true,
                        transferable: true,
                        caller_visible: false,
                    },
                );
                self.constrained.insert(root);
            }
            let transfer = iteration.map(|(loan, _)| super::super::loop_items::TransferNodes {
                loan,
                read: direct_read,
                transfer,
                poll: poll[0],
            });
            self.graph
                .item_taking_loops
                .insert(iter.span, super::super::loop_items::GraphLoop { candidate, transfer });
        }
        for item in fresh_pattern_items {
            poll = self.event(
                poll,
                Event::Access {
                    place: Place {
                        root: Root::Binding(item),
                        projection: Vec::new(),
                    },
                    access: Access::Replace,
                    through: None,
                },
                pattern.span,
            );
        }
        let poll = self.store_held_pattern(pattern, &item_loans, &item_sources, poll)?;
        Ok((header, poll))
    }

    /// Each poll of an iterator result reads its retained sources through the loans the iterator holds.
    fn poll_retained_loans(
        &mut self,
        loans: &[LoanId],
        span: Span,
        mut poll: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        for &loan in loans {
            let source = self
                .graph
                .loans
                .get(loan.0)
                .map(|loan| loan.source.clone())
                .ok_or(Unavailable {
                    span,
                    reason: "iterator loop has no retained source loan".into(),
                })?;
            poll = self.event(
                poll,
                Event::Access {
                    place: source,
                    access: Access::Read,
                    through: Some(loan),
                },
                span,
            );
        }
        Ok(poll)
    }

    /// Register each canonical local a loop pattern binds as a fresh owner replaced on every poll, and return them in
    /// pattern order.
    fn register_fresh_loop_pattern(
        &mut self,
        pattern: &Spanned<crate::ast::Pattern>,
    ) -> Vec<incan_semantics_core::CanonicalSymbolId> {
        let mut items = Vec::new();
        self.collect_fresh_loop_pattern(pattern, &mut items);
        items
    }

    /// Collect canonical loop-pattern locals whose whole roots are replaced at the start of every poll.
    fn collect_fresh_loop_pattern(
        &mut self,
        pattern: &Spanned<crate::ast::Pattern>,
        items: &mut Vec<incan_semantics_core::CanonicalSymbolId>,
    ) {
        match &pattern.node {
            crate::ast::Pattern::Binding(name) | crate::ast::Pattern::MutBinding(name) => {
                if let Some(identity) = self
                    .checker
                    .type_info
                    .resolved_write_identity(pattern.span, name)
                    .filter(|identity| identity.kind == incan_semantics_core::SemanticSourceTargetKind::Local)
                    .cloned()
                {
                    self.fresh_loop_locals.insert(identity.clone());
                    self.graph
                        .permissions
                        .entry(Root::Binding(identity.clone()))
                        .or_insert(Permission {
                            exclusive: false,
                            // The binding stays source-immutable; only the authenticated loop poll replaces it.
                            writable: true,
                            transferable: true,
                            caller_visible: false,
                        });
                    items.push(identity);
                }
            }
            crate::ast::Pattern::Tuple(pattern_items) => {
                for item in pattern_items {
                    self.collect_fresh_loop_pattern(item, items);
                }
            }
            crate::ast::Pattern::Group(inner) => self.collect_fresh_loop_pattern(inner, items),
            _ => {}
        }
    }

    /// Iterate an evaluated iterable. A stored iterable stays shared-borrowed while the loop runs: each poll at the
    /// header reads through that loan, so the back edge keeps it live across the body and an edit of the iterable
    /// there conflicts. A loop that takes the list's items consumes it instead. The item is a fresh local declared at
    /// each poll; it is an owned value, never a view of the iterable.
    pub(super) fn for_loop(
        &mut self,
        loop_: &ForStmt,
        span: Span,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let (header, poll) = self.for_header(&loop_.pattern, &loop_.iter, span, incoming)?;
        self.loops.push(LoopEdges {
            header,
            breaks: Vec::new(),
        });
        let body = self.block(&loop_.body, poll.clone())?;
        self.connect(&body, header);
        let edges = self.loops.pop().ok_or(Unavailable {
            span,
            reason: "missing loop owner".into(),
        })?;
        Ok(poll.into_iter().chain(edges.breaks).collect())
    }

    /// Project explicit branches, loop back-edges and exits. Unsupported statement effects refuse the whole profile.
    pub(super) fn statement(
        &mut self,
        statement: &Spanned<Statement>,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        match &statement.node {
            Statement::Pass => Ok(incoming),
            Statement::Expr(Spanned {
                node: Expr::Match(scrutinee, arms),
                ..
            }) => self.match_statement(scrutinee, arms, matches::MatchUse::Statement, incoming),
            // A discarded returned view still borrows its source for the call; its result loan is never used. A
            // discarded call that carries a view drops its carrier the same way, with its view and its error.
            Statement::Expr(value) => match self.view_source(value)? {
                Some(view) => Ok(self.evaluate_view_source(value, view, incoming)?.0),
                None => match self.call_relation(value)?.filter(|relation| relation.carried.is_some()) {
                    Some(relation) => Ok(self.evaluate_view_call(value, relation, incoming)?.0),
                    None => self.discard_expression_result(value, incoming),
                },
            },
            Statement::Assert(assertion) => self.assert_statement(statement.span, assertion, incoming),
            Statement::Return(value) => self.return_statement(statement.span, value.as_ref(), incoming),
            Statement::Assignment(assignment) => self.assignment(assignment, statement.span, incoming),
            Statement::TupleUnpack(unpack) => self.tuple_unpack(unpack, incoming),
            Statement::ChainedAssignment(chain) => self.chained_assignment(chain, incoming),
            Statement::FieldAssignment(assignment) => self.field_assignment(assignment, incoming),
            Statement::IndexAssignment(assignment) => self.index_assignment(assignment, statement.span, incoming),
            Statement::CompoundAssignment(assignment) => self.compound_assignment(assignment, statement.span, incoming),
            Statement::If(branch) => self.if_statement(branch, incoming),
            Statement::While(loop_) => self.while_statement(statement.span, loop_, incoming),
            Statement::Loop(loop_) => self.loop_block(&loop_.body, statement.span, incoming),
            Statement::For(loop_) => self.for_loop(loop_, statement.span, incoming),
            Statement::Break(None) => {
                self.loops
                    .last_mut()
                    .ok_or(Unavailable {
                        span: statement.span,
                        reason: "break without loop".into(),
                    })?
                    .breaks
                    .extend(incoming);
                Ok(Vec::new())
            }
            Statement::Break(Some(value)) => {
                let outgoing = self.expression(value, incoming, true)?;
                self.loops
                    .last_mut()
                    .ok_or(Unavailable {
                        span: statement.span,
                        reason: "break without loop".into(),
                    })?
                    .breaks
                    .extend(outgoing);
                Ok(Vec::new())
            }
            Statement::Continue => {
                let header = self
                    .loops
                    .last()
                    .ok_or(Unavailable {
                        span: statement.span,
                        reason: "continue without loop".into(),
                    })?
                    .header;
                self.connect(&incoming, header);
                Ok(Vec::new())
            }
            _ => Err(Unavailable {
                span: statement.span,
                reason: "statement needs additional checked dependency facts".into(),
            }),
        }
    }

    /// Keep a consuming invocation's source effects while discarding its abstract return value. The statement
    /// retains no loan from that result after the invocation completes.
    fn discard_expression_result(
        &mut self,
        expression: &Spanned<Expr>,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let consumes = self
            .checker
            .type_info
            .resolved_operator_call(expression.span)
            .is_some_and(|call| call.kind == crate::typechecker::ResolvedOperatorKind::ConsumingCall);
        if !consumes {
            return self.expression(expression, incoming, false);
        }
        self.independent_call_results.insert(expression.span);
        let result = self.expression(expression, incoming, false);
        self.independent_call_results.remove(&expression.span);
        result
    }

    /// Evaluate a checked assertion with no payload bindings. The text message is read only on the failure path, so the
    /// message's transfers never reach the statements that follow.
    fn assert_statement(
        &mut self,
        span: Span,
        assertion: &crate::ast::AssertStmt,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let Some(condition) = super::super::assertion_observation(&assertion.kind) else {
            return Err(Unavailable {
                span,
                reason: "pattern assertion needs checked binding access".into(),
            });
        };
        if matches!(assertion.kind, crate::ast::AssertKind::Condition(_))
            && self.checker.type_info.expr_type(condition.span) != Some(&ResolvedType::Bool)
        {
            return Err(Unavailable {
                span: condition.span,
                reason: "assertion truthiness needs checked callable access".into(),
            });
        }
        let incoming = self.expression(condition, incoming, false)?;
        if let Some(message) = &assertion.message {
            if !matches!(
                self.checker.type_info.expr_type(message.span),
                Some(ResolvedType::Str | ResolvedType::FrozenStr)
            ) {
                return Err(Unavailable {
                    span: message.span,
                    reason: "assertion message needs checked display access".into(),
                });
            }
            // The failure message is evaluated only on the terminating failure path. Its reads remain in
            // the graph, but its transfers do not flow into statements on the successful path.
            self.expression(message, incoming.clone(), false)?;
        }
        Ok(incoming)
    }

    /// Evaluate a return against the body's declared result relation: a returned view, carried view or aggregate view
    /// must return its declared source, an owned dependency must return a value, and any other returned value escapes
    /// with its retained result loans. A return has no successors.
    fn return_statement(
        &mut self,
        span: Span,
        value: Option<&Spanned<Expr>>,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        match (value, self.view.clone(), self.owned_source.clone()) {
            (Some(value), Some((_, source)), None) if let Some(expected) = self.returned_payload_type.clone() => {
                self.return_payload_reference(value, &expected, &source, incoming)?;
            }
            (Some(value), Some((exclusive, source)), None)
                if !self.view_component.is_empty() && self.view_carried.is_none() =>
            {
                self.aggregate_return(value, &self.view_component.clone(), exclusive, &source, incoming)?;
            }
            (Some(value), Some((exclusive, source)), None) => match self.view_carried {
                Some(payload) => self.carried_return(value, payload, exclusive, &source, incoming)?,
                None => {
                    self.view_return(value, exclusive, &source, incoming)?;
                }
            },
            (None, Some(_), None) => self.view_errors.push(view_error(
                "A returned view must return its declared source place",
                span,
            )),
            (Some(value), None, Some(source)) => {
                self.owned_return(value, &source, incoming)?;
            }
            (None, None, Some(_)) => {
                return Err(Unavailable {
                    span,
                    reason: "owned result dependency requires a returned value".into(),
                });
            }
            (Some(value), None, None) => {
                let mut expression = value;
                while let Expr::Paren(inner) = &expression.node {
                    expression = inner;
                }
                if matches!(expression.node, Expr::Closure(..) | Expr::Partial(_))
                    || self.bound_method_value(expression)
                {
                    self.return_closure(expression, incoming)?;
                } else if let Some(result) = self.retained_result(value, incoming.clone(), true)? {
                    self.escape_leaving_result(value, result)?;
                } else if let Some(result) = self.stored_result(value, incoming.clone())? {
                    self.escape_leaving_result(value, result)?;
                } else {
                    self.leaving_value(value, incoming, false)?;
                }
            }
            (None, None, None) => {}
            (_, Some(_), Some(_)) => {
                return Err(Unavailable {
                    span,
                    reason: "result cannot be both a returned view and owned dependency".into(),
                });
            }
        }
        Ok(Vec::new())
    }

    /// Project an unconditional loop's common edges. A break evaluates its value before recording an exit, and
    /// reaching the end of the body or a continue returns to the header.
    pub(super) fn loop_block(
        &mut self,
        body: &[Spanned<Statement>],
        span: Span,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let header = self.event(incoming, Event::Nothing, span)[0];
        self.loops.push(LoopEdges {
            header,
            breaks: Vec::new(),
        });
        let frontier = self.block(body, vec![header])?;
        self.connect(&frontier, header);
        Ok(self
            .loops
            .pop()
            .ok_or(Unavailable {
                span,
                reason: "missing loop owner".into(),
            })?
            .breaks)
    }

    /// Project a while loop: its condition, or its dictionary lookup binding, guards the body, the body loops back to
    /// the header, and the loop exits when the condition fails or through a break.
    fn while_statement(
        &mut self,
        span: Span,
        loop_: &crate::ast::WhileStmt,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let header = self.event(incoming, Event::Nothing, span)[0];
        self.loops.push(LoopEdges {
            header,
            breaks: Vec::new(),
        });
        let (condition, exit, scoped_bindings) = self.condition(&loop_.condition, vec![header])?;
        let body = self.block(&loop_.body, condition.clone())?;
        self.leave_pattern_bindings(&scoped_bindings);
        self.connect(&body, header);
        let loop_ = self.loops.pop().ok_or(Unavailable {
            span,
            reason: "missing loop owner".into(),
        })?;
        Ok(exit.into_iter().chain(loop_.breaks).collect())
    }
}
