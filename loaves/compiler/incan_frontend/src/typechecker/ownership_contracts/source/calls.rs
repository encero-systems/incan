//! Selected source-call access projection. Ordinary unqualified fixed calls evaluate in declaration order;
//! methods preserve written order. Original written positions remain provenance in both cases. Returned/native
//! dependencies and unresolved adaptations refuse this profile until their own facts are available.

use super::call_results::plain_result;
use super::stores::{BuiltinInput, builtin_input};
use super::{
    Access, Builder, Event, Loan, LoanId, LoanKind, OwnershipMode, Path, Permission, Place, Projection, ResolvedType,
    Root, Unavailable,
};
use crate::ast::{BinaryOp, CallArg, Expr, Literal, ParamKind, Receiver, Span, Spanned};
use crate::symbols::{CallableParam, TypeInfo};
use crate::typechecker::TypeChecker;
use incan_lang::lang::builtins::{BuiltinFnId, BuiltinMethodId};
use incan_lang::lang::surface::{
    clone_methods::CloneMethodId, list_methods::ListMethodId, option_methods::OptionMethodId,
};
use incan_lang::lang::trait_bounds;
use incan_lang::lang::traits::{self as core_traits, TraitId};
use incan_lang::lang::types::collections::{self, CollectionTypeId};
use incan_semantics_core::{SemanticSourceTargetKind, SymbolNamespace, SymbolOrigin};

mod evaluation;
mod input_values;
mod two_phase;
mod views;

use evaluation::{CallResultShape, CallSite, empty_invocation};
use two_phase::Reservation;

/// A checked argument's written position, expression, and declaration slot.
type WrittenInput<'a> = (usize, (&'a Spanned<Expr>, Option<usize>));

impl<'a> Builder<'a> {
    /// Use the same selected call header when admitting its inputs and querying its result dependencies.
    pub(super) fn selected_call_contract(
        &self,
        call: &super::super::InputCall,
    ) -> Result<Option<&'a crate::ownership_metadata::CheckedOwnershipContract>, &'static str> {
        let facts = &self.checker.type_info;
        if self.prospective || call.prospective_only {
            facts.selected_prospective_input_contract(call)
        } else {
            facts.selected_input_contract(call)
        }
    }
}

impl Builder<'_> {
    /// Apply a selected free-function contract without inspecting its body. Borrowed arguments remain live until
    /// invocation, and owned arguments transfer at their source evaluation position even for a read-only callee.
    /// Omitted declaration-owned defaults evaluate in the callee frame and therefore add no caller-side source
    /// event. Missing rest/capture/returned-dependency facts never become a successful partial call graph.
    pub(super) fn call(
        &mut self,
        callee: &Spanned<Expr>,
        arguments: &[CallArg],
        span: Span,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        if let Some(builtin) = self.checker.type_info.resolved_builtin_call(span) {
            return if matches!(builtin, BuiltinFnId::Print | BuiltinFnId::Len) {
                self.observer_call(builtin, arguments, span, incoming)
            } else {
                self.builtin_read_call(None, Some(builtin), arguments, span, incoming)
            };
        }
        for argument in arguments {
            if let CallArg::Positional(value) | CallArg::Named(_, value) = argument {
                self.refuse_static_reader_argument(value)?;
            }
        }
        if let Some(variant) = super::super::builtins::carrier_constructor(&self.checker.type_info, callee) {
            return self.carrier_construction(variant, arguments, span, incoming);
        }
        if self.selected_constructor_fields(span).is_some() {
            return self.model_construction(callee, arguments, span, incoming);
        }
        if let Some(view_fields) = self.enum_view_constructor_fields(callee, span) {
            if view_fields.iter().any(|field| *field) {
                return self.enum_view_construction(arguments, &view_fields, span, incoming);
            }
            let view_fields = self.enum_argument_view_sources(arguments)?;
            if view_fields.iter().any(|field| *field) {
                return self.enum_view_construction(arguments, &view_fields, span, incoming);
            }
        }
        if self
            .checker
            .type_info
            .resolved_identity(span)
            .is_some_and(|identity| identity.kind == incan_semantics_core::SemanticSourceTargetKind::Variant)
            && self
                .checker
                .type_info
                .expr_type(span)
                .is_some_and(|ty| self.checker.type_holds_borrow(ty))
        {
            let view_fields = self.enum_argument_view_sources(arguments)?;
            if view_fields.iter().any(|field| *field) {
                return self.enum_view_construction(arguments, &view_fields, span, incoming);
            }
        }
        if self
            .checker
            .type_info
            .resolved_identity(span)
            .is_some_and(|identity| identity.kind == incan_semantics_core::SemanticSourceTargetKind::Variant)
        {
            return self.variant_construction(arguments, span, incoming);
        }
        if self.checker.type_info.resolved_collection_constructor(span).is_some() {
            return self.collection_construction(arguments, incoming);
        }
        if let Some(closure) = self.bound_method_local(callee) {
            return self.closure_call(&closure, callee, arguments, span, incoming);
        }
        if self.selected_callable_bound_input(span) {
            if let Some(access) = self
                .checker
                .type_info
                .resolved_operator_call(span)
                .and_then(|call| super::super::callable_receiver_access(call.kind))
                && let Some(place) = self.optional_place(callee)?
            {
                let incoming = self.access_place_expression(callee, place, incoming, access)?;
                return self.apply_call(None, arguments, span, incoming);
            }
            let mut operands = Vec::new();
            let mut dependencies = Vec::new();
            let incoming = self.builtin_read_operand(callee, incoming, &mut operands, &mut dependencies)?;
            let incoming = self.apply_call(None, arguments, span, incoming)?;
            let incoming = self.finish_operation(span, operands, incoming)?;
            return Ok(self.finish_value_inputs(span, dependencies, incoming));
        }
        if self.stored_callable_callee(callee)
            && let Some(value) = self.retained_component(callee, incoming.clone(), false)?
        {
            let called = self.apply_call(None, arguments, span, value.incoming)?;
            return Ok(self.finish_value_inputs(span, value.loans, called));
        }
        if self.checker.type_info.held_function_call_target(span).is_some() {
            let incoming = match &callee.node {
                Expr::Ident(_) => incoming,
                _ => self.expression(callee, incoming, false)?,
            };
            let called = self.apply_call(None, arguments, span, incoming)?;
            return match self.closure_local(callee) {
                Some(closure) => self.use_closure_captures(&closure, span, called),
                None => Ok(called),
            };
        }
        if !matches!(callee.node, Expr::Ident(_)) {
            if self.checked_copy_callable(callee) {
                if !self.prospective {
                    self.require_source_profile(Unavailable {
                        span,
                        reason: "callee evaluation needs checked access facts".into(),
                    })?;
                }
                self.require_independent_builtin_result(span)?;
                return self.builtin_read_call(Some(callee), None, arguments, span, incoming);
            }
            return Err(Unavailable {
                span,
                reason: "callee evaluation needs checked access facts".into(),
            });
        }
        if let Some(closure) = self.closure_local(callee) {
            return self.closure_call(&closure, callee, arguments, span, incoming);
        }
        if self.uses_ordinary_iteration_access(span) {
            return self.ordinary_iteration_call(None, arguments, incoming);
        }
        self.apply_call(None, arguments, span, incoming)
    }

    /// The checked result of an expression can be invoked as a plain function value. A copyable ordinary slot
    /// observes its argument under either settled passing mode. Explicit or noncopyable slots need a selected
    /// input contract and cannot use this projection.
    fn checked_copy_callable(&self, callee: &Spanned<Expr>) -> bool {
        let Some(ty) = self.checker.type_info.expr_type(callee.span) else {
            return false;
        };
        let ResolvedType::Function(parameters, _) = ty.stored_callable_signature().unwrap_or(ty) else {
            return false;
        };
        parameters.iter().all(|parameter| {
            parameter.kind == ParamKind::Normal
                && !parameter.is_mut
                && self.checker.function_input_mode(&parameter.ty).is_none()
                && self.source_can_copy(&parameter.ty)
        })
    }

    /// Recognize a callable-trait invocation only when the checker selected its indirect input header.
    pub(super) fn selected_callable_bound_input(&self, span: Span) -> bool {
        self.checker
            .type_info
            .resolved_operator_call(span)
            .is_some_and(|call| call.kind.is_callable())
            && self
                .checker
                .type_info
                .protocols
                .explicit_input_calls
                .get(&span)
                .is_some_and(|call| call.kind == super::super::InputCallKind::Indirect)
    }

    /// Evaluate a checker-selected builtin collection constructor as fresh independent storage. The constructor
    /// identity, argument types and result type were fixed by expression checking; source flow only preserves
    /// written evaluation order and any dependencies inside its arguments.
    fn collection_construction(
        &mut self,
        arguments: &[CallArg],
        mut incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        for argument in arguments {
            let value = match argument {
                CallArg::Positional(value) | CallArg::Named(_, value) => value,
                CallArg::PositionalUnpack(value) | CallArg::KeywordUnpack(value) => {
                    return Err(Unavailable {
                        span: value.span,
                        reason: "collection construction needs fixed checked arguments".into(),
                    });
                }
            };
            incoming = self.expression(value, incoming, true)?;
        }
        Ok(incoming)
    }

    /// Whether an iteration-only graph must project this missing or inferred ordinary call without claiming an
    /// explicit or native parameter contract. Ordinary calls still evaluate all source arguments below.
    pub(super) fn uses_ordinary_iteration_access(&self, span: Span) -> bool {
        (self.allow_fresh_aggregate_elements || self.static_effects.is_some())
            && self
                .checker
                .type_info
                .protocols
                .explicit_input_calls
                .get(&span)
                .is_none_or(|call| call.kind == super::super::InputCallKind::Ordinary)
    }

    /// Project an ordinary call while building the iteration-only ownership profile. Every argument is still
    /// evaluated in source order and observed as a read; a retained loop item is transferred because the historical
    /// loop-item contract hands non-cloneable items on to ordinary calls. Selected explicit inputs continue through
    /// [`Self::apply_call`], where each parameter's canonical graph permission owns the decision.
    pub(super) fn ordinary_iteration_call(
        &mut self,
        receiver: Option<&Spanned<Expr>>,
        arguments: &[CallArg],
        mut incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        if let Some(receiver) = receiver {
            incoming = self.expression(receiver, incoming, false)?;
        }
        for argument in arguments {
            let value = match argument {
                CallArg::Positional(value)
                | CallArg::Named(_, value)
                | CallArg::PositionalUnpack(value)
                | CallArg::KeywordUnpack(value) => value,
            };
            self.refuse_static_reader_argument(value)?;
            incoming = self.expression(value, incoming, self.is_loop_item_value(value))?;
        }
        Ok(incoming)
    }

    /// A supported builtin collection or carrier method reads or changes its receiver after evaluating its
    /// arguments. The selected builtin determines which of those inputs become receiver storage.
    pub(super) fn builtin_place_method(
        &mut self,
        receiver: &Spanned<Expr>,
        writes: bool,
        arguments: &[CallArg],
        span: Span,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let mut dependencies = Vec::new();
        let (place, mut incoming) = if let Some(place) = self.optional_place(receiver)? {
            let incoming = self.evaluate_place(receiver, incoming)?;
            (place, incoming)
        } else if let Some(view) = self.setdefault_receiver(receiver, &incoming)? {
            view
        } else if self.prospective {
            let (place, result) = self.borrowed_call_input(receiver, span, incoming)?;
            dependencies = result.loans;
            (place, result.incoming)
        } else {
            self.borrowed_input_source(receiver, span, incoming)?
        };
        let operation = self.checker.type_info.resolved_builtin_method_call(span);
        for (index, argument) in arguments.iter().enumerate() {
            let CallArg::Positional(value) = argument else {
                return Err(Unavailable {
                    span,
                    reason: "builtin place method needs positional arguments".into(),
                });
            };
            if !self.fresh_or_copy_field(value)
                && !matches!(value.node, Expr::Call(..) | Expr::MethodCall(..))
                && !self.transparent_selected_call_argument(value)
                && !self.builtin_list_concat_argument(value)
            {
                let slot = operation
                    .and_then(|method| builtin_input(method, self.checker.type_info.expr_type(receiver.span), index));
                let settles_store = matches!(slot, Some(BuiltinInput::Store(_))) && self.builtin_store_owner(value);
                let slot = slot.ok_or(Unavailable {
                    span: value.span,
                    reason: "builtin method store has no checked argument slot".into(),
                })?;
                incoming = match slot {
                    BuiltinInput::Store(destination) => {
                        let outgoing = self.stored_value(value, destination, incoming)?;
                        if settles_store {
                            self.record_builtin_store(value, &outgoing);
                        }
                        outgoing
                    }
                    BuiltinInput::Extend(element) => self.extend_stored_values(value, element, incoming)?,
                    BuiltinInput::Observe => self.expression(value, incoming, false)?,
                };
                continue;
            }
            incoming = self.expression(value, incoming, false)?;
        }
        for (index, argument) in arguments.iter().enumerate() {
            if matches!(
                operation.and_then(|method| builtin_input(
                    method,
                    self.checker.type_info.expr_type(receiver.span),
                    index
                )),
                Some(BuiltinInput::Store(_) | BuiltinInput::Extend(_))
            ) && let CallArg::Positional(value) = argument
            {
                incoming = self.store_held_value(value, &place.place, false, incoming)?;
            }
        }
        let access = if writes { Access::Write } else { Access::Read };
        let incoming = self.event(
            incoming,
            Event::Access {
                place: place.place,
                access,
                through: place.through,
            },
            span,
        );
        Ok(self.finish_value_inputs(span, dependencies, incoming))
    }

    /// A checker-unhooked `list[T] + list[T]` evaluates both operands as reads and creates fresh list storage. This
    /// authorizes only the result at the builtin argument boundary; neither operand receives transfer authority.
    pub(super) fn builtin_list_concat_argument(&self, value: &Spanned<Expr>) -> bool {
        let Expr::Binary(left, BinaryOp::Add, right) = &value.node else {
            return false;
        };
        if self.checker.type_info.resolved_operator_call(value.span).is_some() {
            return false;
        }
        self.checker.type_info.expr_type(value.span).is_some_and(|result| {
            matches!(result, ResolvedType::Generic(name, arguments)
                if collections::from_str(name) == Some(CollectionTypeId::List) && arguments.len() == 1)
                && self.checker.type_info.expr_type(left.span) == Some(result)
                && self.checker.type_info.expr_type(right.span) == Some(result)
                && !self.checker.type_holds_borrow(result)
                && !self.checker.type_holds_native_loan(result)
        })
    }

    /// A transparent `?` or grouping wrapper preserves one checker-selected call's fresh, closed result. Stored
    /// values and results capable of carrying source or native loans remain outside the builtin transfer route.
    fn transparent_selected_call_argument(&self, value: &Spanned<Expr>) -> bool {
        let mut call = value;
        let mut wrapped = false;
        while let Expr::Paren(inner) | Expr::Try(inner) = &call.node {
            call = inner;
            wrapped = true;
        }
        wrapped
            && matches!(call.node, Expr::Call(..) | Expr::MethodCall(..))
            && self.view_source(value).is_ok_and(|source| source.is_none())
            && self
                .checker
                .type_info
                .protocols
                .explicit_input_calls
                .contains_key(&call.span)
            && self
                .checker
                .type_info
                .expr_type(value.span)
                .is_some_and(|ty| !self.checker.type_holds_borrow(ty) && !self.checker.type_holds_native_loan(ty))
    }

    /// Execute an authenticated builtin call with its ordinary input access and argument order and call-bounded
    /// callback captures. A returned borrow still needs a source relationship separate from these input reads.
    pub(super) fn builtin_selected_call(
        &mut self,
        receiver: &Spanned<Expr>,
        arguments: &[CallArg],
        span: Span,
        mut incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        self.require_independent_builtin_result(span)?;
        let mut operands = Vec::new();
        let mut dependencies = Vec::new();
        for (input, value) in
            super::super::builtin_calls::inputs(&self.checker.type_info, receiver, arguments, span).enumerate()
        {
            if matches!(value.node, Expr::Closure(..)) {
                let result = self.builtin_callback_input(value, incoming)?;
                incoming = result.incoming;
                dependencies.extend(result.loans);
            } else if super::super::builtin_calls::takes_value(&self.checker.type_info, span, input) {
                let result = self.builtin_value_input(value, incoming)?;
                incoming = result.incoming;
                dependencies.extend(result.loans);
            } else {
                incoming = self.builtin_read_operand(value, incoming, &mut operands, &mut dependencies)?;
            }
        }
        let incoming = self.finish_operation(span, operands, incoming)?;
        Ok(self.finish_value_inputs(span, dependencies, incoming))
    }

    /// Keep a builtin's checked result dependency separate from observing its receiver and written arguments.
    pub(super) fn builtin_method_read(
        &mut self,
        receiver: &Spanned<Expr>,
        arguments: &[CallArg],
        span: Span,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        self.require_independent_builtin_result(span)?;
        self.builtin_read_call(Some(receiver), None, arguments, span, incoming)
    }

    /// Carrier extraction and transformation take the selected payloads, defaults or callback values.
    /// A result holding a loan still needs its separate checked dependency relation.
    pub(super) fn builtin_carrier_operation(
        &mut self,
        receiver: &Spanned<Expr>,
        arguments: &[CallArg],
        span: Span,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        self.require_independent_builtin_result(span)?;
        self.builtin_carrier_value(receiver, arguments, span, incoming)
            .map(|result| result.incoming)
    }

    /// Evaluate carrier inputs by their ordinary value contract and retain their existing loans separately from
    /// the operation's input lifetime. A result relation decides which loans survive in the returned value.
    pub(super) fn builtin_carrier_value(
        &mut self,
        receiver: &Spanned<Expr>,
        arguments: &[CallArg],
        span: Span,
        mut incoming: Vec<usize>,
    ) -> Result<super::retained_results::RetainedResult, Unavailable> {
        // ---- Receiver and written value inputs ----
        let result = self.builtin_value_input(receiver, incoming)?;
        incoming = result.incoming;
        let mut dependencies = result.loans;
        for argument in arguments {
            let (CallArg::Positional(value) | CallArg::Named(_, value)) = argument else {
                return Err(Unavailable {
                    span,
                    reason: "builtin argument expansion needs checked access facts".into(),
                });
            };
            let result = self.builtin_value_input(value, incoming)?;
            incoming = result.incoming;
            dependencies.extend(result.loans);
        }

        // ---- Input lifetime and returned dependencies ----
        let incoming = self.finish_value_inputs(span, dependencies.iter().copied(), incoming);
        Ok(super::retained_results::RetainedResult {
            incoming,
            loans: dependencies,
        })
    }

    /// Project a value input selected by a builtin operation through the same checked copy and transfer relation.
    pub(super) fn builtin_value_input(
        &mut self,
        value: &Spanned<Expr>,
        incoming: Vec<usize>,
    ) -> Result<super::retained_results::RetainedResult, Unavailable> {
        use super::retained_results::RetainedResult;
        let ty = self.checker.type_info.expr_type(value.span).ok_or(Unavailable {
            span: value.span,
            reason: "builtin value input has no checked type".into(),
        })?;
        let consumes = !self.copy_value(ty);
        if let Some(closure) = self.closure_local(value) {
            let loans = self.closures[&closure]
                .borrowed
                .iter()
                .filter_map(|path| path.through)
                .collect();
            // A named callback uses the same captured loans and once-only environment as a literal callback.
            let incoming = self.use_closure_captures(&closure, value.span, incoming)?;
            return Ok(RetainedResult { incoming, loans });
        }
        let Some(source) = self.optional_place(value)? else {
            return self.evaluate_input_value(value, incoming, consumes);
        };
        let loans = self.graph.stored_dependencies(&source.place).to_vec();
        Ok(RetainedResult {
            incoming: self.expression(value, incoming, consumes)?,
            loans,
        })
    }

    /// Use the loans stored by evaluated values after the last input, so an earlier input cannot expire while a
    /// later input is being evaluated. Returned dependencies are recorded separately by the selected result.
    pub(super) fn finish_value_inputs(
        &mut self,
        span: Span,
        dependencies: impl IntoIterator<Item = LoanId>,
        mut incoming: Vec<usize>,
    ) -> Vec<usize> {
        for loan in dependencies {
            let place = self.graph.loans[loan.0].source.clone();
            incoming = self.event(
                incoming,
                Event::Access {
                    place,
                    access: Access::Read,
                    through: Some(loan),
                },
                span,
            );
        }
        incoming
    }

    /// A selected builtin's input access never supplies a proof about references retained by its result.
    fn require_independent_builtin_result(&self, span: Span) -> Result<(), Unavailable> {
        let result = self.checker.type_info.expr_type(span).ok_or(Unavailable {
            span,
            reason: "missing call result type".into(),
        })?;
        if self.checker.type_holds_borrow(result) || self.checker.type_holds_native_loan(result) {
            return Err(Unavailable {
                span,
                reason: "call result needs retained dependency facts".into(),
            });
        }
        Ok(())
    }

    /// Evaluate the inputs of a selected builtin that observes its operands and returns independent storage.
    /// Reads keep any source dependency live through the operation. The `isinstance` target is a checked type
    /// expression rather than a runtime value and has no access event.
    pub(super) fn builtin_read_call(
        &mut self,
        receiver: Option<&Spanned<Expr>>,
        builtin: Option<BuiltinFnId>,
        arguments: &[CallArg],
        span: Span,
        mut incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let mut operands = Vec::new();
        let mut dependencies = Vec::new();
        if let Some(receiver) = receiver {
            incoming = self.builtin_read_operand(receiver, incoming, &mut operands, &mut dependencies)?;
        }
        for (index, argument) in arguments.iter().enumerate() {
            let expression = match argument {
                CallArg::Positional(expression) | CallArg::Named(_, expression) => expression,
                _ => {
                    return Err(Unavailable {
                        span,
                        reason: "builtin argument expansion needs checked access facts".into(),
                    });
                }
            };
            if builtin == Some(BuiltinFnId::IsInstance) && index == 1 {
                continue;
            }
            incoming = self.builtin_read_operand(expression, incoming, &mut operands, &mut dependencies)?;
        }
        let incoming = self.finish_operation(span, operands, incoming)?;
        Ok(self.finish_value_inputs(span, dependencies, incoming))
    }

    /// Read a checked stored operand or evaluate a temporary using the same dependency rules as selected calls.
    pub(super) fn builtin_read_operand(
        &mut self,
        expression: &Spanned<Expr>,
        incoming: Vec<usize>,
        operands: &mut Vec<super::operations::PendingOperand>,
        dependencies: &mut Vec<LoanId>,
    ) -> Result<Vec<usize>, Unavailable> {
        if self.prospective {
            match self.optional_place(expression)? {
                None => {
                    let result = self.evaluate_input_value(expression, incoming, false)?;
                    dependencies.extend(result.loans);
                    return Ok(result.incoming);
                }
                Some(source) => dependencies.extend_from_slice(self.graph.stored_dependencies(&source.place)),
            }
        }
        let incoming = self.expression(expression, incoming, false)?;
        let (incoming, dependency) = self.retain_operation_operand(expression, incoming)?;
        operands.extend(dependency);
        Ok(incoming)
    }

    /// Require an async call to be awaited at its source position so its retained loans have a bounded lifetime.
    fn require_awaited(&self, span: Span) -> Result<(), Unavailable> {
        if self
            .checker
            .type_info
            .calls
            .body_ir_async_call_targets
            .contains_key(&span)
            && !self.awaited.contains(&span)
        {
            return Err(Unavailable {
                span,
                reason: "a call to an async callable needs `await` where it is made".into(),
            });
        }
        Ok(())
    }

    /// Apply one canonical call, evaluating its receiver before written arguments. The receiver's declared access
    /// remains live through invocation; no method-body analysis is needed to strengthen or weaken that contract.
    /// A call to an async callable makes a future that holds the call's loans until it completes; only an `await` on
    /// the call itself ends them where the call is made.
    pub(super) fn apply_call(
        &mut self,
        receiver: Option<&Spanned<Expr>>,
        arguments: &[CallArg],
        span: Span,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        self.apply_selected_call(receiver, arguments, None, span, incoming)
    }

    /// Bind an operator's single right operand directly to slot zero. Written calls use their existing binder;
    /// both surfaces keep the receiver and argument loans live through the same invocation event.
    pub(super) fn apply_selected_call(
        &mut self,
        receiver: Option<&Spanned<Expr>>,
        arguments: &[CallArg],
        right_operand: Option<&Spanned<Expr>>,
        span: Span,
        mut incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        self.require_awaited(span)?;
        // ---- Selected declaration and supported dependency shape ----
        let call = self
            .checker
            .type_info
            .protocols
            .explicit_input_calls
            .get(&span)
            .ok_or(Unavailable {
                span,
                reason: "call has no selected explicit input access facts".into(),
            })?;
        if call.owner.as_ref() != Some(&self.owner) {
            return Err(Unavailable {
                span,
                reason: "call facts belong to a different callable".into(),
            });
        }
        // A static or native associated function is written on its type, but its selected callable contract has no
        // receiver value. The checked call fact, rather than the surface qualifier's spelling, owns that distinction.
        let receiver = call.receiver.and(receiver);
        if call.receiver.is_some() != receiver.is_some() {
            return Err(Unavailable {
                span,
                reason: "selected receiver contract does not match call syntax".into(),
            });
        }
        let declaration_order = call.evaluates_in_declaration_order();
        let paired = Self::ordered_call_inputs(call, arguments, right_operand, declaration_order)?;
        self.retain_alias_call_overlaps(call, receiver, &paired);
        if call.prospective_only && !self.prospective {
            self.require_source_profile(Unavailable {
                span,
                reason: "call has no selected explicit input access facts".into(),
            })?;
        }
        let contract = self.selected_call_contract(call).map_err(|reason| Unavailable {
            span,
            reason: reason.into(),
        })?;
        // A direct returned view is resolved by `view_relation`; aggregate dependencies refuse here.
        let view = crate::ownership_metadata::returned_view(contract).map_err(|reason| Unavailable {
            span,
            reason: reason.into(),
        })?;
        Self::require_supported_call_shape(call, contract, span)?;
        let CallResultShape {
            result_requirement,
            selected_result_map_err,
            path_join_independent_result,
            check_retained_sources,
        } = self.call_result_shape(call, contract, view.is_some(), receiver, arguments, span)?;
        let mut reservations: Vec<Reservation> = Vec::new();
        let mut invocation = empty_invocation(call.callee.clone(), result_requirement, paired.len());
        let receiver_value_use = match (selected_result_map_err, receiver) {
            (true, Some(receiver)) => match self.map_err_receiver_use(receiver, arguments, span) {
                Ok(plan) => Some(plan),
                Err(stop) => {
                    self.require_source_profile(stop)?;
                    return self.builtin_carrier_operation(receiver, arguments, span, incoming);
                }
            },
            _ => None,
        };
        if let Some(receiver) = receiver {
            let start_node = self.graph.nodes.len();
            incoming = self.event(incoming, Event::Nothing, receiver.span);
            incoming = if self.checker.type_info.native_value_receiver(span) {
                self.evaluate_native_value_receiver(receiver, start_node, incoming, &mut invocation)?
            } else {
                let tracking = (&mut invocation, &mut reservations);
                self.evaluate_borrowed_receiver(
                    call,
                    receiver,
                    span,
                    start_node,
                    receiver_value_use,
                    incoming,
                    tracking,
                )?
            };
        }
        for (written_position, (expression, slot)) in paired {
            let site = CallSite {
                call,
                contract,
                span,
                selected_result_map_err,
                path_join_independent_result,
            };
            let tracking = (&mut invocation, &mut reservations);
            incoming = self.evaluate_call_argument(&site, written_position, expression, slot, incoming, tracking)?;
        }
        if check_retained_sources
            && self.invocation_has_stored_dependencies(&invocation)
            && self.checker.type_info.expr_type(span).is_some_and(|ty| {
                self.checker.type_holds_native_loan(ty) || super::retained_results::holds_lazy_reader(ty)
            })
        {
            return Err(Unavailable {
                span,
                reason: "call result needs a checked relation to its retained input".into(),
            });
        }
        incoming = self.complete_invocation(span, invocation, &reservations, incoming)?;
        incoming = self.retain_mutable_inputs(receiver, arguments, span, incoming)?;
        if selected_result_map_err {
            self.require_retained_map_err(receiver, arguments, span)?;
        }
        Ok(incoming)
    }

    /// Retain the checked place identity before attempting executable call admission, which needs the settled ABI.
    fn retain_alias_call_overlaps(
        &mut self,
        call: &super::super::InputCall,
        receiver: Option<&Spanned<Expr>>,
        paired: &[WrittenInput<'_>],
    ) {
        let offset = usize::from(receiver.is_some());
        if self.graph.local_loans.is_empty() || paired.len() + offset < 2 {
            return;
        }
        let inputs = receiver.into_iter().map(|value| (0, value)).chain(
            paired
                .iter()
                .filter_map(|(_, (value, slot))| Some((slot.as_ref()? + offset, *value))),
        );
        let overlaps = self.checker.alias_call_overlaps(call, inputs, |binding| {
            self.aliases
                .get(binding)
                .filter(|_| self.graph.local_loans.contains_key(binding))
                .map(|path| &path.place)
        });
        if !overlaps.is_empty() {
            self.call_alias_overlaps.push((call.site, overlaps));
        }
    }

    /// Keep each written argument's provenance when a fixed free call evaluates in declaration order.
    /// Method and indirect calls evaluate in written order.
    fn ordered_call_inputs<'e>(
        call: &super::super::InputCall,
        arguments: &'e [CallArg],
        right_operand: Option<&'e Spanned<Expr>>,
        declaration_order: bool,
    ) -> Result<Vec<WrittenInput<'e>>, Unavailable> {
        let paired = match right_operand {
            Some(right) => vec![(right, Some(0))],
            None => TypeChecker::arguments_with_parameter_slots(&call.parameters, arguments),
        };
        if paired.len() != arguments.len() + usize::from(right_operand.is_some()) {
            return Err(Unavailable {
                span: call.site,
                reason: "unpacked call requires checked argument expansion".into(),
            });
        }
        let mut paired = paired.into_iter().enumerate().collect::<Vec<_>>();
        if declaration_order {
            paired.sort_by_key(|(_, (_, slot))| *slot);
        }
        Ok(paired)
    }

    /// Return whether semantic method resolution selected the standard `Clone.clone` slot for this call. A source
    /// method that merely uses the spelling `clone` does not gain independent-result semantics.
    pub(super) fn checked_clone_call(&self, span: Span) -> bool {
        let builtin = crate::symbols::canonical_builtin_member_identity(
            core_traits::as_str(TraitId::Clone),
            trait_bounds::rust::CLONE_METHOD,
        );
        if matches!(
            self.checker.type_info.resolved_builtin_method_call(span),
            Some(
                BuiltinMethodId::Clone(CloneMethodId::Clone)
                    | BuiltinMethodId::List(ListMethodId::Clone)
                    | BuiltinMethodId::Option(OptionMethodId::Clone)
            )
        ) || self.checker.type_info.traits.inferred_method_identities.get(&span) == Some(&builtin)
        {
            return true;
        }
        self.checker.type_info.resolved_method_call(span).is_some_and(|call| {
            call.method == trait_bounds::rust::CLONE_METHOD
                && matches!(
                    &call.dispatch,
                    crate::typechecker::ResolvedMethodDispatch::Trait { trait_name, .. }
                        if core_traits::from_str(trait_name) == Some(TraitId::Clone)
                )
        })
    }

    /// Authenticate the one standard-library lexical method whose plain source signature predates owned-result
    /// syntax but whose implementation always constructs new storage. Package, module, member and nominal type
    /// identities all participate so another `Path.joinpath`, another `joinpath` method or a changed result type
    /// cannot acquire this independent-result fact by spelling or shape alone.
    fn checked_standard_path_join_result(
        &self,
        receiver: Option<&Spanned<Expr>>,
        arguments: &[CallArg],
        span: Span,
        call: &super::super::InputCall,
        result: &ResolvedType,
    ) -> bool {
        let Some(receiver) = receiver else {
            return false;
        };
        let [CallArg::Positional(_)] = arguments else {
            return false;
        };
        let [parameter] = call.parameters.as_slice() else {
            return false;
        };
        let expected_origin = SymbolOrigin::Package {
            library: "std/system".to_string(),
            module_path: vec!["fs".to_string(), "path".to_string()],
        };
        let canonical_member = call.callee.namespace == SymbolNamespace::Member
            && call.callee.origin == expected_origin
            && call.callee.declaration_name == "joinpath"
            && call.callee.kind == SemanticSourceTargetKind::Method;
        let selected_surface = call.kind == super::super::InputCallKind::Ordinary
            && call.receiver == Some(Receiver::Immutable)
            && self.checker.type_info.resolved_identity(span) == Some(&call.callee)
            && self.checker.type_info.resolved_builtin_method_call(span).is_none()
            && self.checker.type_info.call_site_callable_params(span) == Some(call.parameters.as_slice())
            && parameter.kind == ParamKind::Normal
            && !parameter.is_mut
            && parameter.ty == ResolvedType::Str;
        let Some(receiver_type) = self.checker.type_info.expr_type(receiver.span) else {
            return false;
        };
        let mut receiver_path = Vec::new();
        let receiver_value_type = self
            .checker
            .explicit_ownership_value_type(receiver_type)
            .map(|value| {
                receiver_path.push(0);
                value
            })
            .unwrap_or_else(|| receiver_type.clone());
        let receiver_value_type = match receiver_value_type {
            ResolvedType::Ref(inner) => {
                receiver_path.push(0);
                *inner
            }
            other => other,
        };
        let mut result_path = Vec::new();
        let result_value_type = self
            .checker
            .explicit_ownership_value_type(result)
            .map(|value| {
                result_path.push(0);
                value
            })
            .unwrap_or_else(|| result.clone());
        let (ResolvedType::Named(_), ResolvedType::Named(_)) = (&receiver_value_type, &result_value_type) else {
            return false;
        };
        let Some(receiver_identity) = self
            .checker
            .type_info
            .expressions
            .expression_type_identities
            .get(&receiver.span)
            .and_then(|identities| identities.get(&receiver_path))
        else {
            return false;
        };
        let Some(result_identity) = self
            .checker
            .type_info
            .expressions
            .expression_type_identities
            .get(&span)
            .and_then(|identities| identities.get(&result_path))
        else {
            return false;
        };
        let canonical_path = receiver_identity.namespace == SymbolNamespace::OrdinaryLexical
            && receiver_identity.origin == expected_origin
            && receiver_identity.declaration_name == "Path"
            && receiver_identity.kind == SemanticSourceTargetKind::Newtype;
        canonical_member
            && selected_surface
            && canonical_path
            && receiver_identity == result_identity
            && !self.checker.type_holds_borrow(result)
            && !self.checker.type_holds_native_loan(result)
    }

    /// Determine whether the selected source call produces a value that can back an invocation-local borrow.
    /// The call itself still has to evaluate and retain all checked receiver and argument accesses.
    fn independent_source_call_result(&self, span: Span, result: &ResolvedType) -> bool {
        self.checker
            .type_info
            .protocols
            .explicit_input_calls
            .get(&span)
            .is_some_and(|call| {
                let Ok(contract) = self.selected_call_contract(call) else {
                    return false;
                };
                let explicitly_owned = call.kind == super::super::InputCallKind::Explicit
                    && contract.is_some_and(|contract| contract.result_source.is_none())
                    && crate::ownership_metadata::owned_result(contract).is_ok_and(|result| result.is_some());
                (call.kind == super::super::InputCallKind::Ordinary && call.parameters.is_empty())
                    || explicitly_owned
                    || (self.closed_source_call_result(call, contract, result)
                        && !self.checker.type_holds_native_loan(result))
            })
    }

    /// Lend a checked place with its original permissions or use short-lived storage for an independent value.
    /// Immutable values need no source evaluation. Other temporaries retain nested moves and loans.
    fn borrowed_input_source(
        &mut self,
        expression: &Spanned<Expr>,
        invocation: Span,
        incoming: Vec<usize>,
    ) -> Result<(Path, Vec<usize>), Unavailable> {
        if self.checker.type_info.immutable_ownership_value(expression) {
            return Ok((self.call_temporary(expression.span, invocation), incoming));
        }
        if let Some(view) = self.view_source(expression)? {
            let (outgoing, source) = self.evaluate_view_source(expression, view, incoming)?;
            return Ok((source, outgoing));
        }
        if let Some(relation) = self.native_result_relation(expression)?
            && relation.sources.len() == 1
        {
            let (outgoing, loans) = self.evaluate_native_result(expression, &relation, incoming)?;
            let loan = loans
                .first()
                .and_then(|loan| self.graph.loans.get(loan.0))
                .ok_or(Unavailable {
                    span: expression.span,
                    reason: "native chained borrow has no retained source loan".into(),
                })?;
            return Ok((
                Path {
                    place: loan.source.clone(),
                    through: loans.first().copied(),
                },
                outgoing,
            ));
        }
        if let Some(source) = self.optional_place(expression)? {
            return Ok((source, self.evaluate_place(expression, incoming)?));
        }
        if self.retaining_call_projection(expression) {
            return Err(Unavailable {
                span: expression.span,
                reason: "a returned view cannot borrow a temporary projection as its source place".into(),
            });
        }
        let ty = self.checker.type_info.expr_type(expression.span).ok_or(Unavailable {
            span: expression.span,
            reason: "temporary argument has no checked type".into(),
        })?;
        // A list literal evaluates each element through its checked store contract. A complete model or class
        // constructor likewise produces fresh storage after its checked fields evaluate.
        let fresh_constructor = self
            .checker
            .type_info
            .constructor_field_binding(expression.span)
            .is_some();
        let fresh_projection =
            super::call_results::call_result_projection(&self.checker.type_info, expression).is_some();
        let independent_source_result = self.independent_source_call_result(expression.span, ty);
        let independent_callable_result = self.checker.held_function_result_has_no_loan(expression.span, ty);
        let standard_path_join_result = match &expression.node {
            Expr::MethodCall(inner_receiver, _, _, inner_arguments) => self
                .checker
                .type_info
                .protocols
                .explicit_input_calls
                .get(&expression.span)
                .is_some_and(|call| {
                    self.checked_standard_path_join_result(
                        Some(inner_receiver),
                        inner_arguments,
                        expression.span,
                        call,
                        ty,
                    )
                }),
            _ => false,
        };
        let independent_native_result = self.checker.native_result_is_independent(expression.span);
        // An eager comprehension owns its buffer. Its element evaluation is still projected below, and a buffer
        // whose elements carry loans cannot use temporary independent storage.
        let independent_comprehension = matches!(expression.node, Expr::ListComp(..))
            && !self.checker.type_holds_borrow(ty)
            && !self.checker.type_holds_native_loan(ty);
        if !plain_result(ty)
            && !matches!(expression.node, Expr::List(_))
            && !fresh_constructor
            && !fresh_projection
            && !independent_source_result
            && !independent_callable_result
            && !standard_path_join_result
            && !independent_native_result
            && !independent_comprehension
        {
            let stop = Unavailable {
                span: expression.span,
                reason: "temporary argument needs retained dependency facts".into(),
            };
            let selected = self
                .checker
                .type_info
                .protocols
                .explicit_input_calls
                .get(&expression.span);
            if selected.is_none_or(|call| {
                call.kind != super::super::InputCallKind::Ordinary || call.generic_result_source.is_some()
            }) || self.checker.type_holds_borrow(ty)
                || self.checker.type_holds_native_loan(ty)
            {
                return Err(stop);
            }
            self.require_source_profile(stop)?;
        }
        let outgoing = self.expression(expression, incoming, true)?;
        Ok((self.call_temporary(expression.span, invocation), outgoing))
    }

    /// A borrowed argument derives its permissions from the evaluated source. Exclusive access and permission to
    /// write remain separate, and reborrowing preserves the parent's dependency rather than upgrading the owner.
    pub(super) fn call_loan(&mut self, source: Path, exclusive: bool, writable: bool, span: Span) -> LoanId {
        let id = LoanId(self.graph.loans.len());
        self.graph.loans.push(Loan {
            source: source.place,
            kind: if exclusive {
                LoanKind::Exclusive
            } else {
                LoanKind::Shared
            },
            writable: exclusive && writable,
            parent: source.through,
            span,
        });
        id
    }
}

include!("calls/arguments.rs");
