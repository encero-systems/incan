//! Value-held loans follow source stores; holder liveness decides how long each dependency remains live.

use super::{Access, BTreeMap, BTreeSet, CanonicalSymbolId, Event, Graph, LoanId, Root, Validated, retain_parents};

/// A checked value store. A whole assignment replaces the destination's holdings; a projected store adds to them.
#[derive(Clone, Debug)]
pub(in crate::typechecker) struct HeldStore {
    /// The binding whose stored value is replaced or extended.
    pub local: CanonicalSymbolId,
    /// Loans created while evaluating this stored value.
    pub loans: BTreeSet<LoanId>,
    /// Existing holders whose current value contributes dependencies at this store.
    pub from: BTreeSet<CanonicalSymbolId>,
    /// Whole-value replacement clears earlier holdings; projected stores accumulate them.
    pub replaces: bool,
}

type Holdings = BTreeMap<CanonicalSymbolId, BTreeSet<LoanId>>;

/// Flow each store's loan set through the real edges. Replacement kills only that path's previous value.
fn holdings(graph: &Graph, validated: &Validated) -> (Vec<Holdings>, Vec<Holdings>) {
    let mut before = vec![Holdings::new(); graph.nodes.len()];
    let mut after = before.clone();
    let mut predecessors = vec![Vec::new(); graph.nodes.len()];
    for &node in &validated.reachable {
        for &successor in &graph.nodes[node].successors {
            predecessors[successor].push(node);
        }
    }
    let mut pending = validated.reachable.clone();
    while let Some(node) = pending.pop_first() {
        let mut input = Holdings::new();
        for &previous in &predecessors[node] {
            for (local, loans) in &after[previous] {
                input.entry(local.clone()).or_default().extend(loans);
            }
        }
        let mut output = input.clone();
        if let Event::Access {
            place,
            access: Access::Replace,
            ..
        } = &graph.nodes[node].event
            && place.projection.is_empty()
            && let Root::Binding(local) = &place.root
        {
            output.remove(local);
        }
        if let Some(store) = graph.held.get(&node) {
            let mut loans = store.loans.clone();
            for source in &store.from {
                loans.extend(input.get(source).into_iter().flatten().copied());
            }
            if store.replaces {
                output.remove(&store.local);
            }
            if !loans.is_empty() {
                output.entry(store.local.clone()).or_default().extend(loans);
            }
        }
        before[node] = input;
        if output != after[node] {
            after[node] = output;
            pending.extend(graph.nodes[node].successors.iter().copied());
        }
    }
    (before, after)
}

/// An access uses the value in its root. A whole replacement only defines it; projections still read their owner.
fn used_root(graph: &Graph, node: usize) -> Option<&CanonicalSymbolId> {
    let place = match &graph.nodes[node].event {
        Event::Access {
            place,
            access: Access::Replace,
            ..
        } if place.projection.is_empty() => return None,
        Event::Access { place, .. } => place,
        Event::Borrow(loan) => &graph.loans[loan.0].source,
        Event::Nothing => return None,
    };
    match &place.root {
        Root::Binding(local) => Some(local),
        Root::Temporary { .. } => None,
    }
}

/// Keep dependencies only while their holders are live. Base loan liveness also uses the value in a borrowed root,
/// so nested holders retain their transitive dependencies without manufacturing a loan or access per use.
pub(super) fn retain(
    graph: &Graph,
    validated: &Validated,
    live_before: &mut [BTreeSet<LoanId>],
    live_after: &mut [BTreeSet<LoanId>],
) -> Vec<Holdings> {
    if graph.held.is_empty() {
        return Vec::new();
    }
    let (held_before, held_after) = holdings(graph, validated);
    let mut before = vec![BTreeSet::<CanonicalSymbolId>::new(); graph.nodes.len()];
    let mut after = before.clone();
    loop {
        let mut changed = false;
        for &node in validated.reachable.iter().rev() {
            let output = graph.nodes[node]
                .successors
                .iter()
                .flat_map(|&successor| before[successor].iter().cloned())
                .collect::<BTreeSet<_>>();
            let mut input = output.clone();
            if let Event::Access {
                place,
                access: Access::Replace,
                ..
            } = &graph.nodes[node].event
                && place.projection.is_empty()
                && let Root::Binding(local) = &place.root
            {
                input.remove(local);
            }
            if let Some(store) = graph.held.get(&node) {
                if store.replaces {
                    input.remove(&store.local);
                }
                if output.contains(&store.local) {
                    input.extend(store.from.iter().cloned());
                }
            }
            if let Some(local) = used_root(graph, node) {
                input.insert(local.clone());
            }
            for loan in &live_before[node] {
                if let Root::Binding(local) = &graph.loans[loan.0].source.root {
                    input.insert(local.clone());
                }
            }
            for (holder, loans) in &held_before[node] {
                if input.contains(holder) {
                    let old = live_before[node].len();
                    live_before[node].extend(loans);
                    retain_parents(&mut live_before[node], validated);
                    changed |= old != live_before[node].len();
                }
            }
            for (holder, loans) in &held_after[node] {
                if output.contains(holder) {
                    let old = live_after[node].len();
                    live_after[node].extend(loans);
                    retain_parents(&mut live_after[node], validated);
                    changed |= old != live_after[node].len();
                }
            }
            changed |= input != before[node] || output != after[node];
            before[node] = input;
            after[node] = output;
        }
        // A newly retained loan must propagate back to its creation, including across stores of other holders.
        for &node in validated.reachable.iter().rev() {
            for &successor in &graph.nodes[node].successors {
                let successors = live_before[successor].clone();
                let old = live_after[node].len();
                live_after[node].extend(successors);
                changed |= old != live_after[node].len();
            }
            let mut input = live_after[node].clone();
            if let Event::Borrow(loan) = graph.nodes[node].event {
                input.remove(&loan);
            }
            let old = live_before[node].len();
            live_before[node].extend(input);
            retain_parents(&mut live_before[node], validated);
            changed |= old != live_before[node].len();
        }
        if !changed {
            break;
        }
    }
    held_before
}
