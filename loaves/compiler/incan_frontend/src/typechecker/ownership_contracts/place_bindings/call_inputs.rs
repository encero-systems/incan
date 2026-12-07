//! Source accesses whose ownership can change the prospective diagnostics of a place binding.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use incan_semantics_core::body_ir::{Body, OwnershipFact};
use incan_semantics_core::{CanonicalSymbolId, IncanInputAccess, SymbolOrigin};

use super::{Access, Analysis, CompileError, Event, Graph, Place, Span, TypeCheckInfo, Unavailable};
use crate::typechecker::ownership_contracts::{InputCallKind, flow};

/// The settled frame fact that can change the access at a source event.
#[derive(Debug, Clone, Copy)]
pub(in crate::typechecker) enum PendingSlot {
    /// A declaration's settled parameter slot, including any receiver.
    Parameter(usize),
    /// A checked binding's authored location in the subject owner's settled body.
    Pattern(Span),
}

/// Exact source event and selected frame slot whose settled access matters.
#[derive(Debug, Clone)]
pub(in crate::typechecker) struct PendingAccess {
    pub(in crate::typechecker) target: CanonicalSymbolId,
    pub(in crate::typechecker) slot: PendingSlot,
    pub(in crate::typechecker) event: usize,
}

/// One body's prospective graph and unpublished warnings, retained until the normal Body IR settlement.
#[derive(Debug, Clone)]
pub struct PendingPlaceChecks {
    pub(in crate::typechecker) owner: Span,
    pub(in crate::typechecker) graph: Graph,
    pub(in crate::typechecker) first: usize,
    pub(in crate::typechecker) accesses: Vec<PendingAccess>,
    pub(in crate::typechecker) warning_spans: BTreeSet<Span>,
}

impl PendingPlaceChecks {
    /// Retain the completed source graph and each exact slot whose access can change a diagnostic.
    pub(super) fn new(
        owner: Span,
        graph: Graph,
        first: usize,
        accesses: Vec<PendingAccess>,
        warning_spans: BTreeSet<Span>,
    ) -> Self {
        Self {
            owner,
            graph,
            first,
            accesses,
            warning_spans,
        }
    }

    /// The authored or published callable declarations whose settled frames are needed by this body.
    pub fn targets(&self) -> impl Iterator<Item = &CanonicalSymbolId> {
        self.accesses.iter().map(|access| &access.target)
    }

    /// Identify this body's staged migration warnings inside its module's normal diagnostics.
    pub fn claims(&self, warning: &CompileError) -> bool {
        warning.stable_code() == Some(super::CODE) && self.warning_spans.contains(&warning.span)
    }

    /// Finish the prospective graph from the selected Body IR frames. Missing frames leave an explicit graph stop.
    pub fn warnings<'a>(
        &self,
        facts: &TypeCheckInfo,
        mut warnings: Vec<CompileError>,
        frame: impl Fn(&CanonicalSymbolId) -> Option<&'a Body>,
    ) -> Vec<CompileError> {
        let pattern_slots: BTreeSet<_> = self
            .accesses
            .iter()
            .filter_map(|pending| match pending.slot {
                PendingSlot::Pattern(span) => Some(span),
                PendingSlot::Parameter(_) => None,
            })
            .collect();
        let patterns = if pattern_slots.is_empty() {
            BTreeMap::new()
        } else {
            frame(&self.graph.owner).map_or_else(BTreeMap::new, |body| {
                crate::body_ir::settled_pattern_accesses(body, &pattern_slots)
            })
        };
        let moves = self
            .accesses
            .iter()
            .filter_map(|access| {
                let taken = match access.slot {
                    PendingSlot::Parameter(slot) => match frame(&access.target)?.params.get(slot)?.input_access {
                        IncanInputAccess::Shared | IncanInputAccess::InferredShared => false,
                        IncanInputAccess::Owned | IncanInputAccess::Inferred => true,
                        IncanInputAccess::Exclusive => return None,
                    },
                    PendingSlot::Pattern(span) => match patterns.get(&span).copied().flatten()? {
                        OwnershipFact::Move => true,
                        OwnershipFact::Unknown => return None,
                        _ => false,
                    },
                };
                Some((access.event, taken))
            })
            .collect::<Vec<_>>();
        let findings = if moves.len() == self.accesses.len() {
            let moved = moves
                .into_iter()
                .filter_map(|(event, taken)| taken.then_some(event))
                .collect();
            flow::analyze_settled_place_bindings(&self.graph, self.first, &moved)
                .map(|analysis| super::migration_findings(&self.graph, &analysis, self.first, facts, &moved))
                .map_err(|fault| Unavailable {
                    span: self.owner,
                    reason: fault.0.into(),
                })
        } else {
            Err(Unavailable {
                span: self.owner,
                reason: "source access needs its settled Body IR fact".into(),
            })
        };
        super::publish(&mut warnings, self.owner, findings);
        warnings
    }
}

/// A noncopyable source needs settlement only if a live loan or a later use can observe its transfer.
pub(super) fn required(graph: &Graph, analysis: &Analysis, facts: &TypeCheckInfo) -> Vec<PendingAccess> {
    let mut accesses = Vec::new();
    for (&span, invocation) in &graph.invocations {
        let Some(call) = facts.protocols.explicit_input_calls.get(&span) else {
            continue;
        };
        if !matches!(call.kind, InputCallKind::Ordinary | InputCallKind::Explicit)
            || !matches!(
                call.callee.origin,
                SymbolOrigin::Module(_) | SymbolOrigin::Package { .. }
            )
        {
            continue;
        }
        let completion = invocation
            .final_accesses
            .last()
            .copied()
            .unwrap_or(invocation.completion_node);
        for argument in &invocation.arguments {
            if argument.access != IncanInputAccess::Inferred || call.parameters[argument.slot].is_mut {
                continue;
            }
            let Some(event) = argument.evaluation.source_node else {
                continue;
            };
            let Event::Access { place, .. } = &graph.nodes[event].event else {
                continue;
            };
            if can_observe_transfer(graph, analysis, completion, place) {
                accesses.push(PendingAccess {
                    target: call.callee.clone(),
                    slot: PendingSlot::Parameter(argument.slot + usize::from(call.receiver.is_some())),
                    event,
                });
            }
        }
    }
    for (&event, &span) in &graph.pattern_reads {
        let Event::Access { place, .. } = &graph.nodes[event].event else {
            continue;
        };
        if can_observe_transfer(graph, analysis, event, place) {
            accesses.push(PendingAccess {
                target: graph.owner.clone(),
                slot: PendingSlot::Pattern(span),
                event,
            });
        }
    }
    accesses
}

/// Avoid requesting source settlement where observing and transferring this value have the same outcome.
fn can_observe_transfer(graph: &Graph, analysis: &Analysis, event: usize, source: &Place) -> bool {
    analysis.live_after[event]
        .iter()
        .any(|loan| graph.loans[loan.0].source.overlaps(source))
        || used_after(graph, event, source)
}

/// Find a reachable use of the current value. A whole replacement ends the old value on that path.
fn used_after(graph: &Graph, completion: usize, source: &Place) -> bool {
    let mut pending = VecDeque::from_iter(graph.nodes[completion].successors.iter().copied());
    let mut visited = BTreeSet::new();
    while let Some(node) = pending.pop_front() {
        if !visited.insert(node) {
            continue;
        }
        let step = &graph.nodes[node];
        match &step.event {
            Event::Access {
                place,
                access: Access::Replace,
                ..
            } if place.contains(source) => continue,
            Event::Access { place, .. } if place.overlaps(source) => return true,
            Event::Borrow(loan) if graph.loans[loan.0].source.overlaps(source) => return true,
            _ => {}
        }
        pending.extend(&step.successors);
    }
    false
}
