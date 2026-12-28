//! Checker-owned control-flow facts for explicit input and local place contracts.
//!
//! The graph builder supplies resolved bindings, fields and checked permissions. This layer proves loan conflicts
//! and transfer availability over graph edges; it never infers source legality from native storage or repairs it
//! with cloning. The executable ownership gate stays separate until these facts reach Body IR.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::rc::Rc;

use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, IncanInputAccess};

mod closure_captures;
mod closure_transfers;
mod dominance;
mod held_values;
pub(in crate::typechecker) use held_values::HeldStore;
mod lazy_escapes;
pub(in crate::typechecker) use lazy_escapes::{LazyEscape, first_borrow};
mod mutation;
mod operations;
mod validation;
pub(in crate::typechecker) use closure_captures::ClosureCaptures;
use closure_captures::validate_closures;
use dominance::Dominance;
pub(in crate::typechecker) use mutation::{MutationBody, MutationEffects, MutationForward, analyze_mutation};
pub(in crate::typechecker) use operations::{OperandDependency, OperationInputs};
use validation::{validate, validate_events, validate_local_destinations, validate_value_uses};

/// One source storage projection. Dynamic indices conservatively overlap every element projection.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::typechecker) enum Projection {
    /// A checked stored field's declaration, independent of its public spelling.
    Field(CanonicalSymbolId),
    /// A checked tuple field by structural ordinal.
    TupleSlot(usize),
    /// An element without a checked disjointness proof. The evaluated index identity distinguishes containment;
    /// unknown indices overlap, but a loan of one evaluation cannot authorize access through a different one.
    Element(HirSourceSpan),
}

/// One checked index into storage that cannot grant write-through replacement.
#[derive(Debug, Clone, Copy)]
pub(in crate::typechecker) enum ReadOnlyIndex {
    /// A fixed tuple slot with a checked structural ordinal.
    TupleSlot(usize),
    /// An element of a frozen collection.
    FrozenElement,
}

/// A declared storage owner or a call temporary. Its expression, invocation and callable identify the temporary
/// even when a named aggregate view adopts its storage for the local scope.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::typechecker) enum Root {
    /// Canonical parameter, receiver or local declaration with checked binding permissions.
    Binding(CanonicalSymbolId),
    /// A frame-local lazy environment whose effect identity follows retained loans. It owns no source payload and
    /// grants no executable input permission; source effects are checked only when the environment is polled.
    DeferredEnvironment {
        owner: CanonicalSymbolId,
        expression: HirSourceSpan,
    },
    /// Fresh call input storage. Only a selected aggregate view can extend its lifetime beyond the statement.
    Temporary {
        owner: CanonicalSymbolId,
        expression: HirSourceSpan,
        invocation: HirSourceSpan,
    },
}

/// Source place identity; lexical shadowing changes the root even when the spelling is unchanged.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::typechecker) struct Place {
    pub root: Root,
    pub projection: Vec<Projection>,
}

impl Place {
    /// A prefix owns all of its descendants.
    pub(super) fn contains(&self, other: &Self) -> bool {
        self.root == other.root && other.projection.starts_with(&self.projection)
    }

    /// Conservatively overlap dynamic elements while distinguishing disjoint static fields and tuple slots.
    pub(super) fn overlaps(&self, other: &Self) -> bool {
        self.root == other.root
            && super::lending::projections_overlap(
                self.projection.iter().map(Projection::overlap_key),
                other.projection.iter().map(Projection::overlap_key),
            )
    }
}

/// Checked permissions are independent: exclusive access does not itself grant writes or ownership transfer.
#[derive(Debug, Clone, Copy)]
pub(in crate::typechecker) struct Permission {
    pub exclusive: bool,
    pub writable: bool,
    pub transferable: bool,
    /// The caller still reads this storage after the body returns: a writable parameter the body borrows, or a
    /// writable receiver. An explicit `Owned` parameter is the body's own and ends with it unless it moves out.
    pub caller_visible: bool,
}

/// Per-callable loan identity, allocated once for a resolved borrow expression.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::typechecker) struct LoanId(pub usize);

/// Shared or exclusive access, with mutation permission stored independently on the loan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::typechecker) enum LoanKind {
    Shared,
    Exclusive,
}

/// A nonescaping dependency created at a graph node, optionally reborrowed through another loan.
#[derive(Debug, Clone)]
pub(in crate::typechecker) struct Loan {
    pub source: Place,
    pub kind: LoanKind,
    pub writable: bool,
    pub parent: Option<LoanId>,
    pub span: HirSourceSpan,
}

/// The operation's checked value semantics; Copy reads never masquerade as consuming transfers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::typechecker) enum Access {
    Read,
    Write,
    Move,
    Replace,
}

/// A resolved ownership event. Evaluation order and branch/loop edges belong to the source graph builder.
#[derive(Debug, Clone)]
pub(in crate::typechecker) enum Event {
    Nothing,
    Borrow(LoanId),
    Access {
        place: Place,
        access: Access,
        through: Option<LoanId>,
    },
}

/// One operation and its actual successors; an empty successor set terminates this path.
#[derive(Debug, Clone)]
pub(in crate::typechecker) struct Node {
    pub event: Event,
    pub successors: Vec<usize>,
    pub span: HirSourceSpan,
}

/// Producer-owned boundaries cover the entire evaluation, including fresh values and nested calls. A stored
/// value or borrow additionally names its final source event; the consumer must never recover it by span search.
#[derive(Debug, Clone)]
pub(in crate::typechecker) struct InputEvaluation {
    pub start_node: usize,
    pub end_node: usize,
    pub source_node: Option<usize>,
}

/// One evaluated source argument retains its declaration slot and the loan created for that invocation.
#[derive(Debug, Clone)]
pub(in crate::typechecker) struct InvocationArgument {
    pub span: HirSourceSpan,
    pub slot: usize,
    pub written_position: usize,
    pub access: IncanInputAccess,
    pub loan: Option<LoanId>,
    pub source: Option<Place>,
    /// Loans carried by the evaluated argument while constructing the graph. The invocation records their
    /// final use as graph events, which also preserve those uses on replay.
    pub dependencies: Vec<LoanId>,
    /// The checker proved this immutable whole Parameter is a closed source enum matching its ordinary slot.
    pub closed_enum_parameter_observer: bool,
    pub evaluation: InputEvaluation,
}

/// Evaluation order, original written positions and receiver borrowing belong to this exact selected invocation.
#[derive(Debug, Clone)]
pub(in crate::typechecker) struct Invocation {
    pub callee: CanonicalSymbolId,
    /// A generic source result must prove this exact type has independent storage after substitution.
    /// This is an obligation, not permission to discard dependencies from an arbitrary type argument.
    pub result_requirement: Option<crate::symbols::ResolvedType>,
    pub receiver: Option<LoanId>,
    /// A native by-value receiver has an evaluation and optional source but no borrow loan.
    pub receiver_owned: bool,
    pub receiver_source: Option<Place>,
    /// Loans held by a by-value receiver or carried by a borrowed aggregate temporary through this invocation.
    pub receiver_dependencies: Vec<LoanId>,
    pub arguments: Vec<InvocationArgument>,
    pub receiver_evaluation: Option<InputEvaluation>,
    pub completion_node: usize,
    pub final_accesses: Vec<usize>,
}

/// An explicit owned declaration retains its initializer and the exact event reading or transferring a stored
/// source. Fresh computed values have neither a source place nor an access node; their evaluation remains in CFG.
#[derive(Debug, Clone)]
pub(in crate::typechecker) struct OwnedInitialization {
    pub initializer: HirSourceSpan,
    pub source: Option<Place>,
    pub access_node: Option<usize>,
}

/// One current-source value classification and the exact graph events that implement it.
///
/// A record names each event by its node, and the restored graph supplies the place, access and loan. What the
/// classification asked about the value's type travels with the record, and a restored body is checked again when the
/// type's current declaration answers differently.
#[derive(Debug, Clone)]
pub(in crate::typechecker) struct ValueUse {
    pub value_type: crate::symbols::ResolvedType,
    pub kind: ValueUseKind,
    pub accesses: Vec<ValueUseAccess>,
    pub result_map_err: Option<ResultMapErrUse>,
}

/// The one selected `Result.map_err` invocation that consumes a classified direct call result.
///
/// Keeping the outer invocation, receiver and callback together prevents one genuine capture-free callback marker
/// from authorizing a different `map_err` call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::typechecker) struct ResultMapErrUse {
    pub invocation: HirSourceSpan,
    pub receiver: HirSourceSpan,
    pub callback: HirSourceSpan,
}

/// One exact stored access retained by a current-source classification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::typechecker) struct ValueUseAccess {
    pub node: usize,
    pub place: Place,
    pub access: Access,
    pub through: Option<LoanId>,
    pub role: ValueUseRole,
}

/// The source role of one retained access, including the two distinct moves of a match extraction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::typechecker) enum ValueUseRole {
    Stored,
    MatchSubject,
    MatchPayload,
}

/// The storage effect proved for one value in its exact source context.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::typechecker) enum ValueUseKind {
    /// Observe independently owned storage without transferring its root.
    Read,
    /// Transfer selected storage or an extracted payload exactly once.
    Move,
    /// Consume a selected call result whose checked dependency contract is empty.
    CallResult,
}

/// Give a restored graph the classifications its record names, refusing one that no event of the graph implements.
/// In an ordinary body the stores settle an event's access after its value is classified, so there the two are not
/// compared, as [`analyze`] does not compare them either.
pub(in crate::typechecker) fn restore_value_uses(
    graph: &mut Graph,
    value_uses: BTreeMap<HirSourceSpan, ValueUse>,
) -> Result<(), InvalidGraph> {
    graph.value_uses = value_uses;
    if graph.ordinary_place_aliases {
        return Ok(());
    }
    validate_value_uses(graph)
}

/// One in-place dictionary lookup and the shared entry loans carried by its pattern bindings.
///
/// An empty loan set represents a wildcard-only match. The lookup is read-only when every retained loan remains an
/// observation and no other access touches the source dictionary while one of those loans is live.
#[derive(Debug, Clone)]
pub(in crate::typechecker) struct DictionaryLookup {
    pub source: Place,
    pub loans: Vec<LoanId>,
}

/// The resolved input of one callable analysis. Unknown identities or malformed edges must refuse validation.
#[derive(Debug, Clone)]
pub(in crate::typechecker) struct Graph {
    /// Exact source callable that produced this graph; a map key alone cannot authenticate a borrowed graph.
    pub owner: CanonicalSymbolId,
    pub permissions: BTreeMap<Root, Permission>,
    pub loans: Vec<Loan>,
    /// Loans created by direct stored-place iteration. Diagnostic projection consumes this authenticated source fact
    /// rather than rediscovering loop structure by walking the completed control-flow graph.
    pub direct_iteration_loans: BTreeSet<LoanId>,
    /// Candidate non-copyable loop items and their dormant direct-list transfer nodes.
    pub item_taking_loops: BTreeMap<HirSourceSpan, super::loop_items::GraphLoop>,
    /// List moves materialized from item transfers, keyed by their graph node for T0119 projection.
    pub taking_moves: BTreeMap<usize, super::loop_items::TakingMove>,
    /// Optional `Dict.get` calls whose match bindings borrow the stored entry in place.
    pub dictionary_lookups: BTreeMap<HirSourceSpan, DictionaryLookup>,
    /// Explicit local declarations retain their selected loan independently of display spelling.
    pub local_loans: BTreeMap<CanonicalSymbolId, LoanId>,
    /// Place aliases in an ordinary callable validate source events without requiring an explicit call ABI.
    pub(crate) ordinary_place_aliases: bool,
    /// Noncopyable source accesses whose actual transfer depends on a settled callable or pattern.
    pub(in crate::typechecker) pending_alias_accesses: Vec<super::place_bindings::PendingAccess>,
    /// Source-only RFC 129 declarations on this CFG. Executable flow and stored input records use the current
    /// Checked read-only slots and disjoint tuple projections used by source-only place loans.
    pub(in crate::typechecker) place_binding_read_only_indices: BTreeMap<HirSourceSpan, ReadOnlyIndex>,
    /// Current executable transfers into aggregate storage that the source contract observes as shared reads.
    pub(in crate::typechecker) prospective_store_reads: BTreeSet<usize>,
    /// Current-source builtin stores that can transfer a whole local with a checked view.
    pub(in crate::typechecker) builtin_store_reads: BTreeSet<usize>,
    /// Moves of a plain whole value the program may copy instead (`copied_transfers`): a live loan of the value at
    /// the move makes it a copy, as a later use of the value's name would.
    pub(in crate::typechecker) copyable_moves: BTreeSet<usize>,
    /// Loans that a partial, a closure or a lazy reader holds without a written ownership contract. Only a live loan
    /// of these, or one taken from them, turns a copyable move into a copy; any other live loan keeps the move.
    pub(in crate::typechecker) copy_holder_loans: BTreeSet<LoanId>,
    /// Noncopyable source reads that can transfer only if the binding's settled pattern takes the value.
    pub(in crate::typechecker) pattern_reads: BTreeMap<usize, HirSourceSpan>,
    /// Owned locals whose values keep one or more checked source loans alive through their last value use.
    pub dependent_locals: BTreeMap<CanonicalSymbolId, Vec<LoanId>>,
    /// Value stores retain source loans independently of the holder's concrete syntax.
    pub held: BTreeMap<usize, HeldStore>,
    /// Lazy readers that leave the body by `return` or `yield` while they may still hold loans of its locals.
    pub lazy_escapes: Vec<LazyEscape>,
    /// Aggregate expression spans whose physical value stores the retained references.
    pub dependent_values: BTreeSet<HirSourceSpan>,
    /// Canonical owned destinations are distinct from local aliases and invocation-bounded argument owners.
    pub owned_locals: BTreeMap<CanonicalSymbolId, OwnedInitialization>,
    /// Current-source classifications consumed by construction and access coverage.
    pub value_uses: BTreeMap<HirSourceSpan, ValueUse>,
    /// Argument-to-loan bindings are retained at construction; lowering must not recover them from similar spans.
    pub invocations: BTreeMap<HirSourceSpan, Invocation>,
    /// Observer and operator dependencies retain their evaluated operand and exact consumption event.
    pub operations: BTreeMap<HirSourceSpan, OperationInputs>,
    /// What a closure reads or borrows when built, by closure expression.
    pub closures: BTreeMap<HirSourceSpan, ClosureCaptures>,
    /// Caller-visible parameter changes and forwarding calls from this callable. These are ordinary source-graph
    /// facts; the module flow phase closes their interprocedural edges after every callable graph is available.
    pub mutation: MutationBody,
    pub nodes: Vec<Node>,
    pub entry: usize,
}

impl Graph {
    /// Identify an invocation input captured from outside this checked closure. This lexical role is shared by
    /// construction, replay and conflict filtering; only the graph's access events establish an actual transfer.
    pub(super) fn captured_input(&self, root: &Root) -> bool {
        let Root::Binding(identity) = root else { return false };
        crate::closure_body::is_closure(&self.owner)
            && matches!(
                identity.kind,
                incan_semantics_core::SemanticSourceTargetKind::Local
                    | incan_semantics_core::SemanticSourceTargetKind::Parameter
                    | incan_semantics_core::SemanticSourceTargetKind::Receiver
            )
            && (identity.declaration_span.expansion != self.owner.declaration_span.expansion
                || identity.declaration_span.start < self.owner.declaration_span.start
                || identity.declaration_span.end > self.owner.declaration_span.end)
    }

    /// Bracket reads of tuples and frozen collections cannot lend replacement access. Checked dot projections of
    /// tuple fields are structural places and inherit the access of their owner.
    fn read_only_binding_slot(&self, place: &Place) -> bool {
        matches!(place.projection.last(), Some(Projection::Element(span))
            if self.place_binding_read_only_indices.contains_key(span))
    }

    /// Loans stored by a checked local, independent of temporary borrows of its outer storage.
    pub(super) fn stored_dependencies(&self, place: &Place) -> &[LoanId] {
        match &place.root {
            Root::Binding(root) => self.dependent_locals.get(root).map(Vec::as_slice).unwrap_or_default(),
            Root::Temporary { .. } | Root::DeferredEnvironment { .. } => &[],
        }
    }

    /// The invocation's final uses in evaluation order. Both source construction and replay use the same
    /// receiver and argument loans and keep any dependencies stored by borrowed inputs live through the call.
    pub(super) fn invocation_loan_uses(&self, invocation: &Invocation) -> Vec<LoanId> {
        let mut loans = invocation.receiver_dependencies.clone();
        if let Some(receiver) = invocation.receiver {
            if let Some(source) = self.loans.get(receiver.0) {
                loans.extend_from_slice(self.stored_dependencies(&source.source));
            }
            loans.push(receiver);
        }
        for argument in &invocation.arguments {
            loans.extend_from_slice(&argument.dependencies);
            if let Some(loan) = argument.loan {
                loans.push(loan);
                if let Some(source) = argument.source.as_ref() {
                    loans.extend_from_slice(self.stored_dependencies(source));
                }
            }
        }
        loans
    }

    /// Create a minimal callable graph for caller-visible mutation facts when no explicit-flow rule needs the full
    /// source CFG. The real callable identity and span remain authenticated; no synthetic place or access is added.
    pub(in crate::typechecker) fn mutation_only(
        owner: CanonicalSymbolId,
        span: HirSourceSpan,
        mutation: MutationBody,
    ) -> Self {
        Self {
            owner,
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
            mutation,
            nodes: vec![Node {
                event: Event::Nothing,
                successors: Vec::new(),
                span,
            }],
            entry: 0,
        }
    }
}

/// Source conflict category, independent of human diagnostic wording or native compiler diagnostics.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::typechecker) enum ConflictKind {
    Permission,
    ActiveLoan(LoanId),
    Moved(usize),
    UnavailableLoan(LoanId),
    /// A holder that outlives the body still holds this loan of storage that does not outlive it.
    Outlives(LoanId),
    /// A lazy reader leaves the body by `return` or `yield` while it holds this loan of a local, which ends with the
    /// body. The node is the first direct use of the local after the reader was built, when there is one: without one
    /// the reader takes the local's storage instead of borrowing it.
    Escapes(LoanId, Option<usize>),
}

/// One conflicting operation with its source anchor and dependency origin.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::typechecker) struct Conflict {
    pub node: usize,
    pub kind: ConflictKind,
}

/// Validated liveness facts and source conflicts. A successful analysis can still contain user-program conflicts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::typechecker) struct Analysis {
    pub live_before: Vec<BTreeSet<LoanId>>,
    pub live_after: Vec<BTreeSet<LoanId>>,
    pub conflicts: Vec<Conflict>,
    /// Read-only environments that copy their source once at creation.
    pub snapshot_captures: BTreeSet<LoanId>,
    /// Transfer nodes that consume a read-only local alias at its last use and so move the alias's source.
    pub handed_over: BTreeSet<usize>,
    /// Loans stored by each value before an event, retained for exact holder diagnostics.
    pub held_before: Vec<BTreeMap<CanonicalSymbolId, BTreeSet<LoanId>>>,
}

/// The analysis that [`analyze`] settled for one body. Only it creates one, and nothing changes it later, so its
/// readers check whose body it settled instead of analyzing the graph again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::typechecker) struct SettledAnalysis {
    owner: CanonicalSymbolId,
    analysis: Analysis,
}

impl SettledAnalysis {
    /// Whether this is the analysis of the body that `graph` belongs to.
    pub(super) fn settles(&self, graph: &Graph) -> bool {
        self.owner == graph.owner
    }
}

impl std::ops::Deref for SettledAnalysis {
    type Target = Analysis;

    /// Read the settled facts.
    fn deref(&self) -> &Self::Target {
        &self.analysis
    }
}

/// Refuse a malformed checker graph instead of treating missing identities or edges as safe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::typechecker) struct InvalidGraph(pub &'static str);

impl Graph {
    /// A cloneable argument at a store leaves its source observable as a read in an ordinary callable.
    pub(super) fn retain_observable_store_accesses(&mut self) {
        for &index in &self.prospective_store_reads {
            if let Event::Access { access, .. } = &mut self.nodes[index].event {
                *access = Access::Read;
            }
        }
    }

    /// Isolate the place declaration's obligations from unrelated ordinary accesses checked by native planning.
    /// Both sides of an overlap can involve an alias, including operations through a derived loan.
    pub(super) fn concerns_local_alias(&self, conflict: &Conflict, aliases: &BTreeSet<LoanId>) -> bool {
        let derived = |loan: LoanId| {
            std::iter::successors(Some(loan), |id| self.loans[id.0].parent).any(|id| aliases.contains(&id))
        };
        let through_alias = |node: usize| match self.nodes[node].event {
            Event::Borrow(loan) => derived(loan),
            Event::Access { through, .. } => through.is_some_and(derived),
            Event::Nothing => false,
        };
        through_alias(conflict.node)
            || match conflict.kind {
                ConflictKind::ActiveLoan(loan)
                | ConflictKind::UnavailableLoan(loan)
                | ConflictKind::Outlives(loan)
                | ConflictKind::Escapes(loan, _) => derived(loan),
                ConflictKind::Moved(origin) => through_alias(origin),
                ConflictKind::Permission => false,
            }
    }
}

/// Analyze resolved edges with backward loan liveness and forward may-move facts. These monotone finite sets
/// converge over loop back-edges without a timeout or a textual last-use approximation.
pub(in crate::typechecker) fn analyze(graph: &Graph) -> Result<SettledAnalysis, InvalidGraph> {
    Ok(SettledAnalysis {
        owner: graph.owner.clone(),
        analysis: analyze_profile(graph)?,
    })
}

/// Analyze explicit input bodies, or the aliases and observed transfers of ordinary bodies.
fn analyze_profile(graph: &Graph) -> Result<Analysis, InvalidGraph> {
    if graph.ordinary_place_aliases {
        validate_local_destinations(graph)?;
        if graph
            .closures
            .values()
            .any(|capture| !capture.snapshot_candidates.is_empty())
        {
            validate_closures(graph)?;
        }
        return analyze_alias_accesses(graph, &BTreeSet::new());
    }
    let validated = validate(graph)?;
    analyze_validated(graph, &validated, graph.loans.len(), &BTreeSet::new())
}

/// Keep ordinary alias conflicts and proven transfers of callable values or their captures. Other ordinary input
/// moves retain their existing borrowing and copy adaptations until that input's source contract settles them.
pub(super) fn analyze_alias_accesses(graph: &Graph, moves: &BTreeSet<usize>) -> Result<Analysis, InvalidGraph> {
    let mut analysis = analyze_settled_place_bindings(graph, 0, moves)?;
    let aliases = graph.local_loans.values().copied().collect();
    let transferred = closure_transfers::ordinary_transfer_bindings(graph)?;
    analysis.conflicts.retain(|conflict| {
        let closure_move = if let ConflictKind::Moved(origin) = conflict.kind {
            matches!(&graph.nodes[origin].event,
                Event::Access { place, .. }
                    if matches!(&place.root, Root::Binding(identity) if transferred.contains(&identity))
                        || graph.captured_input(&place.root))
        } else {
            false
        };
        closure_move || graph.concerns_local_alias(conflict, &aliases)
    });
    Ok(analysis)
}

/// Analyze the projected places with the moves established by the selected callable frames. The retained graph
/// and its source edges stay immutable, so concurrent readers can reuse its checked inputs.
pub(in crate::typechecker) fn analyze_settled_place_bindings(
    graph: &Graph,
    first_place_binding: usize,
    moves: &BTreeSet<usize>,
) -> Result<Analysis, InvalidGraph> {
    let validated = validate_events(graph)?;
    if moves.iter().any(|&node| {
        !matches!(
            graph.nodes.get(node).map(|node| &node.event),
            Some(Event::Access {
                access: Access::Read,
                ..
            })
        )
    }) {
        return Err(InvalidGraph("settled input move has no checked source read"));
    }
    analyze_validated(graph, &validated, first_place_binding, moves)
}

/// Settle either ownership view with the same liveness, transfer and overlap rules.
fn analyze_validated(
    graph: &Graph,
    validated: &Validated,
    first_place_binding: usize,
    moves: &BTreeSet<usize>,
) -> Result<Analysis, InvalidGraph> {
    let (mut live_before, mut live_after) = liveness(graph, validated);
    let (held_before, escaping) = held_values::retain(graph, validated, &mut live_before, &mut live_after);
    let states = incoming_states(graph, &live_before, &live_after, moves);
    let copies = copied_transfers(graph, validated, &states, &live_before, moves);
    if !copies.is_empty() {
        return analyze_validated(&graph.with_copies(&copies), validated, first_place_binding, moves);
    }
    let dominance = Dominance::build(graph);
    let mut conflicts = escaping.into_iter().collect::<BTreeSet<_>>();
    conflicts.extend(lazy_escapes::conflicts(graph, validated, &held_before));
    let mut handed_over = BTreeSet::new();
    for (node, incoming) in states.iter().enumerate() {
        let Some(incoming) = incoming else { continue };
        if handed_over_at(graph, validated, node, &live_after[node], moves.contains(&node)) {
            handed_over.insert(node);
        }
        check_event(
            graph,
            validated,
            node,
            incoming,
            &live_before[node],
            &live_after[node],
            &dominance,
            first_place_binding,
            moves.contains(&node),
            &mut conflicts,
        )?;
    }
    let snapshot_captures =
        closure_captures::settle_snapshots(graph, &mut conflicts, &mut live_before, &mut live_after);
    Ok(Analysis {
        live_before,
        live_after,
        conflicts: conflicts.into_iter().collect(),
        snapshot_captures,
        handed_over,
        held_before,
    })
}

/// The copyable moves that a live loan of the moved value turns into copies.
///
/// A plain value placed into another value while a partial, a view or a reader that borrows it is still used is
/// still needed afterward, so the compiler copies it field by field there instead of moving it, as it does when the
/// value's own name is used again (derives_and_traits.md); the holder goes on reading the original. Only the loans
/// of a partial, a closure or a lazy reader count (`Graph::copy_holder_loans`): a loan an explicit borrowed local, a
/// declared view or a `setdefault` entry holds, or one that may write, keeps the move, and its conflict is reported. A
/// move where no loan of the value is live stays a move.
fn copied_transfers(
    graph: &Graph,
    validated: &Validated,
    states: &[Option<State>],
    live_before: &[BTreeSet<LoanId>],
    moves: &BTreeSet<usize>,
) -> BTreeSet<usize> {
    graph
        .copyable_moves
        .iter()
        .copied()
        .filter(|node| !moves.contains(node))
        .filter(|&node| {
            let (Some(Some(state)), Some(live)) = (states.get(node), live_before.get(node)) else {
                return false;
            };
            let Some(Node {
                event:
                    Event::Access {
                        place,
                        access: Access::Move,
                        through: None,
                    },
                ..
            }) = graph.nodes.get(node)
            else {
                return false;
            };
            let holders = state
                .loans
                .intersection(live)
                .filter(|loan| graph.loans[loan.0].source.overlaps(place))
                .collect::<Vec<_>>();
            !holders.is_empty()
                && holders.iter().all(|&&loan| {
                    let chain = std::iter::once(loan)
                        .chain(validated.parents[loan.0].iter().copied())
                        .collect::<Vec<_>>();
                    chain.iter().any(|link| graph.copy_holder_loans.contains(link))
                        && chain.iter().all(|link| {
                            let held = &graph.loans[link.0];
                            held.kind == LoanKind::Shared && !held.writable
                        })
                })
        })
        .collect()
}

impl Graph {
    /// This graph with the moves at `copies` read as copies instead.
    fn with_copies(&self, copies: &BTreeSet<usize>) -> Self {
        let mut graph = self.clone();
        for &node in copies {
            if let Event::Access { access, .. } = &mut graph.nodes[node].event {
                *access = Access::Read;
            }
            graph.copyable_moves.remove(&node);
        }
        graph
    }
}

/// Validation separates malformed internal facts from source-program conflicts.
struct Validated {
    reachable: BTreeSet<usize>,
    parents: Vec<BTreeSet<LoanId>>,
    origins: Vec<usize>,
}

/// A child use keeps each suspended parent dependency alive, even if the parent's own binding is not read again.
fn retain_parents(loans: &mut BTreeSet<LoanId>, validated: &Validated) {
    let parents = loans
        .iter()
        .flat_map(|loan| validated.parents[loan.0].iter().copied())
        .collect::<BTreeSet<_>>();
    loans.extend(parents);
}

/// Compute liveness per edge. A borrow defines its own loan; a reborrow uses its parent, and only actual later
/// dependent uses retain either dependency on a successor path.
fn liveness(graph: &Graph, validated: &Validated) -> (Vec<BTreeSet<LoanId>>, Vec<BTreeSet<LoanId>>) {
    let mut before = vec![BTreeSet::new(); graph.nodes.len()];
    let mut after = before.clone();
    loop {
        let mut changed = false;
        for node in validated.reachable.iter().rev().copied() {
            let mut output = graph.nodes[node]
                .successors
                .iter()
                .flat_map(|successor| before[*successor].iter().copied())
                .collect::<BTreeSet<_>>();
            retain_parents(&mut output, validated);
            let mut input = output.clone();
            match graph.nodes[node].event {
                Event::Borrow(loan) => {
                    input.remove(&loan);
                    if let Some(parent) = graph.loans[loan.0].parent {
                        input.insert(parent);
                    }
                }
                Event::Access {
                    through: Some(loan), ..
                } => {
                    input.insert(loan);
                }
                _ => {}
            }
            if let Some(store) = graph.held.get(&node) {
                input.extend(store.loans.iter().copied());
            }
            retain_parents(&mut input, validated);
            if input != before[node] || output != after[node] {
                before[node] = input;
                after[node] = output;
                changed = true;
            }
        }
        if !changed {
            return (before, after);
        }
    }
}

/// May-facts include every possible incoming move and live loan. Common edges share unchanged inventories and
/// retain exact transfer origins for diagnostics.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct State {
    loans: Rc<BTreeSet<LoanId>>,
    moved: Rc<BTreeMap<Place, BTreeSet<usize>>>,
}

impl State {
    /// Join newly reachable facts, splitting a shared inventory only when the destination actually changes.
    fn join(&mut self, other: &Self) -> bool {
        let new_loans = !Rc::ptr_eq(&self.loans, &other.loans) && !other.loans.is_subset(&self.loans);
        if new_loans {
            Rc::make_mut(&mut self.loans).extend(other.loans.iter());
        }
        let mut new_moves = false;
        if !Rc::ptr_eq(&self.moved, &other.moved) {
            for (place, origins) in other.moved.iter() {
                if self
                    .moved
                    .get(place)
                    .is_some_and(|existing| origins.is_subset(existing))
                {
                    continue;
                }
                Rc::make_mut(&mut self.moved)
                    .entry(place.clone())
                    .or_default()
                    .extend(origins);
                new_moves = true;
            }
        }
        new_loans || new_moves
    }

    /// Transfer one event to its outgoing state. Loans crossing an edge must be live on both sides; a loan's
    /// creation can add it independently of the live-before set.
    fn outgoing(
        &self,
        event: &Event,
        node: usize,
        before: &BTreeSet<LoanId>,
        after: &BTreeSet<LoanId>,
        moved_at_call: bool,
    ) -> Self {
        let mut output = self.clone();
        let persists = |loan: &LoanId| before.contains(loan) && after.contains(loan);
        if self.loans.iter().any(|loan| !persists(loan)) {
            Rc::make_mut(&mut output.loans).retain(persists);
        }
        match event {
            Event::Borrow(loan) if after.contains(loan) && !output.loans.contains(loan) => {
                Rc::make_mut(&mut output.loans).insert(*loan);
            }
            Event::Access { place, access, .. } if *access == Access::Move || moved_at_call => {
                if !self.moved.get(place).is_some_and(|origins| origins.contains(&node)) {
                    Rc::make_mut(&mut output.moved)
                        .entry(place.clone())
                        .or_default()
                        .insert(node);
                }
            }
            Event::Access {
                place,
                access: Access::Replace,
                ..
            } if self.moved.keys().any(|moved| place.contains(moved)) => {
                Rc::make_mut(&mut output.moved).retain(|moved, _| !place.contains(moved));
            }
            _ => {}
        }
        output
    }
}

/// Propagate transfer and creation facts to a fixed point. Replacement clears only that place and descendants;
/// writing one field cannot silently restore an already consumed parent aggregate.
fn incoming_states(
    graph: &Graph,
    before: &[BTreeSet<LoanId>],
    after: &[BTreeSet<LoanId>],
    moves: &BTreeSet<usize>,
) -> Vec<Option<State>> {
    let transfers = closure_transfers::environment_transfers(graph);
    let mut incoming = vec![None; graph.nodes.len()];
    incoming[graph.entry] = Some(State::default());
    let mut pending = VecDeque::from([graph.entry]);
    let mut queued = vec![false; graph.nodes.len()];
    queued[graph.entry] = true;
    while let Some(node) = pending.pop_front() {
        queued[node] = false;
        let Some(input) = &incoming[node] else {
            continue;
        };
        let mut output = input.outgoing(
            &graph.nodes[node].event,
            node,
            &before[node],
            &after[node],
            moves.contains(&node),
        );
        if let Some(closure) = transfers.get(&node) {
            output.transfer_capture_origins(graph, closure, node);
        }
        for successor in &graph.nodes[node].successors {
            let slot = &mut incoming[*successor];
            let changed = match slot {
                Some(state) => state.join(&output),
                None => {
                    *slot = Some(output.clone());
                    true
                }
            };
            if changed && !queued[*successor] {
                queued[*successor] = true;
                pending.push_back(*successor);
            }
        }
    }
    incoming
}

/// Resolve the permission of an access path; a loan never permits ownership transfer of its referent.
fn permission(graph: &Graph, place: &Place, through: Option<LoanId>) -> Result<Permission, InvalidGraph> {
    if let Some(id) = through {
        let loan = graph.loans.get(id.0).ok_or(InvalidGraph("unknown loan"))?;
        return Ok(Permission {
            exclusive: loan.kind == LoanKind::Exclusive,
            writable: loan.writable,
            transferable: false,
            caller_visible: false,
        });
    }
    graph
        .permissions
        .get(&place.root)
        .copied()
        .ok_or(InvalidGraph("unknown place root"))
}

/// Whether a transfer through `loan` hands the alias's source over instead of moving out of a borrow. An ordinary
/// read-only local alias borrows its place (RFC 129); consuming it at its last use, with no alias it derives from
/// used later either, ends that borrow at the transfer, so the transfer moves the source under the source's own
/// permission. Later uses of the source then meet the move. A writable alias or an explicitly borrowed local keeps
/// its borrow and never transfers its source.
fn hands_over(graph: &Graph, validated: &Validated, live_after: &BTreeSet<LoanId>, loan: LoanId) -> bool {
    graph.ordinary_place_aliases
        && std::iter::once(loan)
            .chain(validated.parents[loan.0].iter().copied())
            .all(|id| {
                let alias = &graph.loans[id.0];
                alias.kind == LoanKind::Shared
                    && !alias.writable
                    && !live_after.contains(&id)
                    && graph.local_loans.values().any(|local| *local == id)
            })
}

/// Whether the access at `node` is a transfer through a local alias that hands the alias's source over. The checker
/// grants it under the source's own permission, and native lowering moves the source at the same node.
fn handed_over_at(
    graph: &Graph,
    validated: &Validated,
    node: usize,
    live_after: &BTreeSet<LoanId>,
    moved_at_call: bool,
) -> bool {
    let Event::Access {
        access,
        through: Some(loan),
        ..
    } = &graph.nodes[node].event
    else {
        return false;
    };
    (moved_at_call || *access == Access::Move) && hands_over(graph, validated, live_after, *loan)
}

/// Validate a reachable operation against its incoming dataflow state. Related origins are retained as loan or
/// move identities, allowing the source diagnostic layer to attach the declaration and dependent-use anchors.
fn check_event(
    graph: &Graph,
    validated: &Validated,
    node: usize,
    state: &State,
    live_before: &BTreeSet<LoanId>,
    live_after: &BTreeSet<LoanId>,
    dominance: &Dominance,
    first_place_binding: usize,
    moved_at_call: bool,
    conflicts: &mut BTreeSet<Conflict>,
) -> Result<(), InvalidGraph> {
    // ---- Requested access and source permission ----
    let (place, access, through, allowed) = match &graph.nodes[node].event {
        Event::Nothing => return Ok(()),
        Event::Borrow(id) => {
            let loan = &graph.loans[id.0];
            let permission = permission(graph, &loan.source, loan.parent)?;
            let read_only_slot = id.0 >= first_place_binding && graph.read_only_binding_slot(&loan.source);
            let allowed = (loan.kind == LoanKind::Shared || (permission.exclusive && !read_only_slot))
                && (!loan.writable || permission.writable);
            (
                &loan.source,
                if loan.kind == LoanKind::Shared {
                    Access::Read
                } else {
                    Access::Write
                },
                loan.parent,
                allowed,
            )
        }
        Event::Access { place, access, through } => {
            let access = if moved_at_call { Access::Move } else { *access };
            let grant = if handed_over_at(graph, validated, node, live_after, moved_at_call) {
                None
            } else {
                *through
            };
            let permission = permission(graph, place, grant)?;
            let allowed = match access {
                Access::Read => true,
                Access::Write => permission.writable,
                // A canonical local declaration initializes fresh storage each time control reaches it. Source
                // replay authenticates this exact declaration write; it grants no later mutation permission.
                Access::Replace => {
                    permission.writable
                        || (through.is_none()
                            && place.projection.is_empty()
                            && matches!(&place.root, Root::Binding(identity)
                                if identity.kind == incan_semantics_core::SemanticSourceTargetKind::Local
                                    && identity.declaration_span == graph.nodes[node].span))
                }
                Access::Move => permission.transferable,
            };
            (place, access, *through, allowed)
        }
    };
    if !allowed {
        conflicts.insert(Conflict {
            node,
            kind: ConflictKind::Permission,
        });
    }

    // ---- The loan exists on every path reaching its use ----
    let mut path = BTreeSet::new();
    if let Some(loan) = through {
        path.insert(loan);
        path.extend(&validated.parents[loan.0]);
        for dependency in &path {
            if !dominance.contains(validated.origins[dependency.0], node) {
                conflicts.insert(Conflict {
                    node,
                    kind: ConflictKind::UnavailableLoan(*dependency),
                });
            }
        }
    }
    for (moved, origins) in state.moved.iter() {
        let replaces_moved_storage = access == Access::Replace && place.contains(moved);
        if moved.overlaps(place) && !replaces_moved_storage {
            for origin in origins {
                conflicts.insert(Conflict {
                    node,
                    kind: ConflictKind::Moved(*origin),
                });
            }
        }
    }

    // ---- Conflicting outstanding dependencies ----
    let active = || state.loans.intersection(live_before);
    for id in active() {
        if path.contains(id) {
            continue;
        }
        let loan = &graph.loans[id.0];
        // A carried dependency creates a new loan whose ancestry already keeps every earlier link live. Report the
        // deepest active link for one source; sibling loans remain distinct because neither is the other's parent.
        if active().any(|candidate| {
            candidate != id
                && validated.parents[candidate.0].contains(id)
                && graph.loans[candidate.0].source == loan.source
        }) {
            continue;
        }
        if loan.source.overlaps(place) && (loan.kind == LoanKind::Exclusive || access != Access::Read) {
            conflicts.insert(Conflict {
                node,
                kind: ConflictKind::ActiveLoan(*id),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
