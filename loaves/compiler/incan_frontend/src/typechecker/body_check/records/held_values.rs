//! Typed holder stores travel beside positional graph rows and are rebound before ownership results are consumed.

use super::{BodyLocal, NodeBindingError, Positions, span_of};
use crate::typechecker::ownership_contracts::{InputFlow, flow};
use internal_models_native::CheckedHeldStore;
use std::collections::BTreeSet;

/// Project graph event and declaration identities without flattening loan sets into generic token rows.
pub(super) fn project(positions: &Positions, local: &BodyLocal) -> Result<Vec<CheckedHeldStore>, NodeBindingError> {
    let mut facts = Vec::new();
    for (owner, input) in &local.protocols.explicit_input_flow {
        let (InputFlow::Checked { graph, .. } | InputFlow::Invalid { graph, .. }) = input else {
            continue;
        };
        let anchor = positions.nodes.anchor(span_of(owner))?.path;
        for (&node, store) in &graph.held {
            let mut sources = store
                .from
                .iter()
                .map(|source| positions.identity(source))
                .collect::<Result<Vec<_>, _>>()?;
            sources.sort();
            facts.push(CheckedHeldStore {
                graph: anchor.clone(),
                node: node.try_into().map_err(|_| NodeBindingError::MissingNode)?,
                holder: positions.identity(&store.local)?,
                replaces: store.replaces,
                loans: store
                    .loans
                    .iter()
                    .map(|loan| loan.0.try_into().map_err(|_| NodeBindingError::MissingNode))
                    .collect::<Result<_, _>>()?,
                sources,
            });
        }
    }
    facts.sort_by(|left, right| (&left.graph, left.node).cmp(&(&right.graph, right.node)));
    Ok(facts)
}

/// Require the canonical event order before selecting each graph's contiguous store slice.
pub(super) fn validate(facts: &[CheckedHeldStore]) -> Result<(), NodeBindingError> {
    if facts
        .windows(2)
        .any(|pair| (&pair[0].graph, pair[0].node) >= (&pair[1].graph, pair[1].node))
    {
        return Err(NodeBindingError::MissingNode);
    }
    Ok(())
}

/// Bind only this graph's typed store fields before its single ownership analysis.
pub(super) fn restore_graph(
    positions: &Positions,
    graph: &mut flow::Graph,
    anchor: &str,
    facts: &[CheckedHeldStore],
) -> Result<(), NodeBindingError> {
    let first = facts.partition_point(|fact| fact.graph.as_str() < anchor);
    let end = first + facts[first..].partition_point(|fact| fact.graph == anchor);
    for fact in &facts[first..end] {
        let node = usize::try_from(fact.node).map_err(|_| NodeBindingError::MissingNode)?;
        let holder = positions.canonical(&fact.holder)?;
        let sources = fact
            .sources
            .iter()
            .map(|source| positions.canonical(source))
            .collect::<Result<BTreeSet<_>, _>>()?;
        let loans = fact
            .loans
            .iter()
            .map(|&loan| {
                usize::try_from(loan)
                    .map(flow::LoanId)
                    .map_err(|_| NodeBindingError::MissingNode)
            })
            .collect::<Result<BTreeSet<_>, _>>()?;
        if node >= graph.nodes.len()
            || !graph.permissions.contains_key(&flow::Root::Binding(holder.clone()))
            || sources
                .iter()
                .any(|source| !graph.permissions.contains_key(&flow::Root::Binding(source.clone())))
            || loans.iter().any(|loan| loan.0 >= graph.loans.len())
            || sources.len() != fact.sources.len()
            || loans.len() != fact.loans.len()
            || fact.sources.windows(2).any(|pair| pair[0] >= pair[1])
            || fact.loans.windows(2).any(|pair| pair[0] >= pair[1])
            || graph.held.contains_key(&node)
        {
            return Err(NodeBindingError::MissingNode);
        }
        graph.held.insert(
            node,
            flow::HeldStore {
                local: holder,
                loans,
                from: sources,
                replaces: fact.replaces,
            },
        );
    }
    Ok(())
}

/// Reject stores for absent or unavailable graphs; every typed event must have been consumed exactly once.
pub(super) fn finish(local: &BodyLocal, facts: &[CheckedHeldStore]) -> Result<(), NodeBindingError> {
    let restored = local
        .protocols
        .explicit_input_flow
        .values()
        .map(|input| match input {
            InputFlow::Checked { graph, .. } | InputFlow::Invalid { graph, .. } => graph.held.len(),
            InputFlow::Unavailable(_) => 0,
        })
        .sum::<usize>();
    if restored != facts.len() {
        return Err(NodeBindingError::MissingNode);
    }
    Ok(())
}
