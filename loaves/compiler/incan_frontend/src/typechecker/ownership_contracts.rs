//! Canonical RFC 164 contracts, source access checks and staged executable-body admission.
//!
//! A direct input annotation is admitted only with its complete supported body proof. Returned dependencies,
//! deferred boundaries and unsupported storage shapes remain refused rather than acquiring repair copies.

use incan_lang::lang::types::collections::{self, CollectionTypeId};
use incan_lang::lang::types::ownership::{self, OwnershipMode};
use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind, SymbolOrigin};

mod admission;
pub(in crate::typechecker) mod appended_values;
mod builtin_calls;
mod builtins;
mod call_overlap;
mod callable_inputs;
pub(crate) use call_overlap::{CallInputOverlap, CallInputOverlaps, OverlapRepair, settled_call_access};
pub use callable_inputs::CallableInputCheck;
pub(in crate::typechecker) mod borrow_layouts;
mod checked;
mod closure_bodies;
mod copy;
pub(super) mod defaults;
mod dictionary;
pub(super) mod flow;
mod iteration;
mod lazy_exits;
pub(super) mod lending;
mod local_sources;
pub(in crate::typechecker) mod loop_items;
pub(in crate::typechecker) mod mutation;
pub(super) mod native;
mod native_lifetimes;
pub(super) mod place_bindings;
pub(super) mod projection;
mod report;
mod source;
mod static_reader_locks;
mod static_readers;
pub(in crate::typechecker) use static_readers::StaticReaderFlow;
pub(super) mod stored_borrows;
mod trait_inputs;
pub(super) mod type_answers;
mod view_arguments;
pub(super) use view_arguments::view_argument_value;

pub(super) use admission::{direct_function_boundary, method_input_header};
pub(crate) use builtins::{byte_slice_view, carried_view_binding};
pub(super) use source::{CallableSource, Unavailable};

use super::type_info::OwnedFact;
use super::{ResolvedOperatorKind, TypeCheckInfo, TypeChecker};
use crate::ast::{AssertKind, Expr, Pattern, PatternArg, Span, Spanned, Statement, Type};
use crate::diagnostics::CompileError;
use crate::symbols::ResolvedType;

/// Decouple the receiver access of a checked callable invocation from its ordinary argument slots.
fn callable_receiver_access(kind: ResolvedOperatorKind) -> Option<flow::Access> {
    match kind {
        ResolvedOperatorKind::ConsumingCall => Some(flow::Access::Move),
        ResolvedOperatorKind::MutableCall => Some(flow::Access::Write),
        _ => None,
    }
}

/// Return an assertion's one observed operand when success introduces no stored binding.
fn assertion_observation(kind: &AssertKind) -> Option<&Spanned<Expr>> {
    match kind {
        AssertKind::Condition(condition) => Some(condition),
        AssertKind::IsPattern { value, pattern } => match &pattern.node {
            Pattern::Constructor(_, arguments)
                if arguments.iter().all(|argument| {
                    matches!(argument, PatternArg::Positional(pattern) if matches!(pattern.node, Pattern::Wildcard))
                }) => Some(value),
            _ => None,
        },
        AssertKind::Raises { .. } => None,
    }
}

/// One body-owned source analysis. Unsupported projection and malformed internal facts remain distinct from a
/// completed analysis with user-program conflicts; none of these variants alone enables executable lowering.
#[derive(Debug, Clone)]
pub(super) enum InputFlow {
    Checked {
        graph: flow::Graph,
        analysis: flow::SettledAnalysis,
    },
    Unavailable(source::Unavailable),
    Invalid {
        graph: flow::Graph,
        fault: flow::InvalidGraph,
    },
}

/// Canonical local annotation facts captured before a later binding can shadow a prelude or alias name.
#[derive(Debug, Clone)]
pub(super) struct LocalMode {
    pub owner: incan_semantics_core::CanonicalSymbolId,
    pub mode: OwnershipMode,
    pub value_type: ResolvedType,
    pub writable: bool,
    pub annotation: Span,
}

impl LocalMode {
    /// Whether `binding` is the checked type of this mode's local: its value type, or for a borrow annotated
    /// `Borrowed[T]` or `BorrowedMut[T]`, the declared reference to that value in the same mode (RFC 164).
    pub(super) fn declares(&self, binding: Option<&ResolvedType>) -> bool {
        binding == Some(&self.value_type)
            || match (self.mode, binding) {
                (OwnershipMode::Borrowed, Some(ResolvedType::Ref(referent)))
                | (OwnershipMode::BorrowedMut, Some(ResolvedType::RefMut(referent))) => **referent == self.value_type,
                _ => false,
            }
    }
}

impl OwnedFact for LocalMode {
    /// A local belongs to the body that declares it.
    fn owner(&self) -> Option<&incan_semantics_core::CanonicalSymbolId> {
        Some(&self.owner)
    }
}

impl TypeCheckInfo {
    /// Resolve a checked record field to its declaration or a native variant payload to its exact storage slot.
    fn pattern_field_projection(&self, constructor: Span, field: &Spanned<String>) -> Option<flow::Projection> {
        if let Some(identity) = self.resolved_identity(field.span) {
            return Some(flow::Projection::Field(identity.clone()));
        }
        let (_, names) = self.checked_rust_variant_payload(self.resolved_identity(constructor)?)?;
        let slot = names.iter().position(|name| name == &field.node)?;
        Some(flow::Projection::TupleSlot(slot))
    }

    /// An implicit place mode is anchored at its binding. An authored ownership contract keeps its annotation span.
    fn place_mode_span(&self, owner: &CanonicalSymbolId) -> Option<Span> {
        self.protocols
            .explicit_local_modes
            .of(owner)
            .find_map(|(local, mode)| (mode.annotation == local.declaration_span).then_some(mode.annotation))
    }

    /// Ordinary place aliases use the checked graph without giving the whole callable an explicit input ABI. A body
    /// that declares no place mode is one when its recorded flow was projected as one: a body that needs its flow only
    /// for a local bound to a `setdefault` entry.
    pub(crate) fn ordinary_place_body(&self, owner: &CanonicalSymbolId) -> bool {
        if self.place_mode_span(owner).is_none() {
            return matches!(
                self.protocols.explicit_input_flow.get(owner),
                Some(InputFlow::Checked { graph, .. }) if graph.ordinary_place_aliases
            );
        }
        !self.declarations.ownership_contracts.contains_key(owner)
            && !self
                .protocols
                .explicit_local_modes
                .of(owner)
                .any(|(local, mode)| mode.annotation != local.declaration_span)
            && !self
                .protocols
                .explicit_input_calls
                .of(owner)
                .any(|(_, call)| call.kind == InputCallKind::Explicit)
    }
}

/// An indexed local must have the permission to take its loan even in a body checked with ordinary native ownership.
fn native_borrow_conflict(graph: &flow::Graph, conflict: &flow::Conflict, facts: &TypeCheckInfo) -> bool {
    match conflict.kind {
        flow::ConflictKind::ActiveLoan(_) | flow::ConflictKind::Outlives(_) | flow::ConflictKind::Escapes(..) => true,
        // A local partial's kept preset moves its place in; an ordinary body reports a later use of that place, as it
        // reports a conflict with a partial's loan.
        flow::ConflictKind::Moved(origin) => report::partial_kept_preset(graph, origin, facts),
        flow::ConflictKind::Permission => {
            let flow::Event::Borrow(id) = graph.nodes[conflict.node].event else {
                return false;
            };
            graph.loans[id.0]
                .source
                .projection
                .iter()
                .any(|step| matches!(step, flow::Projection::Element(_)))
                && graph.local_loans.values().any(|loan| *loan == id)
        }
        _ => false,
    }
}

/// One successfully checked call retains the exact contract owner and instantiated parameter values. A call in
/// declaration/default evaluation has no callable body owner, but still cannot cross a record profile unaware of it.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct InputCall {
    /// Complete call-site span anchoring independently retained selection and header facts.
    pub site: Span,
    pub kind: InputCallKind,
    /// An authenticated source selection outside the current executable proof's admitted surface.
    pub prospective_only: bool,
    pub owner: Option<incan_semantics_core::CanonicalSymbolId>,
    pub callee: incan_semantics_core::CanonicalSymbolId,
    pub parameters: Vec<crate::symbols::CallableParam>,
    pub receiver: Option<crate::ast::Receiver>,
    /// Input whose stored loan survives through a generic binder shared with the selected result.
    pub generic_result_source: Option<crate::ownership_metadata::SourceSlot>,
}

impl OwnedFact for InputCall {
    /// A call belongs to the body that makes it. One in a declaration or default has no body.
    fn owner(&self) -> Option<&incan_semantics_core::CanonicalSymbolId> {
        self.owner.as_ref()
    }
}

impl InputCall {
    /// Direct calls without a receiver evaluate fixed arguments in declaration order.
    fn evaluates_in_declaration_order(&self) -> bool {
        self.receiver.is_none() && self.kind != InputCallKind::Indirect
    }

    /// A fixed, immutable text slot of the selected callback can receive a whole local by value. The checked
    /// indirect record already holds the authored header even when ordinary ABI lowering needs no header snapshot.
    fn indirect_text_slot(&self, slot: usize) -> bool {
        self.kind == InputCallKind::Indirect
            && self
                .owner
                .as_ref()
                .is_some_and(|owner| owner.origin == self.callee.origin)
            && self
                .parameters
                .get(slot)
                .is_some_and(|parameter| parameter.ty == ResolvedType::Str)
            && self.parameters.iter().all(|parameter| {
                parameter.kind == crate::ast::ParamKind::Normal
                    && !parameter.is_mut
                    && !parameter.has_default
                    && !parameter.is_partial_preset
            })
    }
}

/// Declaration classification is separate from argument access. Ordinary facts are provisional until their body
/// independently requires an input proof, and cannot replace an explicit contract missing from the declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InputCallKind {
    /// The selected declaration carries an explicit input contract.
    Explicit,
    /// A synchronous plain declaration retains its existing inferred ABI.
    Ordinary,
    /// A checked callable value uses the parameter surface retained at this call site.
    Indirect,
    /// A native item, whose selected Rust signature gives each slot its access.
    Native,
}

impl TypeChecker {
    /// Return the runtime value beneath one canonical ownership wrapper in a checked type position.
    pub(in crate::typechecker) fn explicit_ownership_value_type(&self, ty: &ResolvedType) -> Option<ResolvedType> {
        self.explicit_ownership_value_type_ref(ty).cloned()
    }

    /// Inspect the runtime value beneath one canonical ownership wrapper without copying its type.
    pub(super) fn explicit_ownership_value_type_ref<'ty>(&self, ty: &'ty ResolvedType) -> Option<&'ty ResolvedType> {
        let ResolvedType::Generic(name, arguments) = ty else {
            return None;
        };
        self.explicit_ownership_mode(name)?;
        let [underlying] = arguments.as_slice() else {
            return None;
        };
        Some(underlying)
    }

    /// The body writer starts with isolated references. Retain the prepared parameter bindings before statement
    /// checking can shadow their names, so source admission and persisted restoration use the same canonical facts.
    pub(super) fn retain_callable_input_bindings(&mut self, callable: CallableSource<'_>) {
        let parameters = callable.params();
        let mut registered_reader = None;
        for parameter in parameters {
            self.record_write_target_identity(parameter.span, &parameter.node.name);
            let reader = self
                .type_info
                .resolved_write_type(parameter.span, &parameter.node.name)
                .is_some_and(|ty| ty.iterator_item_type().is_some());
            if !reader {
                continue;
            }
            let registered = *registered_reader.get_or_insert_with(|| {
                self.current_body_identity()
                    .is_some_and(|owner| self.registered_iterator_source_body(owner))
            });
            if !registered {
                self.note_lazy_result_body();
            }
        }
    }

    /// Name the authored access of one prepared parameter slot, including native reference spellings.
    fn callable_parameter_mode(&self, owner: &CanonicalSymbolId, slot: usize) -> Option<OwnershipMode> {
        self.checked_input_contract(owner, slot)
            .map(|mode| mode.mode)
            .or_else(|| self.type_info.native_borrow_input(owner, slot))
    }

    /// RFC 164: mark the active callable as lending a place to an exclusive borrow or binding a local borrow of a
    /// value outside the whole-body proof, so its loan conflicts are still reported.
    pub(in crate::typechecker) fn note_native_borrow_body(&mut self) {
        if let Some(identity) = self.current_body_identity().cloned() {
            self.candidate_set_write(|checker| &mut checker.native_borrow_bodies, &identity);
            self.native_borrow_bodies.insert(identity);
        }
    }

    /// Mark the active callable as containing a checked lazy result. This keeps the ordinary-body activation path
    /// proportional to bodies that can retain a lazy source instead of rescanning every checked callable.
    pub(in crate::typechecker) fn note_lazy_result_body(&mut self) {
        if let Some(identity) = self.current_body_identity().cloned() {
            self.candidate_set_write(|checker| &mut checker.lazy_result_bodies, &identity);
            self.lazy_result_bodies.insert(identity);
        }
    }

    /// Mark a statement loop as borrowing a direct stored list. This is activation metadata only: the ownership graph
    /// later resolves the canonical place, loan, loop back-edge and any conflicting replacement.
    pub(in crate::typechecker) fn note_borrowed_iteration_loop(&mut self, iter: &Spanned<Expr>) {
        // A borrowed list, in either spelling, is iterated through its borrow (RFC 164).
        let iterated = self
            .type_info
            .expr_type(iter.span)
            .map(|ty| super::helpers::borrowed_value_type(ty.clone()));
        if !matches!(&iterated, Some(ResolvedType::Generic(name, _))
                if collections::from_str(name) == Some(CollectionTypeId::List))
        {
            return;
        }
        let borrowed = checked_graph_place(iter, &self.type_info);
        if let Some(context) = self.loop_stack.last_mut() {
            context.borrowed_iteration = borrowed;
        }
    }

    /// Activate graph analysis when a resolved binding replacement owns an active iteration place.
    pub(in crate::typechecker) fn note_iteration_binding_replacement(&mut self, name: &str, span: Span) {
        let Some(identity) = self.type_info.resolved_write_identity(span, name).cloned() else {
            return;
        };
        self.note_iteration_place_replacement(flow::Place {
            root: flow::Root::Binding(identity),
            projection: Vec::new(),
        });
    }

    /// Activate graph analysis when a resolved field replacement owns an active iteration place.
    pub(in crate::typechecker) fn note_iteration_field_replacement(&mut self, object: &Spanned<Expr>, span: Span) {
        let Some(mut target) = checked_graph_place(object, &self.type_info) else {
            return;
        };
        let Some(field) = self
            .type_info
            .resolved_identity(span)
            .filter(|identity| identity.kind == SemanticSourceTargetKind::Field)
            .cloned()
        else {
            return;
        };
        target.projection.push(flow::Projection::Field(field));
        self.note_iteration_place_replacement(target);
    }

    /// Mark the current body only when a checked replacement contains the canonical place borrowed by an active
    /// direct loop. The graph still owns the loan, liveness, conflict and diagnostic decision.
    fn note_iteration_place_replacement(&mut self, target: flow::Place) {
        let overlaps = self.loop_stack.iter().any(|context| {
            context
                .borrowed_iteration
                .as_ref()
                .is_some_and(|borrowed| target.contains(borrowed))
        });
        if overlaps && let Some(identity) = self.current_body_identity().cloned() {
            self.candidate_set_write(|checker| &mut checker.iteration_replacement_bodies, &identity);
            self.iteration_replacement_bodies.insert(identity);
        }
    }

    /// Mark the active callable when a selected builtin member returns or transforms a lazy iterator.
    pub(in crate::typechecker) fn note_lazy_result_member(
        &mut self,
        operation: Option<incan_lang::lang::builtins::BuiltinMethodId>,
    ) {
        let method = match operation {
            Some(incan_lang::lang::builtins::BuiltinMethodId::ListIter) => {
                Some(incan_lang::lang::surface::iterator_methods::IteratorMethodId::Iter)
            }
            Some(incan_lang::lang::builtins::BuiltinMethodId::Iterator(method))
            | Some(incan_lang::lang::builtins::BuiltinMethodId::Generator(method)) => Some(method),
            _ => None,
        };
        if method.is_some_and(|method| !incan_lang::lang::surface::iterator_methods::is_terminal(method)) {
            self.note_lazy_result_body();
        }
    }

    /// Capture explicit input flow while the checked lexical frame and body-owned expression facts are active.
    /// Statement output owns the result; it is never rediscovered by lowering or published as a valid empty graph.
    pub(super) fn record_explicit_input_flow(&mut self, callable: CallableSource<'_>, span: Span) {
        let Some(identity) = self.current_body_identity().cloned() else {
            return;
        };
        // The declaration span covers only its header; the body is the extent of its statements.
        let body = match (callable.body().first(), callable.body().last()) {
            (Some(first), Some(last)) => Some(Span {
                start: first.span.start,
                end: last.span.end,
                ..first.span
            }),
            _ => None,
        };
        self.check_partial_uses(callable.body());
        self.collect_type_answers();
        if let Some(body) = body {
            self.keep_closure_thread_answers(body);
        }
        self.record_input_flow(callable, span, body, identity.clone());
        self.retain_type_answers(&identity);
    }

    /// Read this callable's recorded call requirements once. Closure eligibility and ordinary flow production use
    /// the same explicit-input and consuming-call decisions, including indirect callables with owned parameters.
    fn input_call_requirements(&self, identity: &CanonicalSymbolId) -> (bool, bool) {
        self.type_info.protocols.explicit_input_calls.of(identity).fold(
            (false, false),
            |(explicit, consuming), (_, call)| {
                let owns_input = call.kind == InputCallKind::Indirect
                    && call.parameters.iter().any(|parameter| {
                        !parameter.is_partial_preset
                            && self
                                .function_input_mode(&parameter.ty)
                                .is_some_and(|(access, _)| access == incan_semantics_core::IncanInputAccess::Owned)
                    });
                (
                    explicit
                        || (call.kind == InputCallKind::Explicit
                            && !self.refused_ownership_authorities.contains(&call.callee))
                        || (call.kind == InputCallKind::Indirect && owns_input),
                    consuming
                        || (call.kind == InputCallKind::Indirect
                            && self
                                .type_info
                                .resolved_operator_call(call.site)
                                .is_some_and(|operation| operation.kind == ResolvedOperatorKind::ConsumingCall)),
                )
            },
        )
    }

    /// Build and publish the input flow of the callable `identity`, when its `body` needs one. A call through a local
    /// partial needs the explicit flow only for what it supplies itself, not for the presets the partial holds. A body
    /// that needs the flow only for a local bound to a `setdefault` entry or a consuming closure keeps its ordinary
    /// place profile. A closure's own result transfers retain the strict invocation proof independently.
    fn record_input_flow(
        &mut self,
        callable: CallableSource<'_>,
        span: Span,
        body: Option<Span>,
        identity: CanonicalSymbolId,
    ) {
        let requires_declared_flow = self.type_info.declarations.ownership_contracts.contains_key(&identity)
            || self.type_info.protocols.explicit_local_modes.has_owner(&identity);
        let binds_entry_view = self.entry_view_bodies.remove(&identity);
        let checked_environment = self.checked_nested_environment(callable.body());
        // A reader returned by a closure may borrow its environment even when the callable has no explicit inputs.
        // Its settled result keeps that invocation's source proof under the closure's own existing identity.
        let closure_reader_result = crate::closure_body::is_closure(&identity)
            && self
                .type_info
                .declarations
                .function_bindings_by_span
                .get(&identity.declaration_span)
                .is_some_and(|binding| closure_bodies::returns_iterator(&binding.return_type));
        let closure_result_transfer = self.closure_result_body_needs_flow(&identity, callable);
        let closure_capture_flow =
            crate::closure_body::is_closure(&identity) && self.closure_captures_need_flow(identity.declaration_span);
        let (explicit_calls, consuming_calls) = self.input_call_requirements(&identity);
        let requires_explicit_inputs =
            requires_declared_flow || closure_result_transfer || closure_reader_result || explicit_calls;
        let requires_environment_flow = checked_environment || consuming_calls || closure_capture_flow;
        let requires_explicit_flow = requires_explicit_inputs || binds_entry_view || requires_environment_flow;
        let may_retain_lazy_result = self.lazy_result_bodies.remove(&identity);
        let may_replace_borrowed_iteration = self.iteration_replacement_bodies.remove(&identity);
        let may_classify_dictionary_lookup = self.dictionary_lookup_bodies.remove(&identity);
        let may_take_loop_items = self.loop_item_bodies.remove(&identity);
        let may_conflict_through_borrows = self.native_borrow_bodies.remove(&identity);
        let retains_lazy_result = may_retain_lazy_result && body_retains_lazy_result(callable.body(), &self.type_info);
        let needs_input_flow = requires_explicit_flow
            || may_replace_borrowed_iteration
            || may_classify_dictionary_lookup
            || may_take_loop_items
            || retains_lazy_result
            || may_conflict_through_borrows;
        // A local bound to a `setdefault` entry aliases the stored value as an ordinary place alias does, so a body
        // that needs its proof for that alone is projected in the ordinary-place profile: a builtin that only
        // observes its inputs, such as `get` or `upper`, is read there without explicit input facts.
        let ordinary_places = self.type_info.ordinary_place_body(&identity)
            || ((binds_entry_view || requires_environment_flow) && !requires_explicit_inputs);
        if !needs_input_flow {
            self.drop_ordinary_input_calls(&identity);
            return;
        }
        // RFC 164: ordinary bodies report overlapping loans and access to indexed locals. Other permission and
        // transfer checks in the explicit profile do not apply to ordinary owned uses that take a clone.
        let borrow_conflicts_only = may_conflict_through_borrows
            && !requires_explicit_flow
            && !may_replace_borrowed_iteration
            && !may_classify_dictionary_lookup
            && !may_take_loop_items
            && !retains_lazy_result;
        if body.is_some() {
            native::retain_native_input_calls(&mut self.type_info.protocols, &self.type_info.rust, &identity, body);
        }
        self.retain_input_copy_values(&identity, span);
        self.native_borrow_pass = borrow_conflicts_only;
        let (graph, reports) = source::build_reporting_views(
            self,
            callable,
            span,
            &identity,
            (may_replace_borrowed_iteration || may_take_loop_items) && !requires_explicit_flow,
            ordinary_places,
        );
        self.native_borrow_pass = false;
        let view_refused = !reports.view_errors.is_empty() || !reports.input_errors.is_empty();
        self.errors.extend(reports.input_errors);
        self.errors.extend(reports.view_errors);
        let output = self.settled_input_flow(
            graph,
            &reports.call_alias_overlaps,
            view_refused,
            borrow_conflicts_only,
            ordinary_places,
            span,
        );
        for (site, pairs) in reports.call_alias_overlaps {
            self.retain_overlap_pairs(site, pairs);
        }
        self.remove_prospective_call_headers(&identity);
        // A conflict-only profile does not make an otherwise ordinary body require executable admission.
        if ((may_replace_borrowed_iteration || may_take_loop_items || borrow_conflicts_only) && !requires_explicit_flow)
            || (may_classify_dictionary_lookup
                && !requires_explicit_flow
                && !may_replace_borrowed_iteration
                && !retains_lazy_result)
        {
            self.drop_ordinary_input_calls(&identity);
            return;
        }
        self.publish_input_flow(callable, span, identity, output, view_refused);
    }

    /// Publish the executable input proof and report admission diagnostics when the source has not already
    /// reported an invalid return.
    fn publish_input_flow(
        &mut self,
        callable: CallableSource<'_>,
        span: Span,
        identity: CanonicalSymbolId,
        output: InputFlow,
        view_refused: bool,
    ) {
        if view_refused {
            self.type_info.protocols.explicit_input_flow.insert(identity, output);
            return;
        }
        let has_source_conflicts = self.retain_local_input_flow(&identity, output);
        // A validated conflict already produced its operation-owned diagnostic. The executable-body gate must still
        // reject that graph if lowering asks for it, but repeating the rejection here exposes an internal proof
        // consequence as a second source error.
        if has_source_conflicts {
            return;
        }
        if let Some(InputFlow::Unavailable(unavailable)) = self.type_info.protocols.explicit_input_flow.get(&identity)
            && unavailable.reason == source::BORROWED_VALUE_IN_OWNED_FIELD
        {
            let unavailable_span = unavailable.span;
            self.candidate_set_write(|checker| &mut checker.refused_ownership_authorities, &identity);
            self.refused_ownership_authorities.insert(identity.clone());
            self.errors.push(
                CompileError::type_error(
                    "A plain owned field cannot store an exclusive borrow itself".to_string(),
                    unavailable_span,
                )
                    .with_stable_code("INCAN-T0123")
                    .with_note("The field's declared type owns its value; a value read through a borrow is copied into it, an exclusive borrow itself never is")
                    .with_hint("Write `.clone()` to store a copy")
                    .with_hint("Declare the carrying field as a type parameter and instantiate the carrier as Carrier[Borrowed[T]]"),
            );
            return;
        }
        self.report_unproved_contract(callable, &identity, span);
    }

    /// Keep a body proof for alias lowering. An unavailable place loan needs a source diagnostic before lowering.
    fn retain_local_input_flow(&mut self, identity: &CanonicalSymbolId, output: InputFlow) -> bool {
        let mut refused = matches!(&output, InputFlow::Checked { analysis, .. } if !analysis.conflicts.is_empty());
        if let Some(declaration) = self.type_info.place_mode_span(identity) {
            let failure = match &output {
                InputFlow::Unavailable(stop) => Some((stop.reason.as_str(), Some(stop.span))),
                InputFlow::Invalid { fault, .. } => Some((fault.0, None)),
                InputFlow::Checked { .. } => None,
            };
            if let Some((reason, stop)) = failure {
                let mut error =
                    CompileError::type_error(format!("Cannot establish this local borrow: {reason}"), declaration)
                        .with_stable_code("INCAN-T0126")
                        .with_hint("Use an explicit .clone() when the local should own an independent value");
                if let Some(stop) = stop {
                    error = error.with_related_span(stop, "ownership analysis stops at this operation");
                }
                self.errors.push(error);
                refused = true;
            }
        }
        self.type_info
            .protocols
            .explicit_input_flow
            .insert(identity.clone(), output);
        refused
    }

    /// Drop non-explicit call facts for a body without an executable proof, including native signature projections.
    fn drop_ordinary_input_calls(&mut self, identity: &CanonicalSymbolId) {
        let protocols = &mut self.type_info.protocols;
        let dropped = protocols
            .explicit_input_calls
            .remove_of(identity, |call| call.kind != InputCallKind::Explicit);
        for call in dropped.iter().filter(|call| call.kind == InputCallKind::Native) {
            protocols.native_input_contracts.remove(&call.callee);
        }
    }

    /// Preserve the source graph's established executable admission when a selected concrete instantiation adds
    /// a prospective input fact outside the executable proof's admitted headers.
    fn remove_prospective_call_headers(&mut self, identity: &CanonicalSymbolId) {
        self.type_info
            .protocols
            .explicit_input_calls
            .remove_of(identity, |call| call.prospective_only);
    }

    /// Settle a built source graph into its recorded flow. A graph whose returned view was refused has no proof; an
    /// analyzed graph records its read-only dictionary lookups and reports its conflicts, only its active-loan
    /// conflicts when the body is checked for borrow conflicts alone. `ordinary_places` marks a graph projected as an
    /// ordinary place body, which [`TypeCheckInfo::ordinary_place_body`] reads back from the recorded flow.
    fn settled_input_flow(
        &mut self,
        graph: Result<flow::Graph, Unavailable>,
        call_alias_overlaps: &[(Span, Vec<CallInputOverlap>)],
        view_refused: bool,
        borrow_conflicts_only: bool,
        ordinary_places: bool,
        span: Span,
    ) -> InputFlow {
        match graph {
            // A return that does not borrow the declared view source leaves the body without a proof.
            Ok(_) if view_refused => InputFlow::Unavailable(Unavailable {
                span,
                reason: "returned view does not borrow its declared source".into(),
            }),
            Ok(mut graph) => {
                self.errors.extend(loop_items::settle(&mut graph, &mut self.type_info));
                graph.ordinary_place_aliases = ordinary_places || self.type_info.ordinary_place_body(&graph.owner);
                if graph.ordinary_place_aliases {
                    graph.retain_observable_store_accesses();
                }
                place_bindings::settle_builtin_stores(&mut graph);
                match flow::analyze(&graph) {
                    Ok(analysis) => {
                        if graph.ordinary_place_aliases && analysis.conflicts.is_empty() {
                            graph.pending_alias_accesses =
                                place_bindings::required_alias_accesses(&graph, &analysis, &self.type_info);
                        }
                        for lookup in dictionary::read_only_lookups(&graph, &analysis) {
                            self.type_info.record_read_only_dict_lookup(lookup);
                        }
                        let errors = if borrow_conflicts_only {
                            let mut loans = flow::Analysis::clone(&analysis);
                            loans
                                .conflicts
                                .retain(|conflict| native_borrow_conflict(&graph, conflict, &self.type_info));
                            report::conflicts(&graph, &loans, &self.type_info)
                        } else {
                            report::conflicts(&graph, &analysis, &self.type_info)
                        };
                        self.errors.extend(call_overlap::describe_proven_alias_conflicts(
                            &self.type_info,
                            call_alias_overlaps,
                            errors,
                        ));
                        InputFlow::Checked { graph, analysis }
                    }
                    Err(fault) => InputFlow::Invalid { graph, fault },
                }
            }
            Err(reason) => InputFlow::Unavailable(reason),
        }
    }

    /// Report an owning body whose ownership contract its executable input cannot prove, naming where source
    /// analysis stopped or the graph fault it found.
    fn report_unproved_contract(&mut self, callable: CallableSource<'_>, identity: &CanonicalSymbolId, span: Span) {
        let admission = match callable {
            CallableSource::Function(function) => self.type_info.executable_function_input(identity, function),
            CallableSource::Method(method) => self.type_info.executable_method_input(identity, method),
            CallableSource::Property(_, _) => self.type_info.executable_input(identity, callable),
        };
        if let Err(reason) = admission {
            if let Some(InputFlow::Unavailable(unavailable)) =
                self.type_info.protocols.explicit_input_flow.get(identity)
                && let Some(error) = report::unavailable_call_diagnostic(unavailable, span)
            {
                self.errors.push(error);
                return;
            }
            let mut error = CompileError::type_error(
            format!("Ownership contract cannot be proved: {reason}"), span,
        ).with_stable_code("INCAN-T0123")
            .with_note("The entire owning body must retain supported access, storage and cleanup facts; a valid annotation alone is insufficient");
            // Name the construct source analysis stopped at, or the graph fault it found, so the refusal points at
            // what to change.
            match self.type_info.protocols.explicit_input_flow.get(identity) {
                Some(InputFlow::Unavailable(unavailable)) => {
                    error = error.with_note(format!("source analysis stops: {}", unavailable.reason));
                    if unavailable.span != span {
                        error = error.with_related_span(unavailable.span, "source analysis stops here");
                    }
                }
                Some(InputFlow::Invalid { fault, .. }) => {
                    error = error.with_note(format!("source analysis produced an invalid graph: {}", fault.0));
                }
                _ => {}
            }
            self.errors.push(error);
        }
    }

    /// Resolve a mode only when ordinary lookup selects its canonical builtin declaration.
    pub(super) fn explicit_ownership_mode(&self, name: &str) -> Option<OwnershipMode> {
        let symbol = self
            .symbols
            .lookup(name)
            .or_else(|| ownership::from_str(name).and_then(|mode| self.symbols.lookup(mode.as_str())))?;
        let identity = self.symbols.identity_of(symbol)?;
        if identity.origin != SymbolOrigin::Builtin {
            return None;
        }
        ownership::from_str(&identity.declaration_name)
    }

    /// Keep prelude access contracts from becoming accidental runtime wrapper constructors.
    pub(super) fn refuse_explicit_ownership_constructor(&mut self, name: &str, span: Span) -> bool {
        let Some(mode) = self.explicit_ownership_mode(name) else {
            return false;
        };
        self.errors.push(
            CompileError::type_error(
                format!(
                    "'{}' is an ownership annotation, not a runtime constructor",
                    mode.as_str()
                ),
                span,
            )
            .with_stable_code("INCAN-T0123")
            .with_hint("Write the contract in a type annotation instead of wrapping the value in a call"),
        );
        true
    }

    /// Refuse explicit modes outside their implemented binding and callable-input positions.
    ///
    /// The annotation retains its generic shape; this diagnostic prevents interpreting that shape as a value wrapper
    /// or turning it into a native reference before the contract's executable semantics exist.
    pub(super) fn refuse_unimplemented_ownership_annotation(&mut self, annotation: &Spanned<Type>) {
        match &annotation.node {
            Type::Simple(name) | Type::Generic(name, _) => {
                if let Some(mode) = self.explicit_ownership_mode(name) {
                    let valid_arity = matches!(&annotation.node, Type::Generic(_, arguments) if arguments.len() == 1);
                    let message = if valid_arity {
                        format!(
                            "Explicit ownership contract '{}[T]' cannot be proved at this boundary",
                            mode.as_str()
                        )
                    } else {
                        format!(
                            "Ownership contract '{}' requires exactly one type argument",
                            mode.as_str()
                        )
                    };
                    self.errors.push(CompileError::type_error(message, annotation.span)
                        .with_stable_code("INCAN-T0123")
                        .with_note("This compiler refuses the contract rather than compiling it with implicit copy or clone semantics"));
                }
                if let Type::Generic(_, arguments) = &annotation.node {
                    for argument in arguments {
                        self.refuse_unimplemented_ownership_annotation(argument);
                    }
                }
            }
            Type::DottedGeneric(_, arguments) | Type::Tuple(arguments) => {
                for argument in arguments {
                    self.refuse_unimplemented_ownership_annotation(argument);
                }
            }
            Type::Function(parameters, result) => {
                for parameter in parameters {
                    self.refuse_unsupported_function_input(parameter);
                }
                self.refuse_unimplemented_ownership_annotation(result);
            }
            Type::Ref(inner) | Type::RefMut(inner) | Type::MutParam(inner) | Type::AsyncFunction(inner) => {
                self.refuse_unimplemented_ownership_annotation(inner);
            }
            _ => {}
        }
    }

    /// A callable input owns its mode independently of the holder's type. Its referent and the callable result
    /// still pass through the normal annotation checks.
    pub(super) fn refuse_unsupported_function_input(&mut self, parameter: &Spanned<Type>) {
        let parameter = match &parameter.node {
            Type::SignatureParameter(parameter) => &parameter.ty,
            _ => parameter,
        };
        if let Type::Generic(name, arguments) = &parameter.node
            && let [value] = arguments.as_slice()
            && self
                .explicit_ownership_mode(name)
                .and_then(callable_inputs::function_input_access)
                .is_some()
        {
            self.refuse_unimplemented_ownership_annotation(value);
        } else {
            self.refuse_unimplemented_ownership_annotation(parameter);
        }
    }
}

/// Resolve the canonical graph place of the direct binding and stored-field shapes statement iteration supports.
pub(super) fn checked_graph_place(expression: &Spanned<Expr>, facts: &TypeCheckInfo) -> Option<flow::Place> {
    match &expression.node {
        Expr::Ident(_) => Some(flow::Place {
            root: flow::Root::Binding(facts.resolved_identity(expression.span)?.clone()),
            projection: Vec::new(),
        }),
        Expr::Paren(inner) => checked_graph_place(inner, facts),
        Expr::Field(object, _) => {
            let field = facts.resolved_identity(expression.span)?;
            if field.kind == SemanticSourceTargetKind::Static {
                return Some(flow::Place {
                    root: flow::Root::Binding(field.clone()),
                    projection: Vec::new(),
                });
            }
            if field.kind != SemanticSourceTargetKind::Field {
                return None;
            }
            let mut place = checked_graph_place(object, facts)?;
            place.projection.push(flow::Projection::Field(field.clone()));
            Some(place)
        }
        _ => None,
    }
}

/// Return whether a body stores, returns or loops over a compiler-authenticated lazy result. Terminal iterator
/// expressions produce no retained dependency and must not widen ordinary bodies into the explicit ownership profile.
fn body_retains_lazy_result(body: &[Spanned<Statement>], facts: &TypeCheckInfo) -> bool {
    // Static readers are checked after all selected source callees have settled.
    if static_readers::has_static_reader(body, facts) {
        return false;
    }
    for (index, statement) in body.iter().enumerate() {
        let tail = &body[index + 1..];
        let retains = match &statement.node {
            Statement::Assignment(assignment) => {
                value_retains_lazy_result(&assignment.value, facts, false)
                    && (lazy_value_conflicts_later(&assignment.value, tail, facts) || reader_may_leave(tail, facts))
            }
            Statement::Return(Some(value)) => value_retains_lazy_result(value, facts, true),
            Statement::For(loop_) => {
                direct_loop_retains_lazy_source(&loop_.iter, &loop_.body, facts)
                    || body_retains_lazy_result(&loop_.body, facts)
            }
            Statement::If(branch) => {
                body_retains_lazy_result(&branch.then_body, facts)
                    || branch
                        .elif_branches
                        .iter()
                        .any(|(_, body)| body_retains_lazy_result(body, facts))
                    || branch
                        .else_body
                        .as_deref()
                        .is_some_and(|body| body_retains_lazy_result(body, facts))
            }
            Statement::While(loop_) => body_retains_lazy_result(&loop_.body, facts),
            Statement::Loop(loop_) => body_retains_lazy_result(&loop_.body, facts),
            Statement::Unsafe(block) => body_retains_lazy_result(&block.body, facts),
            Statement::VocabBlock(block) => body_retains_lazy_result(&block.body, facts),
            Statement::Expr(expression) => expression_block_retains_lazy_result(expression, facts),
            _ => false,
        };
        if retains {
            return true;
        }
    }
    false
}

/// Inspect expression-owned statement blocks without treating a terminal expression value as stored by itself.
fn expression_block_retains_lazy_result(expression: &Spanned<Expr>, facts: &TypeCheckInfo) -> bool {
    match &expression.node {
        Expr::Match(_, arms) => arms.iter().any(|arm| match &arm.node.body {
            crate::ast::MatchBody::Block(body) => body_retains_lazy_result(body, facts),
            crate::ast::MatchBody::Expr(_) => false,
        }),
        Expr::If(branch) => {
            body_retains_lazy_result(&branch.then_body, facts)
                || branch
                    .else_body
                    .as_deref()
                    .is_some_and(|body| body_retains_lazy_result(body, facts))
        }
        Expr::Loop(loop_) => body_retains_lazy_result(&loop_.body, facts),
        _ => false,
    }
}

/// Return whether a stored lazy value has a source that a later statement may mutate, replace, transfer or escape.
fn lazy_value_conflicts_later(value: &Spanned<Expr>, tail: &[Spanned<Statement>], facts: &TypeCheckInfo) -> bool {
    let mut sources = Vec::new();
    lazy_result_source_bindings(value, facts, &mut sources);
    sources
        .iter()
        .any(|source| body_conflicts_with_binding(tail, source, facts))
}

/// Whether a later statement returns or yields a value that carries a lazy reader: a local holding a generator or
/// iterator, alone or inside a tuple or list display. The flow then checks that the reader holds no loan of storage
/// that ends with the body (`flow::lazy_escapes`).
fn reader_may_leave(body: &[Spanned<Statement>], facts: &TypeCheckInfo) -> bool {
    body.iter().any(|statement| match &statement.node {
        Statement::Return(Some(value)) => carries_reader(value, facts),
        Statement::Expr(expression) => {
            matches!(&expression.node, Expr::Yield(Some(value)) if carries_reader(value, facts))
        }
        Statement::If(branch) => {
            reader_may_leave(&branch.then_body, facts)
                || branch
                    .elif_branches
                    .iter()
                    .any(|(_, body)| reader_may_leave(body, facts))
                || branch
                    .else_body
                    .as_deref()
                    .is_some_and(|body| reader_may_leave(body, facts))
        }
        Statement::For(loop_) => reader_may_leave(&loop_.body, facts),
        Statement::While(loop_) => reader_may_leave(&loop_.body, facts),
        Statement::Loop(loop_) => reader_may_leave(&loop_.body, facts),
        Statement::Unsafe(block) => reader_may_leave(&block.body, facts),
        Statement::VocabBlock(block) => reader_may_leave(&block.body, facts),
        _ => false,
    })
}

/// Whether a leaving value names a lazy reader local, directly or as an element of a tuple or list display.
fn carries_reader(value: &Spanned<Expr>, facts: &TypeCheckInfo) -> bool {
    if facts
        .expr_type(value.span)
        .is_some_and(|ty| source::holds_lazy_reader(ty))
    {
        return true;
    }
    match &value.node {
        Expr::Paren(inner) => carries_reader(inner, facts),
        Expr::Tuple(items) => items.iter().any(|item| carries_reader(item, facts)),
        Expr::List(entries) => entries.iter().any(|entry| match entry {
            crate::ast::ListEntry::Element(item) | crate::ast::ListEntry::Spread(item) => carries_reader(item, facts),
        }),
        Expr::Ident(_) => facts.expr_type(value.span).is_some_and(|ty| {
            ty.iterator_item_type().is_some()
                || matches!(ty, ResolvedType::Generic(name, _)
                    if collections::from_str(name) == Some(CollectionTypeId::Generator))
        }),
        _ => false,
    }
}

/// Activate direct-loop lazy flow only when the body reaches the same stored source. Iteration replacement uses the
/// same graph, while this retained-result classification preserves the distinct iterator diagnostic projection.
fn direct_loop_retains_lazy_source(iter: &Spanned<Expr>, body: &[Spanned<Statement>], facts: &TypeCheckInfo) -> bool {
    if !value_retains_lazy_result(iter, facts, false) {
        return false;
    }
    let mut sources = Vec::new();
    lazy_result_source_bindings(iter, facts, &mut sources);
    sources
        .iter()
        .any(|source| body_conflicts_with_binding(body, source, facts))
}

/// Collect checked storage bindings retained by a lazy expression, following authenticated adapters and carriers.
fn lazy_result_source_bindings(value: &Spanned<Expr>, facts: &TypeCheckInfo, bindings: &mut Vec<CanonicalSymbolId>) {
    match &value.node {
        Expr::Paren(inner) => lazy_result_source_bindings(inner, facts, bindings),
        Expr::Generator(generator) => generator.clauses.iter().for_each(|clause| {
            if let crate::ast::ComprehensionClause::For { iter, .. } = clause {
                lazy_result_source_bindings(iter, facts, bindings);
                push_place_binding(iter, facts, bindings);
            }
        }),
        Expr::MethodCall(receiver, _, _, _) => {
            if builtins::retained_iterator_method(facts, value.span).is_some() {
                lazy_result_source_bindings(receiver, facts, bindings);
                push_place_binding(receiver, facts, bindings);
            }
        }
        Expr::List(entries) => entries.iter().for_each(|entry| {
            if let crate::ast::ListEntry::Element(value) = entry {
                lazy_result_source_bindings(value, facts, bindings);
            }
        }),
        Expr::Call(..) => {
            if let Some((_variant, arguments)) = builtins::carrier_construction(facts, value) {
                arguments.iter().for_each(|argument| match argument {
                    crate::ast::CallArg::Positional(value) | crate::ast::CallArg::Named(_, value) => {
                        lazy_result_source_bindings(value, facts, bindings);
                    }
                    _ => {}
                });
            }
        }
        _ => push_place_binding(value, facts, bindings),
    }
}

/// Add one canonical place root once, preserving multiple independent sources carried by an adapter or aggregate.
fn push_place_binding(value: &Spanned<Expr>, facts: &TypeCheckInfo, bindings: &mut Vec<CanonicalSymbolId>) {
    if let Some(binding) = place_binding(value, facts)
        && !bindings.contains(&binding)
    {
        bindings.push(binding);
    }
}

/// Return the canonical root binding of a checked place without reconstructing it from source spelling.
fn place_binding(value: &Spanned<Expr>, facts: &TypeCheckInfo) -> Option<CanonicalSymbolId> {
    match &value.node {
        Expr::Ident(_) => facts.resolved_identity(value.span).cloned(),
        Expr::Paren(inner) => place_binding(inner, facts),
        Expr::Field(base, _) | Expr::Index(base, _) => place_binding(base, facts),
        _ => None,
    }
}

/// Recognize actions that can invalidate or outlive a retained source; ordinary reads do not activate full flow.
fn body_conflicts_with_binding(body: &[Spanned<Statement>], source: &CanonicalSymbolId, facts: &TypeCheckInfo) -> bool {
    if body_writes_binding(body, source, facts) {
        return true;
    }
    body.iter().any(|statement| match &statement.node {
        Statement::Assignment(assignment) => whole_binding(&assignment.value, facts).as_ref() == Some(source),
        Statement::Return(Some(value)) => whole_binding(value, facts).as_ref() == Some(source),
        Statement::FieldAssignment(assignment) => place_binding(&assignment.object, facts).as_ref() == Some(source),
        Statement::IndexAssignment(assignment) => place_binding(&assignment.object, facts).as_ref() == Some(source),
        Statement::Expr(expression) => expression_mutates_binding(expression, source, facts),
        Statement::If(branch) => {
            body_conflicts_with_binding(&branch.then_body, source, facts)
                || branch
                    .elif_branches
                    .iter()
                    .any(|(_, body)| body_conflicts_with_binding(body, source, facts))
                || branch
                    .else_body
                    .as_deref()
                    .is_some_and(|body| body_conflicts_with_binding(body, source, facts))
        }
        Statement::For(loop_) => body_conflicts_with_binding(&loop_.body, source, facts),
        Statement::While(loop_) => body_conflicts_with_binding(&loop_.body, source, facts),
        Statement::Loop(loop_) => body_conflicts_with_binding(&loop_.body, source, facts),
        Statement::Unsafe(block) => body_conflicts_with_binding(&block.body, source, facts),
        Statement::VocabBlock(block) => body_conflicts_with_binding(&block.body, source, facts),
        _ => false,
    })
}

/// Return the canonical identity of an unprojected binding value that may transfer its complete storage.
fn whole_binding(value: &Spanned<Expr>, facts: &TypeCheckInfo) -> Option<CanonicalSymbolId> {
    match &value.node {
        Expr::Ident(_) => facts.resolved_identity(value.span).cloned(),
        Expr::Paren(inner) => whole_binding(inner, facts),
        _ => None,
    }
}

/// Recognize a compiler-selected mutating builtin place method on the retained source place.
fn expression_mutates_binding(value: &Spanned<Expr>, source: &CanonicalSymbolId, facts: &TypeCheckInfo) -> bool {
    let Expr::MethodCall(receiver, _, _, _) = &value.node else {
        return false;
    };
    place_binding(receiver, facts).as_ref() == Some(source)
        && builtins::builtin_place_method_writes(facts, value.span) == Some(true)
}

/// Find replacement of the retained root in statement-owned write positions that expression traversal does not see.
fn body_writes_binding(body: &[Spanned<Statement>], source: &CanonicalSymbolId, facts: &TypeCheckInfo) -> bool {
    body.iter().any(|statement| match &statement.node {
        Statement::Assignment(assignment) => {
            facts.resolved_write_identity(assignment.name_span, &assignment.name) == Some(source)
        }
        Statement::CompoundAssignment(assignment) => {
            facts.resolved_write_identity(assignment.name_span, &assignment.name) == Some(source)
        }
        Statement::ChainedAssignment(assignment) => assignment
            .targets
            .iter()
            .zip(&assignment.target_spans)
            .any(|(name, span)| facts.resolved_write_identity(*span, name) == Some(source)),
        Statement::TupleUnpack(assignment) => assignment
            .names
            .iter()
            .zip(&assignment.name_spans)
            .any(|(name, span)| facts.resolved_write_identity(*span, name) == Some(source)),
        Statement::If(branch) => {
            body_writes_binding(&branch.then_body, source, facts)
                || branch
                    .elif_branches
                    .iter()
                    .any(|(_, body)| body_writes_binding(body, source, facts))
                || branch
                    .else_body
                    .as_deref()
                    .is_some_and(|body| body_writes_binding(body, source, facts))
        }
        Statement::For(loop_) => body_writes_binding(&loop_.body, source, facts),
        Statement::While(loop_) => body_writes_binding(&loop_.body, source, facts),
        Statement::Loop(loop_) => body_writes_binding(&loop_.body, source, facts),
        Statement::Unsafe(block) => body_writes_binding(&block.body, source, facts),
        Statement::VocabBlock(block) => body_writes_binding(&block.body, source, facts),
        _ => false,
    })
}

/// Return whether one value physically retains a lazy dependency, including nested list aggregates. An escaping
/// iterator over a transferable local or parameter owns that list through the lowering route, while a projected
/// place must retain a borrow because moving the enclosing owner would change the program's value semantics.
fn value_retains_lazy_result(value: &Spanned<Expr>, facts: &TypeCheckInfo, escaping: bool) -> bool {
    match &value.node {
        Expr::Paren(inner) => value_retains_lazy_result(inner, facts, escaping),
        Expr::Field(..) | Expr::Index(..) => facts
            .expr_type(value.span)
            .is_some_and(|ty| source::holds_lazy_reader(ty)),
        Expr::Ident(_) => {
            facts
                .expr_type(value.span)
                .is_some_and(|ty| ty.iterator_item_type().is_some())
                && facts
                    .resolved_identity(value.span)
                    .is_some_and(|identity| identity.kind == SemanticSourceTargetKind::Parameter)
        }
        Expr::Call(..) | Expr::MethodCall(..) if selected_reader_result_retains_source(value.span, facts) => true,
        Expr::Generator(generator) => generator.clauses.iter().any(|clause| {
            let crate::ast::ComprehensionClause::For { iter, .. } = clause else {
                return false;
            };
            (lazy_source_is_place(iter)
                && (!escaping || escaping_lazy_source_is_borrowed(iter, facts, false))
                && matches!(facts.expr_type(iter.span),
                Some(ResolvedType::Generic(name, _))
                    if incan_lang::lang::types::collections::from_str(name)
                        == Some(incan_lang::lang::types::collections::CollectionTypeId::List)))
                || value_retains_lazy_result(iter, facts, escaping)
        }),
        Expr::MethodCall(receiver, _, _, _) => {
            let Some(method) = builtins::retained_iterator_method(facts, value.span) else {
                return facts
                    .resolved_builtin_method_call(value.span)
                    .is_some_and(builtins::extracts_carrier_payload)
                    && facts.expr_type(value.span).is_some_and(source::holds_lazy_reader)
                    && value_retains_lazy_result(receiver, facts, escaping);
            };
            let lazy_result = facts.expr_type(value.span).is_some_and(source::holds_lazy_reader);
            lazy_result
                && ((method == incan_lang::lang::surface::iterator_methods::IteratorMethodId::Iter
                    && lazy_source_is_place(receiver)
                    && (!escaping || escaping_lazy_source_is_borrowed(receiver, facts, true)))
                    || value_retains_lazy_result(receiver, facts, escaping)
                    || (matches!(
                        method,
                        incan_lang::lang::surface::iterator_methods::IteratorMethodId::Zip
                            | incan_lang::lang::surface::iterator_methods::IteratorMethodId::Chain
                    ) && match &value.node {
                        Expr::MethodCall(_, _, _, arguments) => arguments.iter().any(|argument| match argument {
                            crate::ast::CallArg::Positional(value) | crate::ast::CallArg::Named(_, value) => {
                                lazy_source_is_place(value) || value_retains_lazy_result(value, facts, escaping)
                            }
                            _ => false,
                        }),
                        _ => false,
                    }))
        }
        Expr::Tuple(items) => items
            .iter()
            .any(|value| value_retains_lazy_result(value, facts, escaping)),
        Expr::List(entries) => entries.iter().any(|entry| match entry {
            crate::ast::ListEntry::Element(value) => value_retains_lazy_result(value, facts, escaping),
            crate::ast::ListEntry::Spread(_) => false,
        }),
        Expr::Call(_, _, arguments)
            if facts.resolved_builtin_call(value.span) == Some(incan_lang::lang::builtins::BuiltinFnId::Zip) =>
        {
            arguments.iter().any(|argument| match argument {
                crate::ast::CallArg::Positional(value) | crate::ast::CallArg::Named(_, value) => {
                    lazy_source_is_place(value) || value_retains_lazy_result(value, facts, escaping)
                }
                _ => false,
            })
        }
        Expr::Call(_, _, arguments) if facts.constructor_field_binding(value.span).is_some() => {
            arguments.iter().any(|argument| match argument {
                crate::ast::CallArg::Positional(value) | crate::ast::CallArg::Named(_, value) => {
                    value_retains_lazy_result(value, facts, escaping)
                }
                _ => false,
            })
        }
        Expr::Call(..) => builtins::carrier_construction(facts, value).is_some_and(|(_, arguments)| {
            arguments.iter().any(|argument| match argument {
                crate::ast::CallArg::Positional(value) | crate::ast::CallArg::Named(_, value) => {
                    value_retains_lazy_result(value, facts, escaping)
                }
                _ => false,
            })
        }),
        _ => false,
    }
}

/// A selected reader-producing call retains its published source or its unique generic source slot.
fn selected_reader_result_retains_source(span: Span, facts: &TypeCheckInfo) -> bool {
    facts.expr_type(span).is_some_and(source::holds_lazy_reader)
        && facts.protocols.explicit_input_calls.get(&span).is_some_and(|call| {
            call.generic_result_source.is_some()
                || facts
                    .declarations
                    .ownership_contracts
                    .get(&call.callee)
                    .is_some_and(|contract| contract.result_source.is_some())
        })
}

/// Return whether an escaping lazy source needs a retained-source proof: a projection or a parameter that may
/// borrow its caller's storage. Only the graph's explicit owned-input permission can transfer parameter storage.
fn escaping_lazy_source_is_borrowed(value: &Spanned<Expr>, facts: &TypeCheckInfo, parameter_lends: bool) -> bool {
    match &value.node {
        Expr::Paren(inner) => escaping_lazy_source_is_borrowed(inner, facts, parameter_lends),
        Expr::Ident(_) => {
            parameter_lends
                && facts
                    .resolved_identity(value.span)
                    .is_some_and(|identity| identity.kind == SemanticSourceTargetKind::Parameter)
        }
        Expr::Field(..) | Expr::Index(..) => true,
        _ => false,
    }
}

/// Return whether a lazy source is existing storage rather than a fresh call or aggregate result.
fn lazy_source_is_place(value: &Spanned<Expr>) -> bool {
    match &value.node {
        Expr::Ident(_) | Expr::SelfExpr => true,
        Expr::Paren(inner) => lazy_source_is_place(inner),
        Expr::Field(base, _) | Expr::Index(base, _) => lazy_source_is_place(base),
        _ => false,
    }
}

#[cfg(test)]
pub(in crate::typechecker) mod tests;
