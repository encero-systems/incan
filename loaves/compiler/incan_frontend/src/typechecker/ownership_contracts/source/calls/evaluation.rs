//! The steps of one canonical call's evaluation: admitting its result shape, evaluating a by-value or borrowed
//! receiver and each written argument, and completing the invocation with every loan it holds.

use super::super::super::flow::{InputEvaluation, Invocation, InvocationArgument, ValueUseKind};
use super::super::super::{InputCall, InputCallKind};
use super::super::call_results::{conditional_result, plain_result};
use super::super::retained_results::RetainedResult;
use super::super::value_uses::OrdinaryArgumentKind;
use super::super::{Access, Builder, Event, LoanId, OwnershipMode, Path, ResolvedType, Root, SourceSlot, Unavailable};
use super::two_phase::{Reservation, ReservedSlot};
use crate::ast::{CallArg, Expr, ParamKind, Receiver, Span, Spanned};
use incan_lang::lang::builtins::BuiltinMethodId;
use incan_semantics_core::IncanInputAccess;

/// The evaluated value and its selected invocation access.
struct MaterializedArgument {
    access: IncanInputAccess,
    loan: Option<LoanId>,
    result: RetainedResult,
    reserved: bool,
    /// The source place of a returned view passed as this argument, when the argument expression names no place.
    view_place: Option<super::super::Place>,
}

impl Builder<'_> {
    /// Activate the call's reserved loans, record its completion, and keep every loan the invocation holds live through
    /// it with a final read of each source, independently of how the callee body uses it. One invocation per call.
    pub(super) fn complete_invocation(
        &mut self,
        span: Span,
        mut invocation: Invocation,
        reservations: &[Reservation],
        mut incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        incoming = self.activate_reservations(reservations, &mut invocation, incoming)?;
        invocation.completion_node = self.graph.nodes.len();
        incoming = self.event(incoming, Event::Nothing, span);
        // ---- Invocation retains every loan, independently of callee body use ----
        for id in self.graph.invocation_loan_uses(&invocation) {
            let loan = &self.graph.loans[id.0];
            invocation.final_accesses.push(self.graph.nodes.len());
            incoming = self.event(
                incoming,
                Event::Access {
                    place: loan.source.clone(),
                    access: Access::Read,
                    through: Some(id),
                },
                span,
            );
        }
        if self.graph.invocations.insert(span, invocation).is_some() {
            return Err(Unavailable {
                span,
                reason: "invocation has more than one checked argument binding".into(),
            });
        }
        Ok(incoming)
    }

    /// Refuse a selected callable whose contract names a nested or returned-reference parameter component, or whose
    /// parameters include packed or partially preset slots: such calls need dependency facts this profile lacks.
    pub(super) fn require_supported_call_shape(
        call: &InputCall,
        contract: Option<&crate::ownership_metadata::CheckedOwnershipContract>,
        span: Span,
    ) -> Result<(), Unavailable> {
        if contract.is_some_and(|contract| {
            contract.modes.iter().any(|mode| {
                mode.component.parameter.is_some()
                    && (!mode.component.children.is_empty() || mode.mode == OwnershipMode::Reference)
            })
        }) || call
            .parameters
            .iter()
            .any(|parameter| parameter.kind != ParamKind::Normal || parameter.is_partial_preset)
        {
            return Err(Unavailable {
                span,
                reason: "call needs returned or packed-argument dependency facts".into(),
            });
        }
        Ok(())
    }

    /// Classify the call's result: a returned or carried view, a native or owned dependency, an independent result
    /// the checker proved, or a plain value. Any other result needs retained dependency facts and is refused.
    pub(super) fn call_result_shape(
        &mut self,
        call: &InputCall,
        contract: Option<&crate::ownership_metadata::CheckedOwnershipContract>,
        has_view: bool,
        receiver: Option<&Spanned<Expr>>,
        arguments: &[CallArg],
        span: Span,
    ) -> Result<CallResultShape, Unavailable> {
        let result = self.checker.type_info.expr_type(span).ok_or(Unavailable {
            span,
            reason: "missing call result type".into(),
        })?;
        let native_dependencies = if call.kind == InputCallKind::Native || self.checker.ordinary_borrowed_result(span) {
            self.checker
                .native_result_dependencies(span)
                .map_err(|reason| Unavailable { span, reason })?
        } else {
            None
        };
        let native_independent_result =
            call.kind == InputCallKind::Native && self.checker.native_result_is_independent(span);
        let owned_independent_result = crate::ownership_metadata::owned_result(contract)
            .map_err(|reason| Unavailable {
                span,
                reason: reason.into(),
            })?
            .is_some()
            && contract.is_some_and(|contract| contract.result_source.is_none());
        let owned_dependent_result = crate::ownership_metadata::owned_result_source(contract)
            .map_err(|reason| Unavailable {
                span,
                reason: reason.into(),
            })?
            .is_some();
        // Operator syntax shares input admission but does not yet project result-source relationships.
        // Keep every declared, generic or native dependency refused until that syntax can retain it.
        if (has_view
            || owned_dependent_result
            || call.generic_result_source.is_some()
            || native_dependencies
                .as_ref()
                .is_some_and(|relation| !relation.sources.is_empty()))
            && self
                .checker
                .type_info
                .resolved_operator_call(span)
                .is_some_and(|operation| {
                    matches!(
                        operation.kind,
                        crate::typechecker::ResolvedOperatorKind::Binary
                            | crate::typechecker::ResolvedOperatorKind::Index
                    )
                })
        {
            return Err(Unavailable {
                span,
                reason: "operator result needs retained dependency facts".into(),
            });
        }
        let clone_result = self.checked_clone_call(span);
        // A held function type has no result-source clause. Its owned result can enter the graph directly when
        // the checked type holds neither a source nor a native loan.
        let independent_callable_result = self.checker.held_function_result_has_no_loan(span, result)
            || (self.projecting_ordinary_inputs()
                && call.kind == InputCallKind::Indirect
                && !self.checker.type_holds_borrow(result)
                && !self.checker.type_holds_source_storage_loan(result));
        let path_join_independent_result =
            self.checked_standard_path_join_result(receiver, arguments, span, call, result);
        let selected_result_map_err = call.callee
            == crate::symbols::canonical_builtin_member_identity("Result", "map_err")
            && call.receiver == Some(Receiver::Immutable)
            && self.checker.type_info.resolved_builtin_method_call(span)
                == Some(BuiltinMethodId::Result(
                    incan_lang::lang::surface::result_methods::ResultMethodId::MapErr,
                ));
        // A native call that lends nothing returns a value that cannot keep a borrow of the caller's storage.
        let lends_nothing = call.kind == InputCallKind::Native
            && (call.receiver.is_none() || self.checker.type_info.native_value_receiver(span))
            && contract.is_some_and(|contract| {
                contract
                    .modes
                    .iter()
                    .all(|mode| !matches!(mode.mode, OwnershipMode::Borrowed | OwnershipMode::BorrowedMut))
            });
        let result_requirement = (call.kind == InputCallKind::Explicit
            && contract.is_some_and(|contract| {
                contract.result_source.is_none() && contract.modes.iter().all(|mode| mode.component.parameter.is_some())
            })
            && conditional_result(result))
        .then(|| result.clone());
        let closed_source_result = self.closed_source_call_result(call, contract, result);
        // A source value with stored loans follows the evaluated inputs into its holder; it is not an opaque native
        // result whose lifetime relationship needs rustc evidence.
        let structural_result = call.kind == InputCallKind::Ordinary && self.value_holds_loan(result);
        if !has_view
            && native_dependencies.is_none()
            && !native_independent_result
            && !owned_independent_result
            && !owned_dependent_result
            && !clone_result
            && !path_join_independent_result
            && !plain_result(result)
            && !independent_callable_result
            && result_requirement.is_none()
            && !closed_source_result
            && !structural_result
            && call.generic_result_source.is_none()
            && !lends_nothing
            && !self.independent_call_results.contains(&span)
            && !selected_result_map_err
            && !(call.kind == InputCallKind::Ordinary && call.parameters.is_empty())
        {
            return Err(Unavailable {
                span,
                reason: "call result needs retained dependency facts".into(),
            });
        }
        Ok(CallResultShape {
            result_requirement,
            selected_result_map_err,
            path_join_independent_result,
            check_retained_sources: !has_view
                && !structural_result
                && !owned_dependent_result
                && !owned_independent_result
                && !native_independent_result
                && native_dependencies.is_none()
                && call.generic_result_source.is_none(),
        })
    }

    /// Check the selected source contract for a result that carries no checked input relation or storage loan.
    pub(super) fn closed_source_call_result(
        &self,
        call: &InputCall,
        contract: Option<&crate::ownership_metadata::CheckedOwnershipContract>,
        result: &ResolvedType,
    ) -> bool {
        matches!(call.kind, InputCallKind::Ordinary | InputCallKind::Explicit)
            && call.generic_result_source.is_none()
            && contract.is_none_or(|contract| contract.result_source.is_none())
            && !self.checker.type_holds_borrow(result)
            && !self.checker.type_holds_source_storage_loan(result)
    }

    /// Opaque values can carry their input's stored dependencies. Invocation-only loans do not carry into
    /// the result, but loans held by the values themselves need a selected result relation.
    pub(super) fn invocation_has_stored_dependencies(&self, invocation: &Invocation) -> bool {
        let stores_loans = |place: &super::super::Place| !self.graph.stored_dependencies(place).is_empty();
        !invocation.receiver_dependencies.is_empty()
            || invocation.receiver_source.as_ref().is_some_and(stores_loans)
            || invocation
                .receiver
                .is_some_and(|loan| stores_loans(&self.graph.loans[loan.0].source))
            || invocation
                .arguments
                .iter()
                .any(|argument| !argument.dependencies.is_empty() || argument.source.as_ref().is_some_and(stores_loans))
    }

    /// Classify the executable proof of the selected `Result.map_err` receiver and callback. A capture requires
    /// its own ownership proof and cannot use the capture-free executable route.
    pub(super) fn map_err_receiver_use(
        &mut self,
        receiver: &Spanned<Expr>,
        arguments: &[CallArg],
        span: Span,
    ) -> Result<super::super::value_uses::ValueUsePlan, Unavailable> {
        if let [CallArg::Positional(callback) | CallArg::Named(_, callback)] = arguments
            && self
                .checker
                .closure_captures(callback.span)
                .is_some_and(|captures| !captures.is_empty())
        {
            return Err(Unavailable {
                span,
                reason: "selected Result.map_err callback needs checked capture dependencies".into(),
            });
        }
        self.classify_value_use(
            receiver,
            super::super::value_uses::ValueUseContext::CallReceiver {
                invocation: span,
                arguments,
            },
        )?
        .ok_or(Unavailable {
            span,
            reason: "selected Result.map_err receiver needs checked retained dependency facts".into(),
        })
    }

    /// Evaluate a receiver the native callee takes by value: it is consumed, and the result keeps the loans its value
    /// depended on.
    pub(super) fn evaluate_native_value_receiver(
        &mut self,
        receiver: &Spanned<Expr>,
        start_node: usize,
        mut incoming: Vec<usize>,
        invocation: &mut Invocation,
    ) -> Result<Vec<usize>, Unavailable> {
        let receiver_path = self.optional_place(receiver)?;
        let retained_alias = receiver_path.as_ref().and_then(|path| path.through);
        let source = receiver_path.map(|path| path.place);
        if let Some(source) = &source {
            self.constrained.insert(source.root.clone());
        }
        let mut dependencies = if self.prospective && source.is_none() {
            let result = self.evaluate_input_value(receiver, incoming, true)?;
            incoming = result.incoming;
            result.loans
        } else if let Some(relation) = self.native_result_relation(receiver)? {
            let (evaluated, dependencies) = self.evaluate_native_result(receiver, &relation, incoming)?;
            incoming = evaluated;
            dependencies
        } else {
            let dependencies = source
                .as_ref()
                .and_then(|source| match &source.root {
                    Root::Binding(identity) => self.graph.dependent_locals.get(identity).cloned(),
                    Root::Temporary { .. } | Root::DeferredEnvironment { .. } => None,
                })
                .unwrap_or_default();
            incoming = self.expression(receiver, incoming, true)?;
            dependencies
        };
        if let Some(alias) = retained_alias
            && !dependencies.contains(&alias)
            && self
                .checker
                .type_info
                .expr_type(receiver.span)
                .is_some_and(|ty| self.checker.type_holds_native_signature_loan(ty))
        {
            dependencies.push(alias);
        }
        let source_node = source.as_ref().map(|_| self.graph.nodes.len() - 1);
        let end_node = self.graph.nodes.len();
        incoming = self.event(incoming, Event::Nothing, receiver.span);
        invocation.receiver_owned = true;
        invocation.receiver_source = source;
        invocation.receiver_dependencies = dependencies;
        invocation.receiver_evaluation = Some(InputEvaluation {
            start_node,
            end_node,
            source_node,
        });
        Ok(incoming)
    }

    /// Evaluate a borrowed receiver: a chained view, an aggregate temporary, a classified `map_err` receiver or a
    /// stored place, lent to the call under one receiver loan. A `mut self` receiver outside the whole-body proof is
    /// reserved as a shared loan until the call. A selected call-result observation retains its exact value-use
    /// classification in prospective local-borrow analysis too.
    pub(super) fn evaluate_borrowed_receiver(
        &mut self,
        call: &InputCall,
        receiver: &Spanned<Expr>,
        span: Span,
        start_node: usize,
        receiver_value_use: Option<super::super::value_uses::ValueUsePlan>,
        mut incoming: Vec<usize>,
        (invocation, reservations): CallTracking<'_>,
    ) -> Result<Vec<usize>, Unavailable> {
        // A chained direct view continues on the place its inner call substituted. An aggregate temporary
        // owns distinct storage while retaining the loans carried by that value, so the outer call borrows
        // the temporary and keeps every carried dependency live through invocation.
        let source = if (self.prospective && receiver_value_use.is_none()) || self.retaining_call_projection(receiver) {
            let (source, result) = self.borrowed_call_input(receiver, span, incoming)?;
            incoming = result.incoming;
            invocation.receiver_dependencies = result.loans;
            source
        } else {
            let (source, result) = self.executable_borrowed_receiver(receiver, span, receiver_value_use, incoming)?;
            incoming = result.incoming;
            invocation.receiver_dependencies = result.loans;
            source
        };
        // A `mut self` receiver gets its checked reservation in the native borrow profile.
        let mutable = call.receiver == Some(Receiver::Mutable);
        let reserved = mutable && self.checker.native_borrow_pass;
        let loan = self.call_loan(source, mutable && !reserved, mutable && !reserved, receiver.span);
        if reserved {
            reservations.push(Reservation {
                slot: ReservedSlot::Receiver,
                loan,
                writable: true,
                span: receiver.span,
            });
        }
        let source_node = self.graph.nodes.len();
        incoming = self.event(incoming, Event::Borrow(loan), receiver.span);
        let end_node = self.graph.nodes.len();
        incoming = self.event(incoming, Event::Nothing, receiver.span);
        invocation.receiver = Some(loan);
        invocation.receiver_evaluation = Some(InputEvaluation {
            start_node,
            end_node,
            source_node: Some(source_node),
        });
        Ok(incoming)
    }

    /// Keep executable admission on its current proof while deriving the receiver's place and dependencies.
    fn executable_borrowed_receiver(
        &mut self,
        receiver: &Spanned<Expr>,
        span: Span,
        receiver_value_use: Option<super::super::value_uses::ValueUsePlan>,
        incoming: Vec<usize>,
    ) -> Result<(Path, RetainedResult), Unavailable> {
        let aggregate = self
            .call_relation(receiver)?
            .filter(|relation| !relation.component.is_empty() && relation.carried.is_none());
        let generic_slot = self.generic_result_slot(receiver);
        let result = match (aggregate, generic_slot) {
            (Some(relation), _) => {
                let (evaluated, dependencies) = self.evaluate_aggregate_view_call(receiver, relation, incoming)?;
                RetainedResult {
                    incoming: evaluated,
                    loans: dependencies,
                }
            }
            (None, Some(slot)) => self.evaluate_generic_result(receiver, slot, incoming)?,
            (None, None) => {
                if let Some(plan) = receiver_value_use {
                    RetainedResult {
                        incoming: self.apply_value_use(receiver, plan, incoming)?,
                        loans: Vec::new(),
                    }
                } else {
                    let (source, evaluated) = self.borrowed_input_source(receiver, span, incoming)?;
                    return Ok((
                        source,
                        RetainedResult {
                            incoming: evaluated,
                            loans: Vec::new(),
                        },
                    ));
                }
            }
        };
        Ok((self.call_temporary(receiver.span, span), result))
    }

    /// Evaluate one written argument slot and link its source event and completion marker to the invocation.
    pub(super) fn evaluate_call_argument(
        &mut self,
        site: &CallSite<'_>,
        written_position: usize,
        expression: &Spanned<Expr>,
        slot: Option<usize>,
        incoming: Vec<usize>,
        (invocation, reservations): CallTracking<'_>,
    ) -> Result<Vec<usize>, Unavailable> {
        let slot = slot.ok_or(Unavailable {
            span: expression.span,
            reason: "missing selected argument slot".into(),
        })?;
        let access = self
            .checker
            .type_info
            .selected_input_access(site.call, site.contract, slot)
            .map_err(|reason| Unavailable {
                span: expression.span,
                reason: reason.into(),
            })?;
        if access == IncanInputAccess::Owned
            && let Some(path) = self.reusable_callable_input(site.call.kind, expression)
        {
            let (outgoing, argument) =
                self.reusable_callable_argument(path, expression, (slot, written_position), incoming)?;
            invocation.arguments.push(argument);
            return Ok(outgoing);
        }
        if access == IncanInputAccess::Owned && self.owns_closure_input(site.call.kind, expression) {
            let (outgoing, argument) =
                self.owned_closure_argument(site.call.kind, expression, (slot, written_position), incoming)?;
            invocation.arguments.push(argument);
            return Ok(outgoing);
        }
        // An independent closure uses the selected ordinary slot just like other stored callable values.
        if let Some(closure) = self.closure_local(expression)
            && (!self.closures[&closure].borrowed.is_empty()
                || self.checker.closure_parameter_only_called(&site.call.callee, slot))
        {
            let (outgoing, argument) = self.closure_argument(
                &closure,
                &site.call.callee,
                expression,
                (slot, written_position),
                incoming,
            )?;
            invocation.arguments.push(argument);
            return Ok(outgoing);
        }
        let direct_field =
            super::super::call_results::direct_call_field_projection(&self.checker.type_info, expression).is_some();
        let (source, closed_enum_parameter_observer) =
            if direct_field || self.checker.type_info.text_path_argument_owns(expression.span) {
                (None, false)
            } else {
                (
                    self.optional_place(expression)?.map(|path| path.place),
                    self.closed_enum_parameter_argument(
                        expression,
                        &site.call.parameters[slot],
                        site.call.kind == InputCallKind::Ordinary,
                    )?,
                )
            };
        let start_node = self.graph.nodes.len();
        let incoming = self.event(incoming, Event::Nothing, expression.span);
        let mut value = self.materialize_argument(
            site,
            expression,
            slot,
            access,
            source.as_ref(),
            closed_enum_parameter_observer,
            incoming,
        )?;
        let source = source.or_else(|| value.view_place.take());
        let (evaluation, incoming) = self.finish_argument_evaluation(
            expression.span,
            start_node,
            source.is_some() || value.loan.is_some(),
            value.result.incoming,
        )?;
        // A held Callable's owned slot takes its argument even when the ordinary source projection observes a
        // cloneable value as a read. Use its evaluated source event so the loan analysis sees the transfer.
        if site.call.kind == InputCallKind::Indirect
            && value.access == IncanInputAccess::Owned
            && source.is_some()
            && let Some(node) = evaluation.source_node
            && self
                .checker
                .type_info
                .expr_type(expression.span)
                .is_some_and(|ty| !self.copy_value(ty))
            && let Event::Access { access, .. } = &mut self.graph.nodes[node].event
            && *access == Access::Read
        {
            *access = Access::Move;
        }
        if let Some(loan) = value.loan
            && value.reserved
        {
            reservations.push(Reservation {
                slot: ReservedSlot::Argument(invocation.arguments.len()),
                loan,
                writable: site.call.parameters[slot].is_mut,
                span: expression.span,
            });
        }
        if value.access == IncanInputAccess::Inferred
            && self
                .graph
                .value_uses
                .get(&expression.span)
                .is_some_and(|use_| use_.kind == ValueUseKind::Move)
        {
            value.access = IncanInputAccess::Owned;
        }
        invocation.arguments.push(InvocationArgument {
            span: expression.span,
            slot,
            written_position,
            access: value.access,
            loan: value.loan,
            source: value
                .loan
                .map(|loan| self.graph.loans[loan.0].source.clone())
                .or(source),
            dependencies: value.result.loans,
            closed_enum_parameter_observer,
            evaluation,
        });
        Ok(incoming)
    }

    /// Read source text for an independently constructed native path owner. Refused owned inputs use the same read
    /// for diagnostic recovery, so an invalid transfer cannot produce cascading use-after-move diagnostics.
    fn materialize_independent_native_argument(
        &mut self,
        expression: &Spanned<Expr>,
        incoming: Vec<usize>,
    ) -> Result<MaterializedArgument, Unavailable> {
        let incoming = self.expression(expression, incoming, false)?;
        Ok(MaterializedArgument {
            access: IncanInputAccess::Owned,
            loan: None,
            reserved: false,
            view_place: None,
            result: RetainedResult {
                incoming,
                loans: Vec::new(),
            },
        })
    }

    /// Evaluate exactly one selected input. An executable stop can leave the same graph available to place
    /// diagnostics when the callee and the checked argument determine which access still needs settlement.
    fn materialize_argument(
        &mut self,
        site: &CallSite<'_>,
        expression: &Spanned<Expr>,
        slot: usize,
        checked_access: IncanInputAccess,
        source: Option<&super::super::Place>,
        closed_enum_parameter_observer: bool,
        incoming: Vec<usize>,
    ) -> Result<MaterializedArgument, Unavailable> {
        let CallSite {
            call,
            span,
            selected_result_map_err,
            path_join_independent_result,
            ..
        } = *site;
        if self.checker.type_info.text_path_argument_owns(expression.span) {
            return self.materialize_independent_native_argument(expression, incoming);
        }
        if call.kind == InputCallKind::Native
            && checked_access == IncanInputAccess::Owned
            && self.refuse_native_parameter_field_transfer(expression, source)
        {
            return self.materialize_independent_native_argument(expression, incoming);
        }
        let projecting = self.projecting_ordinary_inputs();
        let (access, mutable_copy) = if projecting {
            self.checked_mutable_input(checked_access, call, slot, expression.span)
        } else {
            (checked_access, false)
        };
        let ordinary = projecting && Self::ordinary_source_input(access, call, slot) || mutable_copy;
        let held = projecting && Self::ordinary_held_input(access, call, slot);
        let read = mutable_copy || ((ordinary || held) && self.argument_supplies_copy(expression));
        if held
            && !read
            && let Some(place) = source
        {
            self.constrained.insert(place.root.clone());
        }
        let reserved = access == IncanInputAccess::Exclusive && self.reborrowed_exclusive_argument(expression)?;
        let mode = argument_mode(access, reserved);
        let computed_dependency = self.retaining_call_projection(expression)
            || (source.is_none() && self.generic_reader_input(call, slot, expression));
        let mut loan = None;
        let mut view_place = None;
        let result = if (projecting || computed_dependency)
            && let Some(OwnershipMode::Borrowed | OwnershipMode::BorrowedMut) = mode
        {
            let (result, id) = self.evaluate_prospective_loan(
                expression,
                span,
                incoming,
                mode == Some(OwnershipMode::BorrowedMut),
                call.parameters[slot].is_mut,
            )?;
            loan = Some(id);
            result
        } else if (projecting || computed_dependency) && source.is_none() {
            self.evaluate_input_value(expression, incoming, true)?
        } else if source.is_none() && Self::ordinary_held_input(access, call, slot) {
            self.evaluate_independent_callable_argument(expression, incoming)?
        } else if ordinary || held {
            self.read_ordinary_argument(expression, source, incoming, held && !read)?
        } else {
            let ordinary_argument = match call.kind {
                InputCallKind::Ordinary | InputCallKind::Explicit => Some(OrdinaryArgumentKind::Direct),
                InputCallKind::Indirect if call.indirect_text_slot(slot) => Some(OrdinaryArgumentKind::CallbackText),
                _ => None,
            };
            match self.call_argument(
                expression,
                &call.parameters[slot],
                mode,
                ordinary_argument,
                closed_enum_parameter_observer,
                selected_result_map_err,
                matches!(call.kind, InputCallKind::Explicit | InputCallKind::Native)
                    || (call.kind == InputCallKind::Ordinary
                        && self
                            .checker
                            .type_info
                            .constructor_field_binding(expression.span)
                            .is_some())
                    || path_join_independent_result,
                span,
                incoming,
            )? {
                super::ArgumentEvaluation::Selected(incoming, id) => {
                    loan = id;
                    RetainedResult {
                        incoming,
                        loans: Vec::new(),
                    }
                }
                super::ArgumentEvaluation::ViewPlace(incoming, place) => {
                    view_place = Some(place);
                    RetainedResult {
                        incoming,
                        loans: Vec::new(),
                    }
                }
                super::ArgumentEvaluation::Inferred(incoming) => {
                    return self.materialize_inferred_argument(site, expression, slot, access, source, incoming);
                }
            }
        };
        let access = if read {
            IncanInputAccess::InferredShared
        } else if held {
            IncanInputAccess::Owned
        } else {
            access
        };
        Ok(MaterializedArgument {
            access,
            loan,
            result,
            reserved,
            view_place,
        })
    }

    /// A plain parameter lends its stored fields. A native owned slot cannot take a non-Copy field out of that
    /// caller-owned storage. Diagnose the denied transfer at its argument; recovery reads it without recording a move.
    /// Explicit modes and owned closure environments already carry their own checked permissions.
    fn refuse_native_parameter_field_transfer(
        &mut self,
        expression: &Spanned<Expr>,
        source: Option<&super::super::Place>,
    ) -> bool {
        let Some(place) = source else { return false };
        let Root::Binding(identity) = &place.root else {
            return false;
        };
        if identity.kind != incan_semantics_core::SemanticSourceTargetKind::Parameter
            || place.projection.is_empty()
            || self.declared_constrained_inputs.contains(&place.root)
            || self.graph.captured_input(&place.root)
            || self
                .checker
                .type_info
                .expr_type(expression.span)
                .is_none_or(|ty| self.copy_value(ty))
        {
            return false;
        }
        self.input_errors.push(
            crate::diagnostics::CompileError::type_error(
                "Cannot transfer a field of a duckborrowed parameter to an owned native input".into(),
                expression.span,
            )
            .with_stable_code("INCAN-T0126")
            .with_hint("Pass an explicit `.clone()` of the field to supply an independent owned value")
            .with_related_span(identity.declaration_span, "this parameter lends its stored fields"),
        );
        true
    }

    /// A fresh reader in the generic result's selected input slot already owns its cursor. Evaluate its retained
    /// source once so the result carries those loans rather than classifying the cursor as independent storage.
    fn generic_reader_input(&self, call: &InputCall, slot: usize, expression: &Spanned<Expr>) -> bool {
        call.generic_result_source == Some(SourceSlot::Parameter(slot))
            && self
                .checker
                .type_info
                .expr_type(expression.span)
                .is_some_and(super::super::retained_results::holds_lazy_reader)
    }

    /// Continue place analysis after executable admission has stopped at an ordinary argument. Mutation uses the
    /// checked destination in both profiles: a write-through `mut` slot takes an exclusive loan of its place. Other
    /// inferred settlements need the ordinary source profile. Observable transfers of noncopyable values defer to the
    /// selected Body IR parameter.
    fn materialize_inferred_argument(
        &mut self,
        site: &CallSite<'_>,
        expression: &Spanned<Expr>,
        slot: usize,
        access: IncanInputAccess,
        source: Option<&super::super::Place>,
        incoming: Vec<usize>,
    ) -> Result<MaterializedArgument, Unavailable> {
        let (resolved, copied) = self.checked_mutable_input(access, site.call, slot, expression.span);
        let stop = Unavailable {
            span: expression.span,
            reason: "ordinary argument requires inferred access or mutable binding facts".into(),
        };
        let held = Self::ordinary_held_input(resolved, site.call, slot);
        if resolved == access && !copied && !held && !Self::ordinary_source_input(resolved, site.call, slot) {
            return Err(stop);
        }
        // A caller-visible `mut` slot whose argument the mutation check settled as a place the caller may change
        // borrows that place exclusively in either profile; the write reaches the caller (RFC 129).
        if resolved != IncanInputAccess::Exclusive {
            self.require_source_profile(stop)?;
        }
        if resolved == IncanInputAccess::Exclusive {
            let reserved = self.reborrowed_exclusive_argument(expression)?;
            let (result, loan) = self.evaluate_prospective_loan(expression, site.span, incoming, !reserved, true)?;
            return Ok(MaterializedArgument {
                access: resolved,
                loan: Some(loan),
                result,
                reserved,
                view_place: None,
            });
        }
        let access = if copied || self.argument_supplies_copy(expression) {
            IncanInputAccess::InferredShared
        } else if held {
            IncanInputAccess::Owned
        } else {
            resolved
        };
        let consume = held && access == IncanInputAccess::Owned;
        if consume && let Some(place) = source {
            self.constrained.insert(place.root.clone());
        }
        let result = self.read_ordinary_argument(expression, source, incoming, consume)?;
        Ok(MaterializedArgument {
            access,
            loan: None,
            result,
            reserved: false,
            view_place: None,
        })
    }

    /// Read a checked argument once, keeping the dependencies of its value through invocation completion.
    fn read_ordinary_argument(
        &mut self,
        expression: &Spanned<Expr>,
        source: Option<&super::super::Place>,
        incoming: Vec<usize>,
        consume: bool,
    ) -> Result<RetainedResult, Unavailable> {
        let Some(place) = source else {
            return self.evaluate_input_value(expression, incoming, consume);
        };
        let loans = self.graph.stored_dependencies(place).to_vec();
        let incoming = self.expression(expression, incoming, consume)?;
        Ok(RetainedResult { incoming, loans })
    }

    /// Borrow an evaluated argument once and carry loans inside its value to invocation completion.
    fn evaluate_prospective_loan(
        &mut self,
        expression: &Spanned<Expr>,
        invocation: Span,
        incoming: Vec<usize>,
        exclusive: bool,
        writable: bool,
    ) -> Result<(RetainedResult, LoanId), Unavailable> {
        let (source, mut result) = self.borrowed_call_input(expression, invocation, incoming)?;
        let loan = self.call_loan(source, exclusive, writable, expression.span);
        result.incoming = self.event(result.incoming, Event::Borrow(loan), expression.span);
        Ok((result, loan))
    }

    /// Anchor one evaluated argument and its source event before later written inputs can start.
    fn finish_argument_evaluation(
        &mut self,
        span: Span,
        start_node: usize,
        has_source: bool,
        incoming: Vec<usize>,
    ) -> Result<(InputEvaluation, Vec<usize>), Unavailable> {
        let source_node = if has_source {
            let &[source] = incoming.as_slice() else {
                return Err(Unavailable {
                    span,
                    reason: "argument source requires one final evaluated event".into(),
                });
            };
            Some(source)
        } else {
            None
        };
        let end_node = self.graph.nodes.len();
        let outgoing = self.event(incoming, Event::Nothing, span);
        Ok((
            InputEvaluation {
                start_node,
                end_node,
                source_node,
            },
            outgoing,
        ))
    }

    /// Apply the mutation checker's selected caller place to an ordinary mutable slot. Scalar by-value slots
    /// do not enter that check, because the called function changes its own copy.
    fn checked_mutable_input(
        &self,
        access: IncanInputAccess,
        call: &InputCall,
        slot: usize,
        argument: Span,
    ) -> (IncanInputAccess, bool) {
        let parameter = &call.parameters[slot];
        if access != IncanInputAccess::Inferred || !parameter.is_mut {
            return (access, false);
        }
        match self.checker.mutation.mut_argument_writes_through(argument, slot) {
            Some(true) => (IncanInputAccess::Exclusive, false),
            Some(false) => (access, true),
            None => (
                access,
                self.checker
                    .type_info
                    .semantic_type(&parameter.ty)
                    .abi_v0_facts()
                    .ownership
                    .is_trivially_copy(),
            ),
        }
    }

    /// Only authored, ordinary immutable slots defer to Body IR. Explicit inputs and checked builtin operations
    /// already have an access contract in the checker.
    fn ordinary_source_input(access: IncanInputAccess, call: &InputCall, slot: usize) -> bool {
        access == IncanInputAccess::Inferred
            && !call.parameters[slot].is_mut
            && matches!(call.kind, InputCallKind::Ordinary | InputCallKind::Explicit)
            && matches!(
                call.callee.origin,
                incan_semantics_core::SymbolOrigin::Module(_) | incan_semantics_core::SymbolOrigin::Package { .. }
            )
    }

    /// An ordinary slot of a held callable has a fixed value ABI at the checked call site.
    fn ordinary_held_input(access: IncanInputAccess, call: &InputCall, slot: usize) -> bool {
        call.kind == InputCallKind::Indirect && access == IncanInputAccess::Inferred && !call.parameters[slot].is_mut
    }

    /// Once the existing executable proof has stopped, its projected remainder can use ordinary input settlement
    /// without publishing that access as part of the executable record.
    fn projecting_ordinary_inputs(&self) -> bool {
        self.prospective
    }

    /// A copyable ordinary argument observes its source even when the executable frame takes a by-value input.
    pub(super) fn argument_supplies_copy(&self, expression: &Spanned<Expr>) -> bool {
        self.checker.type_info.expr_type(expression.span).is_some_and(|ty| {
            let value: &ResolvedType = match ty {
                ResolvedType::Ref(value) | ResolvedType::RefMut(value) => value,
                value => value,
            };
            self.checker.argument_has_checked_copy(value)
        })
    }

    /// Require a compiler-selected `Result.map_err` to retain the exact receiver, callback and invocation route its
    /// checked flow recorded.
    pub(super) fn require_retained_map_err(
        &self,
        receiver: Option<&Spanned<Expr>>,
        arguments: &[CallArg],
        span: Span,
    ) -> Result<(), Unavailable> {
        let receiver = receiver.ok_or(Unavailable {
            span,
            reason: "selected Result.map_err has no receiver to evaluate".into(),
        })?;
        if super::super::call_results::retained_result_map_err(
            &self.checker.type_info,
            &self.owner,
            receiver,
            span,
            arguments,
            &self.graph,
        )
        .is_none()
        {
            return Err(Unavailable {
                span,
                reason: "selected Result.map_err receiver needs checked retained dependency facts".into(),
            });
        }
        Ok(())
    }
}

/// The facts a call's result admission settles for the rest of its evaluation.
pub(super) struct CallResultShape {
    /// The checked conditional result an Explicit producer must keep, when it has one.
    pub(super) result_requirement: Option<ResolvedType>,
    /// Whether the call is the compiler-selected `Result.map_err` combinator.
    pub(super) selected_result_map_err: bool,
    /// Whether the canonical `Path.joinpath` returns an independent result at this call.
    pub(super) path_join_independent_result: bool,
    /// An opaque result must account for loans carried by its evaluated inputs.
    pub(super) check_retained_sources: bool,
}

/// One call's selected facts, shared by the evaluation of each of its written arguments.
#[derive(Clone, Copy)]
pub(super) struct CallSite<'a> {
    pub(super) call: &'a InputCall,
    pub(super) contract: Option<&'a crate::ownership_metadata::CheckedOwnershipContract>,
    pub(super) span: Span,
    pub(super) selected_result_map_err: bool,
    pub(super) path_join_independent_result: bool,
}

/// The invocation being built for a call and its reserved two-phase loans.
pub(super) type CallTracking<'a> = (&'a mut Invocation, &'a mut Vec<Reservation>);

/// Translate authenticated input access into local evaluation mode, reserving an exclusive reborrow as shared.
fn argument_mode(access: IncanInputAccess, reserved: bool) -> Option<OwnershipMode> {
    match access {
        IncanInputAccess::Shared | IncanInputAccess::InferredShared => Some(OwnershipMode::Borrowed),
        IncanInputAccess::Exclusive if reserved => Some(OwnershipMode::Borrowed),
        IncanInputAccess::Exclusive => Some(OwnershipMode::BorrowedMut),
        IncanInputAccess::Owned => Some(OwnershipMode::Owned),
        IncanInputAccess::Inferred => None,
    }
}

/// An invocation of `callee` with no evaluated receiver, arguments or nodes yet.
pub(super) fn empty_invocation(
    callee: incan_semantics_core::CanonicalSymbolId,
    result_requirement: Option<ResolvedType>,
    arguments: usize,
) -> Invocation {
    Invocation {
        callee,
        result_requirement,
        receiver: None,
        receiver_owned: false,
        receiver_source: None,
        receiver_dependencies: Vec::new(),
        arguments: Vec::with_capacity(arguments),
        receiver_evaluation: None,
        completion_node: 0,
        final_accesses: Vec::new(),
    }
}
