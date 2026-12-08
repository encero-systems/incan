//! Source accesses whose ownership can change the prospective diagnostics of a place binding.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use incan_semantics_core::body_ir::{Body, OwnershipFact};
use incan_semantics_core::{CanonicalSymbolId, IncanInputAccess, SymbolOrigin};

use super::{Access, Analysis, CompileError, Event, Graph, Place, Span, TypeCheckInfo, Unavailable};
use crate::typechecker::ownership_contracts::{InputCallKind, InputFlow, flow, report};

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
        let findings = if let Ok(moved) = settled_moves(&self.graph.owner, &self.accesses, &frame) {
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

/// Read each selected parameter or pattern's actual access from its one settled representation.
fn settled_moves<'a, 'checks>(
    owner: &CanonicalSymbolId,
    accesses: &'checks [PendingAccess],
    frame: impl Fn(&CanonicalSymbolId) -> Option<&'a Body>,
) -> Result<BTreeSet<usize>, &'checks PendingAccess> {
    let pattern_slots = accesses
        .iter()
        .filter_map(|pending| match pending.slot {
            PendingSlot::Pattern(span) => Some(span),
            PendingSlot::Parameter(_) => None,
        })
        .collect::<BTreeSet<_>>();
    let patterns = if pattern_slots.is_empty() {
        BTreeMap::new()
    } else {
        frame(owner).map_or_else(BTreeMap::new, |body| {
            crate::body_ir::settled_pattern_accesses(body, &pattern_slots)
        })
    };
    let mut moves = BTreeSet::new();
    for access in accesses {
        let takes = match access.slot {
            PendingSlot::Parameter(slot) => match frame(&access.target)
                .and_then(|body| body.params.get(slot))
                .map(|parameter| parameter.input_access)
            {
                Some(IncanInputAccess::Shared | IncanInputAccess::InferredShared) => false,
                Some(IncanInputAccess::Owned | IncanInputAccess::Inferred) => true,
                _ => return Err(access),
            },
            PendingSlot::Pattern(span) => match patterns.get(&span).copied().flatten() {
                Some(OwnershipFact::Move) => true,
                Some(OwnershipFact::Unknown) | None => return Err(access),
                Some(_) => false,
            },
        };
        if takes {
            moves.insert(access.event);
        }
    }
    Ok(moves)
}

impl TypeCheckInfo {
    /// Only call owners needed to settle a place alias's access are required on a check-only request.
    pub fn required_place_alias_targets(&self) -> impl Iterator<Item = &CanonicalSymbolId> {
        self.checked_alias_graphs()
            .flat_map(|graph| graph.pending_alias_accesses.iter().map(|access| &access.target))
    }

    /// Refuse a transfer that invalidates a local alias or whose selected frame is unavailable.
    pub fn place_alias_refusals<'a>(
        &self,
        frame: impl Fn(&CanonicalSymbolId) -> Option<&'a Body>,
    ) -> Vec<CompileError> {
        let mut errors = Vec::new();
        for graph in self.checked_alias_graphs() {
            let moves = match settled_moves(&graph.owner, &graph.pending_alias_accesses, &frame) {
                Ok(moves) => moves,
                Err(access) => {
                    errors.push(
                        CompileError::type_error(
                            format!(
                                "Cannot establish this local borrow: selected access for '{}' is unavailable",
                                access.target.declaration_name
                            ),
                            graph.nodes[access.event].span,
                        )
                        .with_stable_code("INCAN-T0126"),
                    );
                    continue;
                }
            };
            if moves.is_empty() {
                continue;
            }
            match flow::analyze_alias_accesses(graph, &moves) {
                Ok(analysis) => errors.extend(report::conflicts(graph, &analysis, self)),
                Err(fault) => errors.push(
                    CompileError::type_error(
                        format!("Cannot establish this local borrow: {}", fault.0),
                        graph.owner.declaration_span,
                    )
                    .with_stable_code("INCAN-T0126"),
                ),
            }
        }
        errors
    }

    /// Reuse the checked graph kept by the owning body without retaining a second copy for diagnostics.
    fn checked_alias_graphs(&self) -> impl Iterator<Item = &Graph> {
        self.protocols
            .explicit_input_flow
            .values()
            .filter_map(|output| match output {
                InputFlow::Checked { graph, .. } if !graph.pending_alias_accesses.is_empty() => Some(graph),
                _ => None,
            })
    }
}

/// Keep only deferred accesses which overlap a place declared as an actual local loan.
pub(in crate::typechecker::ownership_contracts) fn required_alias_accesses(
    graph: &Graph,
    analysis: &Analysis,
    facts: &TypeCheckInfo,
) -> Vec<PendingAccess> {
    if graph.local_loans.is_empty() {
        return Vec::new();
    }
    required(graph, analysis, facts)
        .into_iter()
        .filter(|access| {
            let Event::Access { place, .. } = &graph.nodes[access.event].event else {
                return false;
            };
            graph
                .local_loans
                .values()
                .any(|loan| graph.loans[loan.0].source.overlaps(place))
        })
        .collect()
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
            let Event::Access {
                place,
                through,
                access: Access::Read,
            } = &graph.nodes[event].event
            else {
                continue;
            };
            if (graph.ordinary_place_aliases && through.is_some())
                || can_observe_transfer(graph, analysis, completion, place)
            {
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
