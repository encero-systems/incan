//! RFC 129 migration diagnostics. Prospective loans share the checked body's events, edges and source permissions.
//! The executable view keeps the existing copy and transfer semantics until the language changes.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind};

use super::flow::{
    self, Access, Analysis, ConflictKind, Event, Graph, Loan, LoanId, LoanKind, Place, Projection, ReadOnlyIndex, Root,
};
use super::{
    AssignmentStmt, BindingKind, CompileError, Expr, InputFlow, Span, Spanned, TypeCheckInfo, TypeChecker, Unavailable,
};

mod call_inputs;
pub use call_inputs::PendingPlaceChecks;
pub(super) use call_inputs::required_alias_accesses;
pub(in crate::typechecker) use call_inputs::{PendingAccess, PendingSlot};

impl TypeCheckInfo {
    /// Place-binding warnings that need a selected callable's settled input or pattern binding fact.
    pub fn pending_place_checks(&self) -> impl Iterator<Item = &std::sync::Arc<PendingPlaceChecks>> {
        self.protocols.pending_place_checks.values()
    }
}

const CODE: &str = "INCAN-T0125";

impl TypeChecker {
    /// Stage the compatibility warning for a checked place. The body graph narrows it after the existing
    /// closure and suspension inference has had a chance to publish any current borrow.
    pub(in crate::typechecker) fn warn_place_binding_migration(&mut self, assignment: &AssignmentStmt) {
        if assignment.binding == BindingKind::Reassign || !checked_place(&self.type_info, &assignment.value) {
            return;
        }
        self.stage_place_binding(&assignment.name, assignment.binding, assignment.value.span, None);
    }

    /// Stage only the declared names of an unpacking whose checked source is stored tuple data.
    pub(in crate::typechecker) fn warn_unpacked_place_bindings(&mut self, unpack: &crate::ast::TupleUnpackStmt) {
        if !self
            .type_info
            .expr_type(unpack.value.span)
            .is_some_and(|ty| ty.tuple_elements().is_some())
            || !checked_place(&self.type_info, &unpack.value)
        {
            return;
        }
        for (name, &span) in unpack.names.iter().zip(&unpack.name_spans) {
            if self
                .type_info
                .resolved_write_identity(span, name)
                .is_some_and(|identity| {
                    identity.kind == SemanticSourceTargetKind::Local && identity.declaration_span == span
                })
            {
                self.stage_place_binding(name, unpack.binding, span, Some(unpack.value.span));
            }
        }
    }

    /// Stage one declaration in the active diagnostic writer, retaining the source range separately for unpacking.
    fn stage_place_binding(&mut self, name: &str, binding: BindingKind, span: Span, unpacked_source: Option<Span>) {
        let borrow = if binding == BindingKind::Mutable {
            "with write-through replacement"
        } else {
            "read-only"
        };
        let mut warning = CompileError::warning(
            format!("Local '{name}' copies a place that a place binding borrows {borrow}"),
            span,
        )
        .with_stable_code(CODE)
        .with_primary_label(format!("this place is copied into '{name}'"))
        .with_note("This declaration receives an independent value; a type annotation does not request a copy")
        .with_hint(
            "Use an explicit clone for an independent snapshot, or preserve the source through the borrow's last use",
        );
        if let Some(source) = unpacked_source {
            warning = warning
                .with_primary_label("this declaration copies a tuple slot")
                .with_related_span(source, "this tuple supplies the stored slot");
        }
        self.place_binding_warnings
            .as_mut()
            .unwrap_or(&mut self.warnings)
            .push(warning);
    }

    /// Activate the same ownership graph for a computed property only when it declares a place binding.
    pub(in crate::typechecker) fn record_property_place_bindings(
        &mut self,
        body: &[Spanned<super::Statement>],
        span: Span,
        warnings: &mut Vec<CompileError>,
    ) {
        let places = candidates(warnings);
        let identity = self.current_body_identity().cloned();
        let has_aliases = identity
            .as_ref()
            .is_some_and(|identity| self.type_info.place_mode_span(identity).is_some());
        if !places.is_empty() || has_aliases {
            if let Some(identity) = &identity {
                let body = body.first().zip(body.last()).map(|(first, last)| Span {
                    end: last.span.end,
                    ..first.span
                });
                if body.is_some() {
                    super::native::retain_native_input_calls(
                        &mut self.type_info.protocols,
                        &self.type_info.rust,
                        identity,
                        body,
                    );
                }
            }
            let graph = super::source::build_property(self, body, span, &places);
            if let Some(identity) = identity.as_ref().filter(|_| has_aliases) {
                let mut output = self.settled_input_flow(graph, false, false, span);
                self.remove_prospective_call_headers(identity);
                if !places.is_empty() {
                    settle_input(warnings, span, &mut output, &self.type_info);
                }
                self.retain_local_input_flow(identity, output);
                return;
            }
            let pending = settle(warnings, span, graph, &[], &self.type_info);
            self.retain_pending_place_checks(span, pending);
        }
        if let Some(identity) = &identity {
            self.drop_ordinary_input_calls(identity);
        }
    }

    /// Keep diagnostic-dependent graph input with its checked body, including across selected body replay.
    pub(super) fn retain_pending_place_checks(&mut self, span: Span, pending: Option<PendingPlaceChecks>) {
        if let Some(pending) = pending {
            self.type_info
                .protocols
                .pending_place_checks
                .insert(span, std::sync::Arc::new(pending));
        }
    }
}

/// Follow checked storage identities. A field selected as a property or an index selected as a value-producing
/// operation does not name storage, even if the expression underneath it does.
pub(in crate::typechecker) fn checked_place(facts: &TypeCheckInfo, value: &Spanned<Expr>) -> bool {
    use crate::symbols::ResolvedType;
    use incan_lang::lang::types::collections::{self, CollectionTypeId};
    match &value.node {
        Expr::Ident(_) | Expr::SelfExpr => facts.resolved_identity(value.span).is_some_and(|identity| {
            matches!(
                identity.kind,
                SemanticSourceTargetKind::Local
                    | SemanticSourceTargetKind::Parameter
                    | SemanticSourceTargetKind::Receiver
                    | SemanticSourceTargetKind::Static
            )
        }),
        Expr::Paren(inner) => checked_place(facts, inner),
        Expr::Field(base, _) => {
            facts
                .resolved_identity(value.span)
                .is_some_and(|identity| identity.kind == SemanticSourceTargetKind::Static)
                || ((super::source::call_results::stored_projection_identity(facts, value).is_some()
                    || super::source::call_results::stored_tuple_field(facts, value).is_some())
                    && checked_place(facts, base))
        }
        Expr::Index(base, _) => {
            let mut ty = facts.expr_type(base.span);
            while let Some(ResolvedType::Ref(inner) | ResolvedType::RefMut(inner)) = ty {
                ty = Some(inner);
            }
            let stored = match ty {
                Some(ResolvedType::Generic(name, _)) => matches!(
                    collections::from_str(name),
                    Some(CollectionTypeId::List | CollectionTypeId::Dict | CollectionTypeId::Tuple)
                ),
                Some(ResolvedType::Tuple(_) | ResolvedType::FrozenList(_) | ResolvedType::FrozenDict(..)) => true,
                _ => false,
            };
            stored && checked_place(facts, base)
        }
        _ => false,
    }
}

/// The surviving checked place declarations in this statement writer. An empty set adds no graph work.
pub(super) fn candidates(warnings: &[CompileError]) -> BTreeSet<Span> {
    warnings.iter().map(|warning| warning.span).collect()
}

/// A declaration and the source event it would replace. Its owned destination and existing event remain available
/// to the current executable proof.
#[derive(Debug, Clone)]
pub(in crate::typechecker) struct Binding {
    destination: CanonicalSymbolId,
    span: Span,
    origin: Option<(usize, Loan)>,
    aggregate_access: Option<usize>,
}

impl Binding {
    /// Authenticate the initializer's exact final access, after indices and other operands have been evaluated.
    pub(super) fn new(
        graph: &Graph,
        assignment: &AssignmentStmt,
        destination: CanonicalSymbolId,
        source: Option<(&Place, Option<LoanId>)>,
        frontier: &[usize],
    ) -> Self {
        let span = assignment.value.span;
        let origin = source.and_then(|(place, parent)| {
            let &[node] = frontier else { return None };
            if !matches!(&graph.nodes[node].event,
                Event::Access { place: read, through, .. } if read == place && *through == parent)
            {
                return None;
            }
            Some((node, local_loan(place.clone(), parent, assignment.binding, span)))
        });
        Self {
            destination,
            span,
            origin,
            aggregate_access: None,
        }
    }

    /// One tuple declaration borrows its own slot. Its origin is reserved after the single tuple evaluation.
    pub(super) fn tuple_slot(
        destination: CanonicalSymbolId,
        span: Span,
        binding: BindingKind,
        slot: Option<(usize, Place, Option<LoanId>)>,
        aggregate_access: Option<usize>,
    ) -> Self {
        Self {
            destination,
            span,
            origin: slot.map(|(node, place, parent)| (node, local_loan(place, parent, binding, span))),
            aggregate_access,
        }
    }
}

/// Use the same access request for single and unpacked declarations. The graph checks the source grant.
fn local_loan(source: Place, parent: Option<LoanId>, binding: BindingKind, span: Span) -> Loan {
    let writable = binding == BindingKind::Mutable;
    let kind = if writable {
        LoanKind::Exclusive
    } else {
        LoanKind::Shared
    };
    Loan {
        source,
        kind,
        writable,
        parent,
        span,
    }
}

/// Narrow the staged diagnostics for a body activated solely by place declarations. Its conflicts are advisory.
pub(super) fn settle(
    warnings: &mut Vec<CompileError>,
    owner: Span,
    graph: Result<Graph, Unavailable>,
    view_errors: &[CompileError],
    facts: &TypeCheckInfo,
) -> Option<PendingPlaceChecks> {
    let findings = match graph {
        Ok(graph) if view_errors.is_empty() => {
            return settle_warnings(warnings, owner, graph, facts);
        }
        Ok(_) => Err(Unavailable {
            span: owner,
            reason: "returned view does not borrow its declared source".into(),
        }),
        Err(unavailable) => Err(unavailable),
    };
    publish(warnings, owner, findings);
    None
}

/// Keep a completed projected graph only when a diagnostic depends on a settled source access.
fn settle_warnings(
    warnings: &mut Vec<CompileError>,
    owner: Span,
    mut graph: Graph,
    facts: &TypeCheckInfo,
) -> Option<PendingPlaceChecks> {
    let result = project(&mut graph).and_then(|projection| {
        let first = projection.first;
        let analysis = analyze(&graph, first, owner)?;
        let accesses = call_inputs::required(&graph, &analysis, facts);
        Ok((first, analysis, accesses))
    });
    match result {
        Ok((first, analysis, accesses)) if accesses.is_empty() => {
            publish(
                warnings,
                owner,
                Ok(migration_findings(&graph, &analysis, first, facts, &BTreeSet::new())),
            );
        }
        Ok((first, _, accesses)) => {
            return Some(PendingPlaceChecks::new(
                owner,
                graph,
                first,
                accesses,
                candidates(warnings),
            ));
        }
        Err(unavailable) => publish(warnings, owner, Err(unavailable)),
    }
    None
}

/// Narrow warnings after settling existing input semantics. Prospective conflicts never enter that proof.
pub(super) fn settle_input(
    warnings: &mut Vec<CompileError>,
    owner: Span,
    output: &mut InputFlow,
    facts: &TypeCheckInfo,
) {
    let findings = match output {
        InputFlow::Checked { graph, .. } => findings(graph, owner, facts),
        InputFlow::Unavailable(unavailable) => Err(unavailable.clone()),
        InputFlow::Invalid { fault, .. } => Err(Unavailable {
            span: owner,
            reason: fault.0.into(),
        }),
    };
    publish(warnings, owner, findings);
}

/// Update the body writer before warning slots become persisted diagnostics. A stopped body keeps its compatibility
/// warnings and exposes its first stop exactly once, with the operation and owning body anchors.
fn publish(warnings: &mut Vec<CompileError>, owner: Span, findings: Result<BTreeMap<Span, Finding>, Unavailable>) {
    let findings = match findings {
        Ok(findings) => findings,
        Err(stop) => {
            if let Some(warning) = warnings.first_mut() {
                *warning = warning
                    .clone()
                    .with_note(format!("Place-binding graph unavailable: {}", stop.reason))
                    .with_related_span(stop.span, "source analysis stops here")
                    .with_related_span(owner, "place-binding graph belongs to this body");
            }
            return;
        }
    };
    warnings.retain_mut(|warning| {
        let Some(finding) = findings.get(&warning.span) else {
            return false;
        };
        let mut warning_with_reason = warning.clone();
        warning_with_reason.message = format!("{}: {}", warning.message, finding.reason);
        for &(span, label) in &finding.related {
            warning_with_reason = warning_with_reason.with_related_span(span, label);
        }
        *warning = warning_with_reason;
        true
    });
}

/// A projected operation that will change a declaration's acceptance or observable result.
struct Finding {
    reason: &'static str,
    related: Vec<(Span, &'static str)>,
}

/// Reinterpret source events in place, retaining only displaced events and affected loan entries. The baseline
/// graph, including every stable node and loan identity used by executable consumers, is restored on every result.
fn findings(graph: &mut Graph, owner: Span, facts: &TypeCheckInfo) -> Result<BTreeMap<Span, Finding>, Unavailable> {
    let projection = project(graph)?;
    let result = analyze(graph, projection.first, owner)
        .map(|analysis| migration_findings(graph, &analysis, projection.first, facts, &BTreeSet::new()));
    projection.restore(graph);
    result
}

/// Validate the prospective CFG with the same liveness and conflict rules as the existing executable graph.
fn analyze(graph: &Graph, first: usize, owner: Span) -> Result<Analysis, Unavailable> {
    flow::analyze_place_bindings(graph, first).map_err(|fault| Unavailable {
        span: owner,
        reason: fault.0.into(),
    })
}

/// The displaced operations and loans are needed only when restoring the executable graph.
struct ProjectedPlaceBindings {
    first: usize,
    events: Vec<(usize, Event)>,
    loans: Vec<(usize, Loan)>,
}

impl ProjectedPlaceBindings {
    /// Restore the same node and loan identities consumed by the executable profile.
    fn restore(self, graph: &mut Graph) {
        for (index, event) in self.events {
            graph.nodes[index].event = event;
        }
        for (index, loan) in self.loans {
            graph.loans[index] = loan;
        }
        graph.loans.truncate(self.first);
    }
}

/// Substitute prospective loans without changing any graph edges or the identity of an existing node.
fn project(graph: &mut Graph) -> Result<ProjectedPlaceBindings, Unavailable> {
    let first = graph.loans.len();
    let mut projection = PlaceProjection {
        aliases: BTreeMap::new(),
        read_only_indices: &graph.place_binding_read_only_indices,
    };
    let mut origins = BTreeMap::new();
    let mut aggregate_accesses = BTreeSet::new();
    for binding in &graph.place_bindings {
        let Some((origin, loan)) = &binding.origin else {
            graph.loans.truncate(first);
            return Err(Unavailable {
                span: binding.span,
                reason: "place declaration has no exact checked initializer access".into(),
            });
        };
        let id = LoanId(graph.loans.len());
        graph
            .loans
            .push(projection.loan(loan, &graph.loans).unwrap_or_else(|| loan.clone()));
        projection.aliases.insert(binding.destination.clone(), id);
        origins.insert(*origin, id);
        aggregate_accesses.extend(binding.aggregate_access);
    }
    if let Some(span) = incomplete_capture(graph, &projection.aliases) {
        graph.loans.truncate(first);
        return Err(Unavailable {
            span,
            reason: "a closure captures a place declaration as a copied value".into(),
        });
    }
    let previous_loans = (0..first)
        .filter_map(|index| {
            let replacement = projection.loan(&graph.loans[index], &graph.loans)?;
            Some((index, std::mem::replace(&mut graph.loans[index], replacement)))
        })
        .collect::<Vec<_>>();
    let previous_events = graph
        .nodes
        .iter_mut()
        .enumerate()
        .filter_map(|(index, node)| {
            let projected = if let Some(&id) = origins.get(&index) {
                Event::Borrow(id)
            } else if aggregate_accesses.contains(&index) {
                Event::Nothing
            } else if let Event::Access { place, access, through } = &node.event {
                let store_read = graph.prospective_store_reads.contains(&index);
                let projected_place = projection.place(place, &graph.loans);
                if !store_read && projected_place.is_none() {
                    return None;
                }
                let (place, parent) = projected_place.unwrap_or_else(|| (place.clone(), None));
                Event::Access {
                    place,
                    access: if store_read {
                        Access::Read
                    } else if parent.is_some() && *access == Access::Replace {
                        Access::Write
                    } else {
                        *access
                    },
                    through: through.or(parent),
                }
            } else {
                return None;
            };
            Some((index, std::mem::replace(&mut node.event, projected)))
        })
        .collect::<Vec<_>>();
    Ok(ProjectedPlaceBindings {
        first,
        events: previous_events,
        loans: previous_loans,
    })
}

/// A Copy capture records its construction-time read and no closure-call accesses. Until the graph retains that
/// future capture loan, it cannot establish that the place stays safe through the last call.
fn incomplete_capture(graph: &Graph, aliases: &BTreeMap<CanonicalSymbolId, LoanId>) -> Option<Span> {
    graph.closures.iter().find_map(|(&span, closure)| {
        closure
            .reads
            .iter()
            .any(|(binding, _)| aliases.contains_key(binding))
            .then_some(span)
    })
}

/// The prospective view substitutes the source of each alias and retains checked disjoint tuple projections.
struct PlaceProjection<'a> {
    aliases: BTreeMap<CanonicalSymbolId, LoanId>,
    read_only_indices: &'a BTreeMap<Span, ReadOnlyIndex>,
}

impl PlaceProjection<'_> {
    /// Project an alias root or a checked tuple slot, leaving all other current accesses in place.
    fn place(&self, place: &Place, loans: &[Loan]) -> Option<(Place, Option<LoanId>)> {
        let parent = match &place.root {
            Root::Binding(root) => self.aliases.get(root).copied(),
            _ => None,
        };
        if parent.is_none()
            && (self.read_only_indices.is_empty()
                || !place.projection.iter().any(|part| self.tuple_slot(part).is_some()))
        {
            return None;
        }
        let mut projected = parent.map_or_else(
            || Place {
                root: place.root.clone(),
                projection: Vec::new(),
            },
            |id| loans[id.0].source.clone(),
        );
        projected.projection.extend(place.projection.iter().map(|part| {
            self.tuple_slot(part)
                .map_or_else(|| part.clone(), Projection::TupleSlot)
        }));
        Some((projected, parent))
    }

    /// A dynamic index can become a disjoint slot only with a checked constant tuple index.
    fn tuple_slot(&self, part: &Projection) -> Option<usize> {
        let Projection::Element(span) = part else { return None };
        match self.read_only_indices.get(span)? {
            ReadOnlyIndex::TupleSlot(slot) => Some(*slot),
            ReadOnlyIndex::FrozenElement => None,
        }
    }

    /// Preserve any existing reborrow route or attach a loan rooted at the former local storage to its new parent.
    fn loan(&self, loan: &Loan, loans: &[Loan]) -> Option<Loan> {
        let (source, parent) = self.place(&loan.source, loans)?;
        Some(Loan {
            source,
            parent: loan.parent.or(parent),
            ..loan.clone()
        })
    }
}

/// Resolve permission and overlap conflicts before checking writes with a later observation. One warning per
/// declaration gives the first change in acceptance, or the first observable change when the loan is legal.
fn migration_findings(
    graph: &Graph,
    analysis: &Analysis,
    first: usize,
    facts: &TypeCheckInfo,
    moves: &BTreeSet<usize>,
) -> BTreeMap<Span, Finding> {
    let mut result = BTreeMap::new();
    for conflict in &analysis.conflicts {
        let operation = &graph.nodes[conflict.node];
        if conflict.kind == ConflictKind::Permission
            && let Event::Borrow(id) = operation.event
            && id.0 >= first
        {
            let loan = &graph.loans[id.0];
            let source = if let Some(parent) = loan.parent {
                graph.loans[parent.0].span
            } else {
                match &loan.source.root {
                    Root::Binding(root) => root.declaration_span,
                    Root::Temporary { expression, .. } => *expression,
                }
            };
            result.insert(
                loan.span,
                Finding {
                    reason: "a writable alias requires a writable source",
                    related: vec![(source, "this source grants read-only access")],
                },
            );
        }
    }
    for conflict in &analysis.conflicts {
        let operation = &graph.nodes[conflict.node];
        match (&conflict.kind, &operation.event) {
            (
                ConflictKind::Permission,
                Event::Access {
                    through: Some(alias), ..
                },
            ) if moves.contains(&conflict.node) && alias.0 >= first => {
                result.entry(graph.loans[alias.0].span).or_insert_with(|| Finding {
                    reason: "a later call takes ownership of the borrowed value",
                    related: vec![(operation.span, "this ordinary input transfers the source")],
                });
            }
            (ConflictKind::Moved(source), Event::Borrow(alias)) if moves.contains(source) && alias.0 >= first => {
                result.entry(graph.loans[alias.0].span).or_insert_with(|| Finding {
                    reason: "the source is moved before this loan starts",
                    related: vec![(graph.nodes[*source].span, "this ordinary input transfers the source")],
                });
            }
            _ => {}
        }
    }
    for conflict in &analysis.conflicts {
        if let ConflictKind::ActiveLoan(active) = conflict.kind {
            let operation = &graph.nodes[conflict.node];
            if active.0 >= first {
                live_conflict(
                    graph,
                    analysis,
                    &mut result,
                    (conflict.node, moves.contains(&conflict.node)),
                    active,
                    active,
                );
            }
            if let Event::Borrow(created) = operation.event
                && created.0 >= first
            {
                live_conflict(graph, analysis, &mut result, (conflict.node, false), active, created);
            }
        }
    }
    observe_writes(graph, analysis, first, facts, &mut result);
    result
}

/// Anchor another access to the borrowed place and a later use of the live dependency on a reachable path.
fn live_conflict(
    graph: &Graph,
    analysis: &Analysis,
    findings: &mut BTreeMap<Span, Finding>,
    (node, moved_at_call): (usize, bool),
    active: LoanId,
    declaration: LoanId,
) {
    let borrowed = &graph.loans[declaration.0];
    findings.entry(borrowed.span).or_insert_with(|| {
        let operation = &graph.nodes[node];
        let reason = match operation.event {
            _ if moved_at_call => "the owner is replaced or moved while this loan is live",
            Event::Access {
                access: Access::Replace,
                ref place,
                ..
            } if place.projection.is_empty() || (place.contains(&borrowed.source) && *place != borrowed.source) => {
                "the owner is replaced or moved while this loan is live"
            }
            Event::Access {
                access: Access::Move, ..
            } => "the owner is replaced or moved while this loan is live",
            Event::Access {
                access: Access::Replace | Access::Write,
                ..
            } => "the owner is changed while this loan is live",
            _ => "the source is separately accessed while an overlapping loan is live",
        };
        let mut related = Vec::new();
        if active != declaration {
            related.push((graph.loans[active.0].span, "the overlapping loan starts here"));
        }
        related.push((operation.span, "this operation conflicts with the live loan"));
        if let Some(use_) = super::report::dependent_use(graph, analysis, node, active) {
            related.push((use_.span, "this reachable use keeps the loan live"));
        }
        Finding { reason, related }
    });
}

/// Propagate only writes through prospective loans. Keep one witness per alias and written place at each
/// join. A definite replacement kills that effect, and an external read observes it along a reachable path.
fn observe_writes(
    graph: &Graph,
    analysis: &Analysis,
    first: usize,
    facts: &TypeCheckInfo,
    findings: &mut BTreeMap<Span, Finding>,
) {
    let writers = graph
        .nodes
        .iter()
        .enumerate()
        .filter_map(|(index, node)| {
            let Event::Access {
                through: Some(loan),
                access: Access::Write | Access::Replace,
                ..
            } = node.event
            else {
                return None;
            };
            let mut through = Some(loan);
            let mut aliases = Vec::new();
            while let Some(id) = through {
                let current = &graph.loans[id.0];
                if id.0 >= first && analysis.live_before[index].contains(&id) && !findings.contains_key(&current.span) {
                    aliases.push(id);
                }
                through = current.parent;
            }
            (!aliases.is_empty()).then_some((index, aliases))
        })
        .collect::<BTreeMap<_, _>>();
    if writers.is_empty() {
        return;
    }

    // ---- Forward effects on reachable paths ----
    let mut pending = writers.keys().copied().collect::<VecDeque<_>>();
    let mut queued = writers.keys().copied().collect::<BTreeSet<_>>();
    let mut incoming = vec![BTreeMap::<(LoanId, &Place), usize>::new(); graph.nodes.len()];
    let mut caller_reads = BTreeMap::new();
    while let Some(index) = pending.pop_front() {
        queued.remove(&index);
        let node = &graph.nodes[index];
        let mut writes = incoming[index].clone();
        writes.retain(|(alias, _), _| !findings.contains_key(&graph.loans[alias.0].span));
        match &node.event {
            Event::Access {
                place,
                access: Access::Read | Access::Move,
                through,
            } => {
                for ((alias, written), &writer) in &writes {
                    if place.overlaps(written) && !uses_loan(graph, *through, *alias) {
                        findings.entry(graph.loans[alias.0].span).or_insert_with(|| {
                            observed_write(graph, writer, (node.span, "this read would see the write"))
                        });
                    }
                }
            }
            Event::Access { place, access, .. } => {
                if *access == Access::Replace {
                    writes.retain(|(_, written), _| !place.contains(written));
                }
                if let Some(aliases) = writers.get(&index) {
                    for alias in aliases {
                        writes.insert((*alias, place), index);
                    }
                }
            }
            Event::Borrow(alias) => {
                writes.retain(|(id, place), _| *id != *alias || caller_storage(graph, place, facts).is_some());
            }
            Event::Nothing => {}
        }
        if node.successors.is_empty() {
            for ((alias, written), &writer) in &writes {
                if let Some(span) = caller_storage(graph, written, facts) {
                    caller_reads.entry(graph.loans[alias.0].span).or_insert_with(|| {
                        observed_write(graph, writer, (span, "the caller can read this storage after return"))
                    });
                }
            }
        }
        for &next in &node.successors {
            let mut changed = false;
            for (&key, &writer) in &writes {
                if let std::collections::btree_map::Entry::Vacant(slot) = incoming[next].entry(key) {
                    slot.insert(writer);
                    changed = true;
                }
            }
            if changed && queued.insert(next) {
                pending.push_back(next);
            }
        }
    }
    for (alias, finding) in caller_reads {
        findings.entry(alias).or_insert(finding);
    }
}

/// Retain the graph operation that performs the write and the later observation that makes it observable.
fn observed_write(graph: &Graph, writer: usize, reader: (Span, &'static str)) -> Finding {
    Finding {
        reason: "a later read of the source would see the write through this alias",
        related: vec![(graph.nodes[writer].span, "this write would reach the source"), reader],
    }
}

/// Only a mutable receiver or checked caller-visible parameter can expose a body-local write after the call.
fn caller_storage(graph: &Graph, place: &Place, facts: &TypeCheckInfo) -> Option<Span> {
    let Root::Binding(root) = &place.root else { return None };
    let permission = graph.permissions.get(&place.root)?;
    let caller_visible = match root.kind {
        SemanticSourceTargetKind::Receiver => permission.writable,
        SemanticSourceTargetKind::Parameter => {
            permission.writable
                && (!permission.transferable
                    || facts
                        .declarations
                        .mut_param_marker(root.declaration_span, &root.declaration_name)
                        == Some(true))
        }
        _ => false,
    };
    caller_visible.then_some(root.declaration_span)
}

/// Follow the checked reborrow chain to distinguish a source read from access through the alias itself.
fn uses_loan(graph: &Graph, mut through: Option<LoanId>, alias: LoanId) -> bool {
    while let Some(id) = through {
        if id == alias {
            return true;
        }
        through = graph.loans[id.0].parent;
    }
    false
}
