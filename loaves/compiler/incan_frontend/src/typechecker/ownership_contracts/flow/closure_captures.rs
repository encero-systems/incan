//! Checked reads and reborrows that initialize a closure environment.

use super::{
    Access, BTreeSet, CanonicalSymbolId, Conflict, ConflictKind, Event, Graph, InvalidGraph, LoanId, LoanKind, Root,
};

/// The reads and loans retained when a closure is built. A captured alias reborrows its existing loan, which the
/// closure's invocation uses whether the closure is passed directly or bound to a local first.
#[derive(Debug, Clone)]
pub(in crate::typechecker) struct ClosureCaptures {
    /// The binding when a closure is declared as a local. Inline closures have no destination binding.
    pub local: Option<CanonicalSymbolId>,
    /// The captured declarations, in the checker's capture order.
    pub captures: Vec<CanonicalSymbolId>,
    /// The declaration and loan for each borrowed capture.
    pub loans: Vec<(CanonicalSymbolId, LoanId)>,
    /// The declaration and construction access for each captured owned value, including transfers.
    pub reads: Vec<(CanonicalSymbolId, usize)>,
    /// Direct read-only loans whose owners can be captured by value if a later change overlaps the loan.
    pub snapshot_candidates: Vec<LoanId>,
}

/// Each capture is either a retained loan or one read at the closure itself. The retained links are
/// validated here; they are never recovered from spans.
pub(super) fn validate_closures(graph: &Graph) -> Result<(), InvalidGraph> {
    for (span, closure) in &graph.closures {
        if let Some(local) = &closure.local {
            if local.kind != incan_semantics_core::SemanticSourceTargetKind::Local {
                return Err(InvalidGraph("closure is not bound to a local"));
            }
            if graph.local_loans.contains_key(local) {
                return Err(InvalidGraph("closure local holds a loan its closure does not record"));
            }
        }
        let candidates = closure.snapshot_candidates.iter().copied().collect::<BTreeSet<_>>();
        if candidates.len() != closure.snapshot_candidates.len()
            || candidates
                .iter()
                .any(|id| !closure.loans.iter().any(|(_, loan)| loan == id))
            || (closure.local.is_none() && !candidates.is_empty())
        {
            return Err(InvalidGraph(
                "closure snapshot candidate is not a retained local capture",
            ));
        }
        let mut covered = BTreeSet::new();

        for (capture, id) in &closure.loans {
            let loan = graph.loans.get(id.0).ok_or(InvalidGraph("closure loan is unknown"))?;
            let root = match &loan.source.root {
                Root::Binding(root) => Some(root),
                Root::DeferredEnvironment { owner, .. } if owner == &graph.owner => None,
                _ => return Err(InvalidGraph("closure loan borrows a bounded temporary")),
            };
            // A captured alias is reborrowed through its own loan; a direct capture is borrowed whole.
            let source_matches = match loan.parent {
                Some(parent) => {
                    graph.local_loans.get(capture) == Some(&parent)
                        || graph
                            .dependent_locals
                            .get(capture)
                            .is_some_and(|dependencies| dependencies.contains(&parent))
                }
                None => loan.source.projection.is_empty() && root == Some(capture),
            };
            if !closure.captures.contains(capture) || !source_matches {
                return Err(InvalidGraph("closure loan borrows no captured place"));
            }
            let valid_access = match loan.kind {
                LoanKind::Shared => !loan.writable,
                LoanKind::Exclusive => {
                    loan.writable
                        && loan.parent.is_some_and(|parent| {
                            graph.local_loans.get(capture) == Some(&parent)
                                && graph.loans.get(parent.0).is_some_and(|parent| {
                                    parent.kind == LoanKind::Exclusive
                                        && parent.writable
                                        && parent.source == loan.source
                                })
                        })
                }
            };
            if loan.span != *span || !valid_access {
                return Err(InvalidGraph("closure loan differs from its captured borrow"));
            }
            if candidates.contains(id) && (loan.parent.is_some() || loan.kind != LoanKind::Shared) {
                return Err(InvalidGraph(
                    "closure snapshot candidate is not a direct shared capture",
                ));
            }
            covered.insert(capture.clone());
        }
        for (capture, index) in &closure.reads {
            let node = graph
                .nodes
                .get(*index)
                .ok_or(InvalidGraph("closure capture read is outside callable"))?;
            let Event::Access {
                place,
                access: Access::Read | Access::Move,
                through,
            } = &node.event
            else {
                return Err(InvalidGraph("closure capture is not a read"));
            };
            let Root::Binding(source) = &place.root else {
                return Err(InvalidGraph("closure capture reads a bounded temporary"));
            };
            let source_matches = match through {
                Some(parent) => {
                    graph.local_loans.get(capture) == Some(parent)
                        && graph.loans.get(parent.0).is_some_and(|loan| loan.source == *place)
                }
                None => place.projection.is_empty() && capture == source,
            };
            // An owned dependent value moves together with its already validated source loans. Those loans cover
            // its dependencies, while this read transfers the distinct owner; an ordinary duplicate read stays invalid.
            let transfers_dependencies = transfers_dependencies(graph, closure, capture, &node.event);
            if node.span != *span
                || !source_matches
                || !closure.captures.contains(capture)
                || (!covered.insert(capture.clone()) && !transfers_dependencies)
            {
                return Err(InvalidGraph("closure capture read differs from its capture"));
            }
        }
        if covered.len() != closure.captures.len() {
            return Err(InvalidGraph("closure capture has neither a read nor a loan"));
        }
    }
    Ok(())
}

/// A consumed capture may transfer its distinct owner together with inherited loans. A duplicate owner read is
/// permitted only when those loans have already been validated against that exact captured value.
fn transfers_dependencies(
    graph: &Graph,
    closure: &ClosureCaptures,
    capture: &CanonicalSymbolId,
    event: &Event,
) -> bool {
    if !matches!(
        event,
        Event::Access {
            access: Access::Move,
            ..
        }
    ) {
        return false;
    }
    let mut inherited = false;
    for (_, id) in closure.loans.iter().filter(|(binding, _)| binding == capture) {
        inherited = true;
        if !graph.loans[id.0].parent.is_some_and(|parent| {
            graph
                .dependent_locals
                .get(capture)
                .is_some_and(|dependencies| dependencies.contains(&parent))
        }) {
            return false;
        }
    }
    inherited
}

/// A cloneable owned capture can keep a snapshot if an outstanding loan would prevent changing the source.
/// The original loan origin remains a shared read. Its deferred uses no longer access the original storage.
pub(super) fn settle_snapshots(
    graph: &Graph,
    conflicts: &mut BTreeSet<Conflict>,
    live_before: &mut [BTreeSet<LoanId>],
    live_after: &mut [BTreeSet<LoanId>],
) -> BTreeSet<LoanId> {
    if conflicts.is_empty() {
        return BTreeSet::new();
    }
    let candidates = graph
        .closures
        .values()
        .flat_map(|closure| closure.snapshot_candidates.iter().copied())
        .collect::<BTreeSet<_>>();
    let snapshots = conflicts
        .iter()
        .filter_map(|conflict| match conflict.kind {
            ConflictKind::ActiveLoan(id) if candidates.contains(&id) => Some(id),
            _ => None,
        })
        .collect::<BTreeSet<_>>();
    if snapshots.is_empty() {
        return snapshots;
    }
    conflicts.retain(|conflict| {
        !matches!(conflict.kind, ConflictKind::ActiveLoan(id) if snapshots.contains(&id))
            && !matches!(graph.nodes[conflict.node].event,
                Event::Access { through: Some(id), .. } if snapshots.contains(&id))
    });
    for live in live_before.iter_mut().chain(live_after) {
        live.retain(|id| !snapshots.contains(id));
    }
    snapshots
}
