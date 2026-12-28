//! Keep the transfer origin of an owned capture attached to the environment that now owns it.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use super::{Access, ClosureCaptures, Event, Graph, InvalidGraph, Root, State};
use incan_semantics_core::{CanonicalSymbolId, IncanInputAccess, SemanticSourceTargetKind};

/// Index owned environment passes once per analysis from existing capture and invocation links. Both links already
/// survive record replay; no second transfer record or source-span search supplies ownership authority.
pub(super) fn environment_transfers(graph: &Graph) -> BTreeMap<usize, &ClosureCaptures> {
    if graph.closures.is_empty() {
        return BTreeMap::new();
    }
    let locals: BTreeMap<_, _> = graph
        .closures
        .values()
        .filter_map(|closure| closure.local.as_ref().map(|local| (local, closure)))
        .collect();
    graph
        .invocations
        .values()
        .flat_map(|invocation| &invocation.arguments)
        .filter_map(|argument| {
            if argument.access != IncanInputAccess::Owned {
                return None;
            }
            let source = argument.source.as_ref()?;
            let Root::Binding(local) = &source.root else {
                return None;
            };
            if !source.projection.is_empty() {
                return None;
            }
            let node = argument.evaluation.source_node?;
            let closure = locals.get(local)?;
            matches!(&graph.nodes.get(node)?.event,
            Event::Access { place, access: Access::Move, through: None } if place == source)
            .then_some((node, *closure))
        })
        .collect()
}

/// Index callable bindings and moved captures from the graph's authenticated invocation and construction records.
/// Ordinary argument moves may still be provisional, so only these owners retain transfer conflicts in the ordinary
/// alias profile. The index borrows identities, visits each current call and capture read once, and owns no payload.
pub(super) fn ordinary_transfer_bindings(graph: &Graph) -> Result<BTreeSet<&CanonicalSymbolId>, InvalidGraph> {
    let mut bindings = BTreeSet::new();

    // ---- Captured storage ----
    for closure in graph.closures.values() {
        bindings.extend(closure.local.as_ref());
        for (_, node) in &closure.reads {
            let event = &graph
                .nodes
                .get(*node)
                .ok_or(InvalidGraph("closure capture read is outside its body"))?
                .event;
            if let Event::Access {
                place,
                access: Access::Move,
                through: None,
            } = event
                && let Root::Binding(identity) = &place.root
            {
                bindings.insert(identity);
            }
        }
    }

    // ---- Invoked callable values ----
    for invocation in graph.invocations.values() {
        if matches!(
            invocation.callee.kind,
            SemanticSourceTargetKind::Local | SemanticSourceTargetKind::Parameter | SemanticSourceTargetKind::Receiver
        ) {
            bindings.insert(&invocation.callee);
        }
    }
    Ok(bindings)
}

impl State {
    /// A capture already moved into this environment follows its next owner. Reinitialized outer storage has no
    /// such origin and is left alone. This changes provenance only: the set of unavailable places stays identical.
    pub(super) fn transfer_capture_origins(&mut self, graph: &Graph, closure: &ClosureCaptures, node: usize) {
        for (_, origin) in &closure.reads {
            let Event::Access {
                place,
                access: Access::Move,
                ..
            } = &graph.nodes[*origin].event
            else {
                continue;
            };
            if self.moved.get(place).is_some_and(|origins| origins.contains(origin)) {
                let Some(origins) = Rc::make_mut(&mut self.moved).get_mut(place) else {
                    continue;
                };
                origins.remove(origin);
                origins.insert(node);
            }
        }
    }
}
