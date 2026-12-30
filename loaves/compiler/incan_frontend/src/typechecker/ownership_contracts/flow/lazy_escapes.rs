//! A lazy reader leaves its body only with storage that outlives the body.
//!
//! A generator or iterator built over a local list reads the list in place, through a loan, unless building it is
//! the list's last use: then the list moves into it. A reader that holds such a loan when it is returned or yielded
//! would read the local after the body ends, so that exit is refused. One built at the list's last use holds no loan
//! once lowered and leaves freely, as it does today.

use super::{BTreeMap, BTreeSet, CanonicalSymbolId, Conflict, ConflictKind, Event, Graph, LoanId, Root, Validated};
use incan_semantics_core::SemanticSourceTargetKind;

/// One exit of a lazy reader from its body: the node of a `return` or `yield` of the local that holds it.
#[derive(Clone, Debug)]
pub(in crate::typechecker) struct LazyEscape {
    /// The graph node where the reader leaves the body.
    pub node: usize,
    /// The local whose value leaves.
    pub holder: CanonicalSymbolId,
    /// Whether the reader is yielded onward rather than returned.
    pub yielded: bool,
}

/// Refuse each exit whose reader still holds a loan of a local. Each held loan is traced to the loan that first
/// borrowed its storage; a local that is used again after that borrow, or borrowed in part, stays borrowed.
pub(super) fn conflicts(
    graph: &Graph,
    validated: &Validated,
    held_before: &[BTreeMap<CanonicalSymbolId, BTreeSet<LoanId>>],
) -> Vec<Conflict> {
    let mut conflicts = Vec::new();
    for escape in &graph.lazy_escapes {
        if !validated.reachable.contains(&escape.node) {
            continue;
        }
        // A local bound to a reader keeps its loans as a dependent local; one a value stored the reader into holds
        // them in the flow's holdings at this node.
        let stored = held_before.get(escape.node).and_then(|held| held.get(&escape.holder));
        let bound = graph.dependent_locals.get(&escape.holder);
        let roots = stored
            .into_iter()
            .flatten()
            .chain(bound.into_iter().flatten())
            .map(|&loan| first_borrow(graph, loan))
            .collect::<BTreeSet<_>>();
        for root in roots {
            let borrowed = &graph.loans[root.0];
            let Root::Binding(source) = &borrowed.source.root else {
                continue;
            };
            if !ends_with_body(graph, source) {
                continue;
            }
            // A returned reader's body ends at the exit; a yielded one's body resumes after it and may use the local.
            let stop = (!escape.yielded).then_some(escape.node);
            let used = later_use(graph, root, source, stop);
            if used.is_some() || !borrowed.source.projection.is_empty() {
                conflicts.push(Conflict {
                    node: escape.node,
                    kind: ConflictKind::Escapes(root, used),
                });
            }
        }
    }
    conflicts
}

/// Whether a binding's storage ends when the body does: a local, or a parameter the body owns. A caller-visible
/// parameter's storage is the caller's, which the result declares as its dependency.
fn ends_with_body(graph: &Graph, source: &CanonicalSymbolId) -> bool {
    match source.kind {
        SemanticSourceTargetKind::Local => true,
        SemanticSourceTargetKind::Parameter => graph
            .permissions
            .get(&Root::Binding(source.clone()))
            .is_some_and(|permission| permission.transferable && !permission.caller_visible),
        _ => false,
    }
}

/// The loan at the top of `loan`'s ancestry: the borrow of the storage itself.
pub(in crate::typechecker) fn first_borrow(graph: &Graph, loan: LoanId) -> LoanId {
    let mut current = loan;
    while let Some(parent) = graph.loans.get(current.0).and_then(|held| held.parent) {
        current = parent;
    }
    current
}

/// The node where `root`'s borrow is taken: its own borrow event when the flow records one, otherwise the first
/// event that reads through the loan or a loan taken from it, otherwise the first event inside the loan's span. A
/// lazy reader's loan is often recorded with the reader's construction rather than as a borrow of its own.
fn creation(graph: &Graph, root: LoanId) -> Option<usize> {
    let loan = graph.loans.get(root.0)?;
    graph
        .nodes
        .iter()
        .position(|node| matches!(node.event, Event::Borrow(borrowed) if borrowed == root))
        .or_else(|| {
            graph.nodes.iter().position(|node| {
                matches!(node.event, Event::Access { through: Some(through), .. } if derives_from(graph, through, root))
            })
        })
        .or_else(|| {
            graph
                .nodes
                .iter()
                .position(|node| loan.span.start <= node.span.start && node.span.end <= loan.span.end)
        })
}

/// Whether `loan` is `root` or derives from it.
fn derives_from(graph: &Graph, loan: LoanId, root: LoanId) -> bool {
    first_borrow(graph, loan) == root
}

/// The first node after `root`'s borrow, on any path including a loop's next turn, that uses `source` other than
/// through `root`: a read, write, move or new borrow of it, or the same borrow made again. Such a use means the borrow
/// was not the local's last use, so the reader borrows the local instead of taking it. The search stops at `stop`,
/// a `return` exit: what the exit does with the reader's loans is the leaving, not a later use. A `yield` exit has no
/// stop, because the body resumes after it.
fn later_use(graph: &Graph, root: LoanId, source: &CanonicalSymbolId, stop: Option<usize>) -> Option<usize> {
    let created = creation(graph, root)?;
    let mut pending = graph.nodes[created].successors.clone();
    let mut visited = BTreeSet::new();
    while let Some(index) = pending.pop() {
        if !visited.insert(index) {
            continue;
        }
        let node = &graph.nodes[index];
        let uses = match &node.event {
            Event::Access { place, through, .. } => {
                matches!(&place.root, Root::Binding(root_local) if root_local == source)
                    && !through.is_some_and(|through| derives_from(graph, through, root))
            }
            Event::Borrow(loan) => {
                *loan == root
                    || (matches!(&graph.loans[loan.0].source.root, Root::Binding(root_local) if root_local == source)
                        && !derives_from(graph, *loan, root))
            }
            Event::Nothing => false,
        };
        if uses {
            return Some(index);
        }
        if Some(index) != stop {
            pending.extend(node.successors.iter().copied());
        }
    }
    None
}
