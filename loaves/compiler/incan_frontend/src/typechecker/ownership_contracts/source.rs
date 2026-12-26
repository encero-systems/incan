//! Source control-flow projection for explicit inputs and selected calls. Unsupported expressions refuse this
//! profile; an empty graph is never substituted for missing call, capture, suspension or returned-dependency facts.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use super::TypeChecker;
use super::flow::{
    Access, Event, Graph, Loan, LoanId, LoanKind, Node, OperandDependency, OperationInputs, OwnedInitialization,
    Permission, Place, Projection, Root,
};
use crate::ast::{
    AssignmentStmt, BinaryOp, BindingKind, CallArg, CompoundAssignmentStmt, Condition, Expr, FieldAssignmentStmt,
    ForStmt, FunctionDecl, IfStmt, IndexAssignmentStmt, MethodDecl, Param, Receiver, Span, Spanned, Statement,
    SurfaceExpr, Type,
};
use crate::ownership_metadata::SourceSlot;
use crate::symbols::{ResolvedType, SymbolKind};
use crate::typechecker::type_info::CheckedCallTarget;
use incan_lang::lang::types::collections::{self, CollectionTypeId};
use incan_lang::lang::types::ownership::OwnershipMode;
use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind};

mod builder_places;
mod builder_statements;
pub(super) mod call_results;
pub(super) mod calls;
mod closures;
mod comprehensions;
mod dictionaries;
mod held_values;
mod matches;
mod observers;
mod operations;
mod retained_results;
mod returned_payloads;
mod static_readers;
mod stores;
pub(super) use static_readers::build_static_reader_graph;
mod value_uses;
mod values;

/// Source-analysis refusal for a borrowed place passed into a plain owned nominal field. The caller turns this typed
/// boundary into the targeted public diagnostic instead of exposing a generic graph-admission failure.
pub(super) const BORROWED_VALUE_IN_OWNED_FIELD: &str = "a plain owned field cannot store an exclusive borrow itself";

/// A source shape whose access behavior has not been projected. The anchor is the unsupported operation itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::typechecker) struct Unavailable {
    pub span: Span,
    pub reason: String,
}

/// The source callable whose already prepared declaration facts govern this body. Methods retain a distinct
/// receiver declaration; neither a synthetic function nor a name-based signature lookup replaces that identity.
#[derive(Clone, Copy)]
pub(in crate::typechecker) enum CallableSource<'a> {
    Function(&'a FunctionDecl),
    Method(&'a MethodDecl),
}

impl<'a> CallableSource<'a> {
    /// Source declaration spelling; the canonical owner identity, not this name, selects the callable.
    pub(in crate::typechecker) fn name(self) -> &'a str {
        match self {
            Self::Function(function) => &function.name,
            Self::Method(method) => &method.name,
        }
    }

    /// Declared source parameters in slot order, excluding a method's receiver.
    pub(in crate::typechecker) fn params(self) -> &'a [Spanned<Param>] {
        match self {
            Self::Function(function) => &function.params,
            Self::Method(method) => &method.params,
        }
    }

    /// Statements of the body; an abstract method has none.
    pub(in crate::typechecker) fn body(self) -> &'a [Spanned<Statement>] {
        match self {
            Self::Function(function) => &function.body,
            Self::Method(method) => method.body.as_deref().unwrap_or_default(),
        }
    }

    /// The declared result type as written.
    pub(in crate::typechecker) fn return_type(self) -> &'a Spanned<Type> {
        match self {
            Self::Function(function) => &function.return_type,
            Self::Method(method) => &method.return_type,
        }
    }

    /// A method's receiver binding token with its mode; functions have no receiver.
    pub(in crate::typechecker) fn receiver(self) -> Option<(&'a Spanned<crate::ast::Ident>, Receiver)> {
        match self {
            Self::Function(_) => None,
            Self::Method(method) => method.receiver_binding.as_ref().zip(method.receiver),
        }
    }
}

/// One enclosing loop owns its back-edge and the paths that leave it; nested loops cannot steal each other's exits.
struct LoopEdges {
    header: usize,
    breaks: Vec<usize>,
}

/// A local reference names its source place and access route; it never becomes a second owned storage root.
#[derive(Debug, Clone)]
struct Path {
    place: Place,
    through: Option<LoanId>,
}

/// A selected callee's returned view: its access, source slot, stored-field path and optional carrier position.
pub(super) struct ViewRelation {
    exclusive: bool,
    slot: SourceSlot,
    fields: Vec<CanonicalSymbolId>,
    pub(super) component: Vec<usize>,
    pub(super) carried: Option<usize>,
}

/// Where a place view comes from: a call returning a view, or `?` on a local still holding a carried call.
pub(super) enum ViewSource {
    Call(ViewRelation),
    Carrier(CanonicalSymbolId),
}

/// Invocation-local projection state, borrowing immutable checked identities and types rather than resolving names.
struct Builder<'a> {
    checker: &'a TypeChecker,
    /// Ephemeral checked static effects for the static-reader conflict pass only.
    static_effects: Option<&'a super::static_readers::CallEffects>,
    /// Possible deferred work indexed by the retained environment's creation position.
    static_deferred: Option<&'a super::static_readers::CallEffects>,
    /// Lockable statics reached at each call and in each lazy expression's deferred work.
    static_touches: Option<&'a super::static_reader_locks::StaticTouches>,
    /// Local Callable invocations whose lexical effects were applied before their captured sources are read.
    static_lexical_calls: BTreeSet<Span>,
    /// Full source-time nominal scope retained for exact comparison while the current checked body is active.
    nominal_scope: Arc<incan_semantics_core::body_ir::IdentityScope>,
    owner: CanonicalSymbolId,
    /// Whether an ordinary iteration-only profile may evaluate fresh aggregate list elements. Explicit ownership
    /// profiles keep their established refusal until retained aggregate storage has a complete transfer proof.
    allow_fresh_aggregate_elements: bool,
    /// Ordinary aliases use source access independently of the executable input ABI.
    prospective: bool,
    graph: Graph,
    locals: BTreeMap<CanonicalSymbolId, Permission>,
    aliases: BTreeMap<CanonicalSymbolId, Path>,
    /// Ordinary match bindings whose only loan keeps the selected storage readable during evaluation.
    pattern_read_dependencies: BTreeSet<CanonicalSymbolId>,
    /// Locals bound to a call that carries a view, not yet consumed. Each aliases the view's place under the call's
    /// result loan, which it holds until a `match` or `?` takes the view out; any other use of it is refused.
    carriers: BTreeMap<CanonicalSymbolId, matches::BoundCarrier>,
    /// Locals a `match` or `?` already took a carried view out of; any later use of them is refused.
    taken_carriers: BTreeSet<CanonicalSymbolId>,
    /// Locals bound to a closure, with every place and loan the closure holds. Retained capture loans permit a call
    /// or a loan to a parameter whose body only calls it.
    closures: BTreeMap<CanonicalSymbolId, closures::BoundClosure>,
    /// Calls an `await` suspends on directly. A call to an async callable anywhere else would leave a future holding
    /// its loans, which is not modeled.
    awaited: BTreeSet<Span>,
    /// Canonical locals introduced by the active loop headers; every poll produces fresh owned storage.
    fresh_loop_locals: BTreeSet<CanonicalSymbolId>,
    /// Unannotated locals whose initializer was classified as an independent materialization.
    independent_locals: BTreeSet<CanonicalSymbolId>,
    /// Selected dependency-free call results active only while their classified value is evaluated.
    independent_call_results: BTreeSet<Span>,
    constrained: BTreeSet<Root>,
    /// Parameter roots constrained by their authored input mode before body moves add transient constraints.
    declared_constrained_inputs: BTreeSet<Root>,
    borrowed_inputs: BTreeSet<Root>,
    loops: Vec<LoopEdges>,
    /// The declared source dependency of a top-level owned result. The result remains value storage rather than a
    /// source alias, but it must carry a checked loan of this place.
    owned_source: Option<Place>,
    /// The declared returned view: whether it is exclusive, and the exact source place every return borrows.
    view: Option<(bool, Place)>,
    /// The `Result` or `Option` payload or the tuple element carrying the returned view, or `None` for a view returned
    /// whole.
    view_carried: Option<usize>,
    /// Complete result type path to the declared view; nonempty with no builtin carried payload denotes an aggregate.
    view_component: Vec<usize>,
    /// Whether the declared result is a tuple, so `view_carried` names one of its elements.
    view_in_tuple: bool,
    /// Checked physical carrier type when the declared result returns a native projection of its source.
    returned_payload_type: Option<ResolvedType>,
    /// Returns that do not borrow the declared view source. These are program errors, reported by the caller.
    view_errors: Vec<crate::diagnostics::CompileError>,
    /// Alias arguments whose overlap must be decided after callable ABI settlement.
    call_alias_overlaps: Vec<(Span, Vec<super::CallInputOverlap>)>,
}

/// Source diagnostics and selected call overlaps produced while building an ownership graph.
#[derive(Default)]
pub(super) struct GraphReports {
    pub(super) view_errors: Vec<crate::diagnostics::CompileError>,
    pub(super) call_alias_overlaps: Vec<(Span, Vec<super::CallInputOverlap>)>,
}

/// Project a checked callable body against its declaration and local contracts. Calls without selected access
/// facts, escaping dependencies and other incomplete shapes remain explicit unavailable results. The caller supplies
/// its checked owner directly; span-keyed inventories shared by multiple modules cannot select another owner.
pub(super) fn build(
    checker: &TypeChecker,
    callable: CallableSource<'_>,
    span: Span,
    identity: &CanonicalSymbolId,
) -> Result<Graph, Unavailable> {
    build_reporting_views(checker, callable, span, identity, false, false).0
}

/// Build the body's graph and also return the diagnostics for returns that do not borrow the declared view.
pub(super) fn build_reporting_views(
    checker: &TypeChecker,
    callable: CallableSource<'_>,
    span: Span,
    identity: &CanonicalSymbolId,
    allow_fresh_aggregate_elements: bool,
    ordinary_places: bool,
) -> (Result<Graph, Unavailable>, GraphReports) {
    let mut reports = GraphReports::default();
    let graph = build_graph(
        checker,
        callable,
        span,
        identity,
        allow_fresh_aggregate_elements,
        ordinary_places,
        &mut reports,
    );
    (graph, reports)
}

/// Project a computed property's checked statements under its implicit read-only receiver. Properties use the
/// same CFG and access rules as other bodies, with their own declaration identity.
pub(super) fn build_property(
    checker: &TypeChecker,
    body: &[Spanned<Statement>],
    span: Span,
    reports: &mut GraphReports,
) -> Result<Graph, Unavailable> {
    let owner = checker
        .type_info
        .declarations
        .body_ir_property_bindings
        .get(&span)
        .and_then(|property| property.callable.identity.as_ref())
        .ok_or_else(|| Unavailable {
            span,
            reason: "property lacks its checked owner".into(),
        })?;
    let mut builder = Builder::new(checker, owner, false, span, true);
    let receiver = Spanned::new("self".to_string(), span);
    builder.receiver_root(Some((&receiver, Receiver::Immutable)))?;
    let result = builder.block(body, vec![0]);
    reports.call_alias_overlaps = builder.call_alias_overlaps;
    result?;
    Ok(builder.graph)
}

/// Project one callable into its ownership graph while retaining returned-view diagnostics separately from structural
/// unavailability. Async callables use the same source relation: suspension changes the physical carrier, not which
/// declared input place the result views.
fn build_graph(
    checker: &TypeChecker,
    callable: CallableSource<'_>,
    span: Span,
    identity: &CanonicalSymbolId,
    allow_fresh_aggregate_elements: bool,
    ordinary_places: bool,
    reports: &mut GraphReports,
) -> Result<Graph, Unavailable> {
    let (parameters, body, receiver, name, kind) = match callable {
        CallableSource::Function(function) => (
            &function.params,
            &function.body,
            None,
            &function.name,
            SemanticSourceTargetKind::Function,
        ),
        CallableSource::Method(method) => (
            &method.params,
            method.body.as_ref().ok_or(Unavailable {
                span,
                reason: "abstract method has no body".into(),
            })?,
            method.receiver_binding.as_ref().zip(method.receiver),
            &method.name,
            SemanticSourceTargetKind::Method,
        ),
    };
    if identity.declaration_span != span || identity.declaration_name != *name || identity.kind != kind {
        return Err(Unavailable {
            span,
            reason: "checked owner does not match the callable declaration".into(),
        });
    }
    let contract = checker.type_info.declarations.ownership_contracts.get(identity);
    // A direct returned view is checked below; aggregate dependencies and nested modes stay unavailable.
    let view = crate::ownership_metadata::returned_view(contract).map_err(|reason| Unavailable {
        span,
        reason: reason.into(),
    })?;
    let owned_source = crate::ownership_metadata::owned_result_source(contract)
        .map_err(|reason| Unavailable {
            span,
            reason: reason.into(),
        })?
        .map(|(_, source)| source.clone());
    if contract.is_some_and(|contract| {
        contract.modes.iter().any(|mode| {
            mode.component.parameter.is_some()
                && (!mode.component.children.is_empty() || mode.mode == OwnershipMode::Reference)
        })
    }) {
        return Err(Unavailable {
            span,
            reason: "escaping or nested ownership contract".into(),
        });
    }
    let mut builder = Builder::new(checker, identity, allow_fresh_aggregate_elements, span, ordinary_places);
    builder.inputs(parameters, identity)?;
    if crate::closure_body::is_closure(identity) {
        builder.captured_inputs(span);
    }
    let receiver_root = builder.receiver_root(receiver)?;
    if let Some(view) = view {
        let root = builder.declared_source_root(
            &view.source.slot,
            parameters,
            receiver_root.as_ref(),
            span,
            "returned view",
        )?;
        let place = Place {
            root: Root::Binding(root),
            projection: view.source.fields.iter().cloned().map(Projection::Field).collect(),
        };
        builder.view = Some((view.access == incan_semantics_core::IncanInputAccess::Exclusive, place));
        builder.view_carried = view.carried;
        builder.view_component = view.component.to_vec();
        builder.view_in_tuple = super::super::written_tuple_elements(&callable.return_type().node).is_some();
        builder.returned_payload_type = builder.declared_payload_type(span, kind, contract, &view);
    }
    if let Some(source) = owned_source {
        let root = builder.declared_source_root(
            &source.slot,
            parameters,
            receiver_root.as_ref(),
            span,
            "owned result dependency",
        )?;
        builder.owned_source = Some(Place {
            root: Root::Binding(root),
            projection: source.fields.iter().cloned().map(Projection::Field).collect(),
        });
    }
    let result = builder.block(body, vec![0]);
    reports.view_errors = builder.view_errors;
    reports.call_alias_overlaps = builder.call_alias_overlaps;
    result?;
    Ok(builder.graph)
}

/// Every checked local of the checker's symbol table with the permission its declaration grants: a mutable local is
/// exclusive and writable, and every local may transfer its value.
fn checked_local_permissions(checker: &TypeChecker) -> BTreeMap<CanonicalSymbolId, Permission> {
    checker
        .symbols
        .all_symbols()
        .iter()
        .enumerate()
        .filter_map(|(index, symbol)| {
            let identity = checker.symbols.identity_of(index)?;
            let SymbolKind::Variable(variable) = &symbol.kind else {
                return None;
            };
            (identity.kind == SemanticSourceTargetKind::Local).then(|| {
                (
                    identity.clone(),
                    Permission {
                        exclusive: variable.is_mutable,
                        writable: variable.is_mutable,
                        transferable: true,
                        caller_visible: false,
                    },
                )
            })
        })
        .collect()
}

/// An ownership graph for `owner` with no recorded facts and one empty entry node at the callable's span.
fn empty_graph(owner: &CanonicalSymbolId, span: Span) -> Graph {
    Graph {
        owner: owner.clone(),
        permissions: BTreeMap::new(),
        loans: Vec::new(),
        direct_iteration_loans: BTreeSet::new(),
        item_taking_loops: BTreeMap::new(),
        taking_moves: BTreeMap::new(),
        dictionary_lookups: BTreeMap::new(),
        local_loans: BTreeMap::new(),
        ordinary_place_aliases: false,
        pending_alias_accesses: Vec::new(),
        place_binding_read_only_indices: BTreeMap::new(),
        prospective_store_reads: BTreeSet::new(),
        builtin_store_reads: BTreeSet::new(),
        copyable_moves: BTreeSet::new(),
        copy_holder_loans: BTreeSet::new(),
        pattern_reads: BTreeMap::new(),
        dependent_locals: BTreeMap::new(),
        held: BTreeMap::new(),
        lazy_escapes: Vec::new(),
        dependent_values: BTreeSet::new(),
        owned_locals: BTreeMap::new(),
        value_uses: BTreeMap::new(),
        invocations: BTreeMap::new(),
        operations: BTreeMap::new(),
        closures: BTreeMap::new(),
        mutation: super::flow::MutationBody::default(),
        nodes: vec![Node {
            event: Event::Nothing,
            successors: Vec::new(),
            span,
        }],
        entry: 0,
    }
}

impl<'a> Builder<'a> {
    /// A builder for one callable owned by `identity`, starting from its empty graph and the checker's local
    /// permissions. Inputs, the receiver and any declared result source are added by the caller.
    fn new(
        checker: &'a TypeChecker,
        identity: &CanonicalSymbolId,
        allow_fresh_aggregate_elements: bool,
        span: Span,
        prospective: bool,
    ) -> Self {
        Builder {
            checker,
            static_effects: None,
            static_deferred: None,
            static_touches: None,
            static_lexical_calls: BTreeSet::new(),
            nominal_scope: checker.checked_nominal_type_identities(),
            owner: identity.clone(),
            allow_fresh_aggregate_elements,
            prospective,
            locals: checked_local_permissions(checker),
            graph: empty_graph(identity, span),
            constrained: BTreeSet::new(),
            declared_constrained_inputs: BTreeSet::new(),
            borrowed_inputs: BTreeSet::new(),
            aliases: BTreeMap::new(),
            pattern_read_dependencies: BTreeSet::new(),
            carriers: BTreeMap::new(),
            taken_carriers: BTreeSet::new(),
            closures: BTreeMap::new(),
            awaited: BTreeSet::new(),
            fresh_loop_locals: BTreeSet::new(),
            independent_locals: BTreeSet::new(),
            independent_call_results: BTreeSet::new(),
            loops: Vec::new(),
            owned_source: None,
            view: None,
            view_carried: None,
            view_component: Vec::new(),
            view_in_tuple: false,
            returned_payload_type: None,
            view_errors: Vec::new(),
            call_alias_overlaps: Vec::new(),
        }
    }

    /// Bind a method's receiver and grant it the permission its declared receiver mode allows. A receiver never
    /// transfers its value out of the body. Returns `None` for a function.
    fn receiver_root(
        &mut self,
        receiver: Option<(&Spanned<String>, Receiver)>,
    ) -> Result<Option<CanonicalSymbolId>, Unavailable> {
        let Some((binding, receiver)) = receiver else {
            return Ok(None);
        };
        let root = self.binding_root(&binding.node, binding.span, SemanticSourceTargetKind::Receiver)?;
        let writable = receiver == Receiver::Mutable;
        self.graph.permissions.insert(
            Root::Binding(root.clone()),
            Permission {
                exclusive: writable,
                writable,
                transferable: false,
                caller_visible: writable,
            },
        );
        Ok(Some(root))
    }

    /// The bound root of the receiver or parameter a declared result source names. `subject` names the declaration
    /// in the refusal when that slot is absent.
    fn declared_source_root(
        &self,
        slot: &SourceSlot,
        parameters: &[Spanned<Param>],
        receiver_root: Option<&CanonicalSymbolId>,
        span: Span,
        subject: &str,
    ) -> Result<CanonicalSymbolId, Unavailable> {
        match slot {
            SourceSlot::Receiver => receiver_root.cloned().ok_or_else(|| Unavailable {
                span,
                reason: format!("{subject} names an absent receiver"),
            }),
            SourceSlot::Parameter(slot) => {
                let parameter = parameters.get(*slot).ok_or_else(|| Unavailable {
                    span,
                    reason: format!("{subject} names an absent parameter"),
                })?;
                self.binding_root(
                    &parameter.node.name,
                    parameter.span,
                    SemanticSourceTargetKind::Parameter,
                )
            }
        }
    }
}

impl<'a> Builder<'a> {
    /// A source access supported by the ordinary place graph may still lack an explicit input proof.
    pub(super) fn require_source_profile(&self, stop: Unavailable) -> Result<(), Unavailable> {
        if self.prospective { Ok(()) } else { Err(stop) }
    }

    /// Evaluate an expression in source order. A checked Copy read is not a transfer; ordinary unconstrained values
    /// keep the transfer requirements of their storage boundary.
    fn expression(
        &mut self,
        expression: &Spanned<Expr>,
        incoming: Vec<usize>,
        consume: bool,
    ) -> Result<Vec<usize>, Unavailable> {
        let incoming = self.expression_value(expression, incoming, consume)?;
        Ok(if self.retains_lazy_value(expression) {
            incoming
        } else {
            self.static_call_effects(expression.span, incoming)
        })
    }

    /// Project the expression before its invocation effects, preserving argument evaluation order.
    fn expression_value(
        &mut self,
        expression: &Spanned<Expr>,
        incoming: Vec<usize>,
        consume: bool,
    ) -> Result<Vec<usize>, Unavailable> {
        if self.bound_method_value(expression) {
            return self.independent_closure_value(expression, incoming);
        }
        if let Some(result) = self.retained_result(expression, incoming.clone(), false)? {
            return Ok(result.incoming);
        }
        if let Some(plan) = self.fresh_newtype_slot(expression) {
            return self.apply_value_use(expression, plan, incoming);
        }
        if self.checker.type_info.immutable_ownership_value(expression) {
            return Ok(incoming);
        }
        self.require_operator_call_access(expression)?;
        if let Expr::Index(base, index) = &expression.node
            && self
                .checker
                .type_info
                .selected_index_input_call(expression.span)
                .is_some()
        {
            return self.apply_selected_call(Some(base), &[], Some(index), expression.span, incoming);
        }
        if let Some(projection) = call_results::call_result_projection(&self.checker.type_info, expression) {
            return self
                .read_call_result_projection(expression, projection, incoming)
                .map(|result| result.incoming);
        }
        if let Some(outgoing) = self.projected_view_access(expression, &incoming, consume)? {
            return Ok(outgoing);
        }
        match &expression.node {
            Expr::Ident(_) | Expr::SelfExpr | Expr::Field(_, _) | Expr::Index(_, _) => {
                self.place_expression(expression, incoming, consume)
            }
            Expr::Literal(_) => Ok(incoming),
            Expr::List(entries)
                if !consume
                    || !entries.iter().any(|entry| match entry {
                        crate::ast::ListEntry::Element(value) | crate::ast::ListEntry::Spread(value) => {
                            self.is_loop_item_value(value)
                        }
                    }) =>
            {
                self.scalar_list(entries, expression.span, incoming)
            }
            Expr::FString(parts) => self.formatted_text(parts, expression.span, incoming),
            Expr::Call(..) | Expr::MethodCall(..) | Expr::Try(..) => self.invocation_expression(expression, incoming),
            Expr::Paren(inner) | Expr::Unary(_, inner) => self.expression(inner, incoming, consume),
            Expr::Binary(left, operation, right) => {
                self.binary_expression(expression, left, operation, right, incoming)
            }
            Expr::Slice(base, slice) => self.builtin_slice(base, slice, expression.span, incoming),
            Expr::ListComp(comprehension) => self.list_comprehension(comprehension, expression.span, incoming),
            Expr::DictComp(comprehension) => self.dict_comprehension(comprehension, expression.span, incoming),
            Expr::Match(scrutinee, arms) if let Some(result) = self.checked_independent_result(expression.span) => {
                if !self.prospective {
                    self.require_source_profile(Unavailable {
                        span: expression.span,
                        reason: "expression needs checked call or dependency access facts".into(),
                    })?;
                }
                self.match_statement(scrutinee, arms, matches::MatchUse::Store(result), incoming)
            }
            Expr::Loop(loop_)
                if self
                    .checked_independent_result(expression.span)
                    .is_some_and(|ty| self.copy_value(ty)) =>
            {
                if !self.prospective {
                    self.require_source_profile(Unavailable {
                        span: expression.span,
                        reason: "expression needs checked call or dependency access facts".into(),
                    })?;
                }
                self.loop_block(&loop_.body, expression.span, incoming)
            }
            Expr::Dict(entries) if self.prospective && entries.is_empty() => Ok(incoming),
            Expr::Set(entries) if self.prospective && entries.is_empty() => Ok(incoming),
            Expr::Surface(surface) if super::builtins::awaited(surface).is_some() => {
                self.awaited_expression(expression, surface, incoming)
            }
            Expr::Yield(Some(value)) if self.is_loop_item_value(value) => self.expression(value, incoming, true),
            Expr::Yield(Some(value)) if !self.leaving_holders(value).is_empty() => {
                self.leaving_value(value, incoming, true)
            }
            Expr::Yield(None) => Ok(incoming),
            Expr::Tuple(items) | Expr::Set(items) if items.iter().any(|item| self.is_loop_item_value(item)) => {
                self.consumed_values(items, incoming)
            }
            Expr::Tuple(items) => self.tuple_construction(items, expression.span, incoming),
            Expr::List(entries) => self.consumed_list(entries, incoming),
            Expr::Dict(entries)
                if self.checker.native_borrow_pass
                    || entries.iter().any(|entry| match entry {
                        crate::ast::DictEntry::Pair(_, value) | crate::ast::DictEntry::Spread(value) => {
                            self.is_loop_item_value(value)
                        }
                    }) =>
            {
                self.evaluate_dict_entries(entries, incoming, !self.checker.native_borrow_pass)
            }
            Expr::Dict(_) | Expr::Set(_) => self.aggregate_storage(expression, incoming),
            Expr::Closure(..) if self.prospective => self.independent_closure_value(expression, incoming),
            Expr::Closure(..) => Err(Unavailable {
                span: expression.span,
                reason: "a closure needs a local binding before it is called".into(),
            }),
            _ => Err(Unavailable {
                span: expression.span,
                reason: "expression needs checked call or dependency access facts".into(),
            }),
        }
    }

    /// Evaluate a selected invocation or its carrier extraction while enforcing the positions that may keep a loan.
    fn invocation_expression(
        &mut self,
        expression: &Spanned<Expr>,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        match &expression.node {
            // A returned view, including one `?` takes out of its carrier, is a place, not a value: it may be bound,
            // used as a receiver or returned as a view.
            Expr::Call(..) | Expr::MethodCall(..) | Expr::Try(..) if self.view_source(expression)?.is_some() => {
                Err(Unavailable {
                    span: expression.span,
                    reason: "a returned view needs a local binding, a receiver or a returned view position".into(),
                })
            }
            // A carried view stays in its carrier until `?` or a match takes it out; the carrier holds a loan.
            Expr::Call(..) | Expr::MethodCall(..)
                if self
                    .call_relation(expression)?
                    .is_some_and(|relation| relation.carried.is_some()) =>
            {
                Err(Unavailable {
                    span: expression.span,
                    reason: "a carried view needs `?`, a match, unpacking or a returned carried view position".into(),
                })
            }
            Expr::Call(callee, _, arguments) => match self.checker.type_info.checked_call_target(callee) {
                CheckedCallTarget::Direct(callee) | CheckedCallTarget::Indexed(callee) => {
                    self.call(callee, arguments, expression.span, incoming)
                }
                CheckedCallTarget::Method(receiver, method) => {
                    self.method_call_expression(expression, receiver, method, arguments, incoming)
                }
            },
            Expr::MethodCall(receiver, method, _, arguments) => {
                self.method_call_expression(expression, receiver, method, arguments, incoming)
            }
            // `?` consumes its carrier and continues with the success payload; the error path leaves the body as a
            // `return` does, carrying only the carrier's own error value. Only a body without a returned view, or one
            // whose view is carried in the success payload, has that exit; an error that carries the view must be the
            // declared source's.
            Expr::Try(inner)
                if self.view.is_none() || self.view_carried == Some(0) || self.returned_payload_type.is_some() =>
            {
                if let Some((outgoing, _)) = self.try_payload_reference(expression, &incoming)? {
                    return Ok(outgoing);
                }
                self.expression(inner, incoming, true)
            }
            Expr::Try(_) if self.view_carried == Some(1) => Err(error_view_try(expression.span)),
            _ => Err(Unavailable {
                span: expression.span,
                reason: "expression needs checked call or dependency access facts".into(),
            }),
        }
    }

    /// Require a checked result type without a lifetime dependency before projecting a control-flow expression.
    fn checked_independent_result(&self, span: Span) -> Option<&'a ResolvedType> {
        self.checker
            .type_info
            .expr_type(span)
            .filter(|ty| !self.checker.type_holds_borrow(ty) && !self.checker.type_holds_native_loan(ty))
    }

    /// Require checked callable access before projecting an overloaded operator. New comparison shapes extend the
    /// place-binding diagnostics using the selected call, independently of admission to the executable proof.
    fn require_operator_call_access(&mut self, expression: &Spanned<Expr>) -> Result<(), Unavailable> {
        if self
            .checker
            .type_info
            .calls
            .resolved_operator_calls
            .contains_key(&expression.span)
            && self
                .checker
                .type_info
                .held_function_call_target(expression.span)
                .is_none()
            && !self.selected_callable_bound_input(expression.span)
            && self
                .checker
                .type_info
                .selected_equality_input_call(expression.span)
                .is_none()
            && self
                .checker
                .type_info
                .selected_length_input_call(expression.span)
                .is_none()
            && self
                .checker
                .type_info
                .selected_index_input_call(expression.span)
                .is_none()
        {
            let stop = Unavailable {
                span: expression.span,
                reason: "operator needs selected callable access facts".into(),
            };
            if matches!(expression.node, Expr::Binary(..))
                && self
                    .checker
                    .type_info
                    .selected_comparison_input_call(expression.span)
                    .is_some()
            {
                if self.prospective {
                    return Ok(());
                }
                return self.require_source_profile(stop);
            }
            return Err(stop);
        }
        Ok(())
    }

    /// Access a field or index that the checker projected through a view: a consumed non-Copy value moves out of the
    /// viewed place, anything else reads it. Returns `None` when the expression is not a projected view place, leaving
    /// `incoming` for the ordinary place access.
    fn projected_view_access(
        &mut self,
        expression: &Spanned<Expr>,
        incoming: &[usize],
        consume: bool,
    ) -> Result<Option<Vec<usize>>, Unavailable> {
        if !matches!(expression.node, Expr::Field(_, _) | Expr::Index(_, _)) {
            return Ok(None);
        }
        let Some((incoming, path)) = self.projected_view_place(expression, incoming.to_vec())? else {
            return Ok(None);
        };
        let ty = self.checker.type_info.expr_type(expression.span).ok_or(Unavailable {
            span: expression.span,
            reason: "missing checked projected-view type".into(),
        })?;
        let access = if consume && !self.copy_value(ty) {
            Access::Move
        } else {
            Access::Read
        };
        Ok(Some(self.event(
            incoming,
            Event::Access {
                place: path.place,
                access,
                through: path.through,
            },
            expression.span,
        )))
    }

    /// Access a stored place. A local that depends on retained loans reads each loan's source first; a consumed
    /// non-Copy value moves out only when it is reached through a loan or its root is ownership-constrained.
    /// Ordinary source analysis observes a cloneable value as a read even when the executable plan can take it.
    fn place_expression(
        &mut self,
        expression: &Spanned<Expr>,
        incoming: Vec<usize>,
        consume: bool,
    ) -> Result<Vec<usize>, Unavailable> {
        let Some(place) = self.optional_place(expression)? else {
            return self
                .read_computed_projection(expression, incoming)?
                .map(|result| result.incoming)
                .ok_or(Unavailable {
                    span: expression.span,
                    reason: "computed value needs checked projection access".into(),
                });
        };
        let ty = self.checker.type_info.expr_type(expression.span).ok_or(Unavailable {
            span: expression.span,
            reason: "missing checked access type".into(),
        })?;
        let access = if consume
            && (place.through.is_some() || self.constrained.contains(&place.place.root))
            && !self.copy_value(ty)
            && !(self.prospective && self.source_can_copy(ty))
        {
            Access::Move
        } else {
            Access::Read
        };
        self.access_place_expression(expression, place, incoming, access)
    }

    /// Evaluate the checked path and the loans its value retains before emitting the selected access.
    fn access_place_expression(
        &mut self,
        expression: &Spanned<Expr>,
        place: Path,
        incoming: Vec<usize>,
        access: Access,
    ) -> Result<Vec<usize>, Unavailable> {
        let mut incoming = self.evaluate_place(expression, incoming)?;
        if let Root::Binding(root) = &place.place.root
            && let Some(loans) = self.graph.dependent_locals.get(root).cloned()
        {
            for id in loans {
                let loan = self.graph.loans.get(id.0).ok_or(Unavailable {
                    span: expression.span,
                    reason: "dependent value has no retained source loan".into(),
                })?;
                incoming = self.event(
                    incoming,
                    Event::Access {
                        place: loan.source.clone(),
                        access: Access::Read,
                        through: Some(id),
                    },
                    expression.span,
                );
            }
        }
        Ok(self.event(
            incoming,
            Event::Access {
                place: place.place,
                access,
                through: place.through,
            },
            expression.span,
        ))
    }

    /// Evaluate a method call using its selected variant, builtin access, or callable access. A byte slice view
    /// reads the receiver's storage, and the enclosing expression can retain that same place.
    fn method_call_expression(
        &mut self,
        expression: &Spanned<Expr>,
        receiver: &Spanned<Expr>,
        method: &str,
        arguments: &[CallArg],
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        if self
            .checker
            .type_info
            .expressions
            .signature_reflections
            .contains_key(&expression.span)
        {
            return Ok(incoming);
        }
        if self
            .checker
            .type_info
            .resolved_builtin_method_call(expression.span)
            .is_none()
        {
            for argument in arguments {
                if let CallArg::Positional(value) | CallArg::Named(_, value) = argument {
                    self.refuse_static_reader_argument(value)?;
                }
            }
        }
        if self
            .checker
            .type_info
            .held_function_call_target(expression.span)
            .is_some()
        {
            let incoming = self.expression(receiver, incoming, false)?;
            return self.apply_call(None, arguments, expression.span, incoming);
        }
        if self
            .checker
            .type_info
            .resolved_identity(expression.span)
            .is_some_and(|identity| identity.kind == SemanticSourceTargetKind::Variant)
        {
            let view_fields = self.enum_argument_view_sources(arguments)?;
            if view_fields.iter().any(|field| *field) {
                return self.enum_view_construction(arguments, &view_fields, expression.span, incoming);
            }
            return self.variant_construction(arguments, expression.span, incoming);
        }
        let enum_view_fields = self.enum_view_method_constructor_fields(receiver, method, expression.span);
        if let Some(view_fields) = &enum_view_fields {
            if view_fields.iter().any(|field| *field) {
                return self.enum_view_construction(arguments, view_fields, expression.span, incoming);
            }
            let view_fields = self.enum_argument_view_sources(arguments)?;
            if view_fields.iter().any(|field| *field) {
                return self.enum_view_construction(arguments, &view_fields, expression.span, incoming);
            }
            return self.variant_construction(arguments, expression.span, incoming);
        }
        if self.selected_constructor_fields(expression.span).is_some() {
            return self.model_construction(expression, arguments, expression.span, incoming);
        }
        if let Some(receiver) = super::builtins::byte_slice_view(&self.checker.type_info, expression) {
            return self.expression(receiver, incoming, false);
        }
        if let Some(receiver) = super::builtins::builtin_str_encode_receiver(&self.checker.type_info, expression) {
            let incoming = self.expression(receiver, incoming, false)?;
            let (incoming, dependency) = self.retain_operation_operand(receiver, incoming)?;
            return self.finish_operation(expression.span, dependency.into_iter().collect(), incoming);
        }
        if let Some(operation) = self.checker.type_info.resolved_builtin_method_call(expression.span) {
            let observes = super::builtins::observes_inputs(operation, arguments);
            let carrier = super::builtins::extracts_carrier_payload(operation)
                || (super::builtins::transforms_result(operation)
                    && (self.prospective
                        || operation
                            != incan_lang::lang::builtins::BuiltinMethodId::Result(
                                incan_lang::lang::surface::result_methods::ResultMethodId::MapErr,
                            )));
            if observes || carrier {
                if !self.prospective {
                    self.require_source_profile(Unavailable {
                        span: expression.span,
                        reason: "call has no selected explicit input access facts".into(),
                    })?;
                }
                if observes {
                    return self.builtin_method_read(receiver, arguments, expression.span, incoming);
                }
                return self.builtin_carrier_operation(receiver, arguments, expression.span, incoming);
            }
            if operation
                == incan_lang::lang::builtins::BuiltinMethodId::Dict(
                    incan_lang::lang::surface::dict_methods::DictMethodId::Get,
                )
                && let [CallArg::Positional(key), CallArg::Positional(default)] = arguments
                && (self.prospective
                    || !self
                        .checker
                        .type_info
                        .protocols
                        .explicit_input_calls
                        .contains_key(&expression.span))
            {
                if !self.prospective {
                    self.require_source_profile(Unavailable {
                        span: expression.span,
                        reason: "call has no selected explicit input access facts".into(),
                    })?;
                }
                return self.builtin_defaulted_lookup(receiver, key, default, expression.span, incoming);
            }
        }
        self.checked_place_method(receiver, arguments, expression.span, incoming)
    }

    /// Apply a selected place method or its checked invocation when the builtin has no value-only projection.
    fn checked_place_method(
        &mut self,
        receiver: &Spanned<Expr>,
        arguments: &[CallArg],
        span: Span,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        if arguments.is_empty()
            && self.checker.type_info.resolved_builtin_method_call(span)
                == Some(incan_lang::lang::builtins::BuiltinMethodId::Option(
                    incan_lang::lang::surface::option_methods::OptionMethodId::Clone,
                ))
            && !self
                .checker
                .type_info
                .protocols
                .explicit_input_calls
                .contains_key(&span)
        {
            if !self.prospective {
                self.require_source_profile(Unavailable {
                    span,
                    reason: "a builtin Option clone needs its checked executable invocation".into(),
                })?;
            }
            return self.builtin_method_read(receiver, arguments, span, incoming);
        }
        match super::builtins::builtin_place_method_writes(&self.checker.type_info, span) {
            Some(writes) => self.builtin_place_method(receiver, writes, arguments, span, incoming),
            None if self.uses_ordinary_iteration_access(span) => {
                self.ordinary_iteration_call(Some(receiver), arguments, incoming)
            }
            None if self.checker.type_info.resolved_builtin_method_call(span)
                == Some(incan_lang::lang::builtins::BuiltinMethodId::Dict(
                    incan_lang::lang::surface::dict_methods::DictMethodId::Insert,
                ))
                && !self
                    .checker
                    .type_info
                    .protocols
                    .explicit_input_calls
                    .contains_key(&span) =>
            {
                self.require_source_profile(Unavailable {
                    span,
                    reason: "call has no selected explicit input access facts".into(),
                })?;
                self.builtin_place_method(receiver, true, arguments, span, incoming)
            }
            None => self.apply_call(Some(receiver), arguments, span, incoming),
        }
    }

    /// Evaluate a binary operation's operands in order and retain what each result depends on. A short-circuit `and`
    /// or `or` may skip its right operand, so the left operand's outgoing edges also reach the result.
    fn binary_expression(
        &mut self,
        expression: &Spanned<Expr>,
        left: &Spanned<Expr>,
        operation: &BinaryOp,
        right: &Spanned<Expr>,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        if self
            .checker
            .type_info
            .selected_comparison_input_call(expression.span)
            .is_some()
        {
            return self.apply_selected_call(Some(left), &[], Some(right), expression.span, incoming);
        }
        let builtin_list_concat = self.builtin_list_concat_argument(expression);
        let incoming = if builtin_list_concat {
            self.builtin_list_concat_operand(left, incoming)?
        } else {
            self.expression(left, incoming, false)?
        };
        let (incoming, left_dependency) = self.retain_operation_operand(left, incoming)?;
        let mut outgoing = if builtin_list_concat {
            self.builtin_list_concat_operand(right, incoming.clone())?
        } else {
            self.expression(right, incoming.clone(), false)?
        };
        let (evaluated, right_dependency) = self.retain_operation_operand(right, outgoing)?;
        outgoing = evaluated;
        if matches!(operation, BinaryOp::And | BinaryOp::Or) {
            outgoing.extend(incoming);
        }
        self.finish_operation(
            expression.span,
            left_dependency.into_iter().chain(right_dependency).collect(),
            outgoing,
        )
    }

    /// `await` on a call suspends this body until the call's future completes, and the call's loans end there as a
    /// synchronous call's do. Awaiting a stored future needs task facts of its own, so only a loop item may be awaited
    /// without a call.
    fn awaited_expression(
        &mut self,
        expression: &Spanned<Expr>,
        surface: &SurfaceExpr,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let awaited = super::builtins::awaited(surface).ok_or(Unavailable {
            span: expression.span,
            reason: "await has no awaited expression".into(),
        })?;
        let call = super::builtins::view_call(awaited);
        if matches!(call.node, Expr::Call(..) | Expr::MethodCall(..)) {
            self.awaited.insert(call.span);
        } else if !self.is_loop_item_value(awaited) {
            return Err(Unavailable {
                span: awaited.span,
                reason: "await on a stored future needs checked task facts".into(),
            });
        }
        self.expression(awaited, incoming, true)
    }

    /// Evaluate a display's values in order, consuming each one.
    fn consumed_values<'value>(
        &mut self,
        values: impl IntoIterator<Item = &'value Spanned<Expr>>,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let mut outgoing = incoming;
        for value in values {
            outgoing = self.expression(value, outgoing, true)?;
        }
        Ok(outgoing)
    }

    /// Evaluate dictionary entries in written order. Loop-item transfer consumes values. Native loan checking
    /// observes ordinary entries because their value construction may copy borrowed inputs.
    fn evaluate_dict_entries(
        &mut self,
        entries: &[crate::ast::DictEntry],
        incoming: Vec<usize>,
        consume_values: bool,
    ) -> Result<Vec<usize>, Unavailable> {
        let mut outgoing = incoming;
        for entry in entries {
            match entry {
                crate::ast::DictEntry::Pair(key, value) => {
                    outgoing = self.expression(key, outgoing, false)?;
                    outgoing = self.expression(value, outgoing, consume_values)?;
                }
                crate::ast::DictEntry::Spread(value) => {
                    outgoing = self.expression(value, outgoing, consume_values)?;
                }
            }
        }
        Ok(outgoing)
    }

    /// A checked builtin text, byte or list slice reads its base and Copy bounds, then returns fresh storage.
    /// Selected user operators need callable facts, and borrowed list elements need dependency facts.
    fn builtin_slice(
        &mut self,
        base: &Spanned<Expr>,
        slice: &crate::ast::SliceExpr,
        span: Span,
        incoming: Vec<usize>,
    ) -> Result<Vec<usize>, Unavailable> {
        let base_ty = self.checker.type_info.expr_type(base.span).ok_or(Unavailable {
            span,
            reason: "slice has no checked base type".into(),
        })?;
        let result_ty = self.checker.type_info.expr_type(span).ok_or(Unavailable {
            span,
            reason: "slice has no checked result type".into(),
        })?;
        let builtin_list = base_ty == result_ty
            && matches!(base_ty, ResolvedType::Generic(name, arguments)
                if collections::from_str(name) == Some(CollectionTypeId::List) && arguments.len() == 1)
            && !self.checker.type_holds_borrow(result_ty)
            && !self.checker.type_holds_native_loan(result_ty);
        let builtin_text = *result_ty == ResolvedType::Str && self.checker.is_builtin_text_slice_base(base_ty);
        let builtin_bytes = *result_ty == ResolvedType::Bytes && self.checker.is_builtin_bytes_slice_base(base_ty);
        if !builtin_list && !builtin_text && !builtin_bytes {
            return Err(Unavailable {
                span,
                reason: "slice needs builtin borrow-free list, text, or bytes facts".into(),
            });
        }
        let mut outgoing = self.expression(base, incoming, false)?;
        for bound in [&slice.start, &slice.end, &slice.step].into_iter().flatten() {
            let ty = self.checker.type_info.expr_type(bound.span).ok_or(Unavailable {
                span: bound.span,
                reason: "slice bound has no checked type".into(),
            })?;
            if !self.copy_value(ty) {
                return Err(Unavailable {
                    span: bound.span,
                    reason: "slice bound needs a checked Copy value".into(),
                });
            }
            outgoing = self.expression(bound, outgoing, false)?;
        }
        Ok(outgoing)
    }

    /// Whether this expression names one of the non-copyable loop-item roots retained for graph settlement.
    fn is_loop_item_value(&self, expression: &Spanned<Expr>) -> bool {
        match &expression.node {
            Expr::Paren(inner) => self.is_loop_item_value(inner),
            Expr::Ident(_) => self
                .checker
                .type_info
                .resolved_identity(expression.span)
                .is_some_and(|identity| {
                    self.checker
                        .loop_item_candidates
                        .values()
                        .any(|candidate| candidate.items.contains(identity))
                }),
            _ => false,
        }
    }
}

/// A local whose carried view a `match` or `?` already took out; it holds nothing more to use.
fn taken_carrier(span: Span) -> Unavailable {
    Unavailable {
        span,
        reason: "the view was already taken out of this carried result".into(),
    }
}

/// `?` in a body whose error carries its view: the exit would return the carrier's own error, not the source place.
fn error_view_try(span: Span) -> Unavailable {
    Unavailable {
        span,
        reason: "`?` in a body whose error carries a view would return an error other than its source place".into(),
    }
}

/// A returned-view relationship error, reported at the offending return.
fn view_error(message: &str, span: Span) -> crate::diagnostics::CompileError {
    crate::diagnostics::CompileError::type_error(message.to_owned(), span).with_stable_code("INCAN-T0124")
}
