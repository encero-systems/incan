//! Project checked dependent-value lifetimes onto executable statement boundaries.

use std::collections::{BTreeMap, BTreeSet};

use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan};

use super::{CheckedInputBody, CheckedStaticStorage, flow};
use crate::typechecker::{ResolvedType, TypeCheckInfo};

/// Index the checked graph only for frames in which a stored closure carries captured loans.
pub(super) struct StorageEnds<'a> {
    graph: &'a flow::Graph,
    analysis: &'a flow::Analysis,
    points: BTreeMap<usize, Vec<usize>>,
    owners: BTreeMap<flow::LoanId, Vec<&'a CanonicalSymbolId>>,
    predecessors: Vec<Vec<usize>>,
}

impl<'a> StorageEnds<'a> {
    /// Index nodes by source position and reverse the checked storage relation for inline closure captures.
    /// Ordinary view dependencies alone do not authorize early release of their containing storage.
    pub(super) fn new(graph: &'a flow::Graph, analysis: &'a flow::Analysis) -> Self {
        let mut owners: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for (binding, loans) in &graph.dependent_locals {
            for loan in loans {
                let capture = graph.closures.get(&graph.loans[loan.0].span);
                if !analysis.snapshot_captures.contains(loan)
                    && capture.is_some_and(|closure| {
                        closure.local.is_none() && closure.loans.iter().any(|(_, captured)| captured == loan)
                    })
                {
                    owners.entry(*loan).or_default().push(binding);
                }
            }
        }
        Self::with_owners(graph, analysis, owners)
    }

    /// Static readers and local Callables that retain them own their cursors until the last dependent use. Retained
    /// ordinary views still follow the existing executable input proof and do not acquire this release authority.
    fn static_readers(graph: &'a flow::Graph, analysis: &'a flow::Analysis, facts: &TypeCheckInfo) -> Self {
        let mut owners: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for (binding, loans) in &graph.dependent_locals {
            let lazy = facts.resolved_write_type(binding.declaration_span, &binding.declaration_name).is_some_and(|ty| {
                ty.iterator_item_type().is_some() || matches!(ty, ResolvedType::Function(..))
                    || matches!(ty, ResolvedType::Generic(name, _) if incan_lang::lang::types::collections::from_str(name)
                        == Some(incan_lang::lang::types::collections::CollectionTypeId::Generator))
            });
            if lazy {
                for loan in loans {
                    if matches!(&graph.loans[loan.0].source.root, flow::Root::Binding(root)
                        if root.kind == incan_semantics_core::SemanticSourceTargetKind::Static)
                    {
                        owners.entry(*loan).or_default().push(binding);
                    }
                }
            }
        }
        Self::with_owners(graph, analysis, owners)
    }

    /// Index source coordinates and reverse edges once for either validated lifetime projection.
    fn with_owners(
        graph: &'a flow::Graph,
        analysis: &'a flow::Analysis,
        owners: BTreeMap<flow::LoanId, Vec<&'a CanonicalSymbolId>>,
    ) -> Self {
        let mut points: BTreeMap<_, Vec<_>> = BTreeMap::new();
        let mut predecessors = Vec::new();
        if !owners.is_empty() {
            predecessors.resize_with(graph.nodes.len(), Vec::new);
            for (index, node) in graph.nodes.iter().enumerate() {
                points.entry(node.span.start).or_default().push(index);
                for &successor in &node.successors {
                    predecessors[successor].push(index);
                }
            }
        }
        Self {
            graph,
            analysis,
            points,
            owners,
            predecessors,
        }
    }

    /// End storage on a branch that does not retain the loan, before it accesses the original owner.
    fn before(&self, span: HirSourceSpan) -> BTreeSet<&'a CanonicalSymbolId> {
        let mut ending = BTreeSet::new();
        let mut live_on_entry = BTreeSet::new();
        for index in self.in_span(span) {
            let before = &self.analysis.live_before[index];
            for &predecessor in &self.predecessors[index] {
                if contains(span, self.graph.nodes[predecessor].span) {
                    continue;
                }
                live_on_entry.extend(before.iter().copied());
                for loan in self.analysis.live_after[predecessor].difference(before) {
                    self.add_owners(*loan, &mut ending);
                }
            }
        }
        self.finish(ending, &live_on_entry)
    }

    /// End storage after the enclosing evaluation only when a dependency ends there and every exit leaves
    /// all of the binding's dependencies dead. A loop backedge counts as a successor like any other.
    fn after(&self, span: HirSourceSpan) -> BTreeSet<&'a CanonicalSymbolId> {
        let mut ending = BTreeSet::new();
        let mut live_on_exit = BTreeSet::new();
        for index in self.in_span(span) {
            let node = &self.graph.nodes[index];
            let after = &self.analysis.live_after[index];
            let before = &self.analysis.live_before[index];
            for loan in before.difference(after) {
                self.add_owners(*loan, &mut ending);
            }
            if let flow::Event::Borrow(loan) = node.event
                && !after.contains(&loan)
            {
                self.add_owners(loan, &mut ending);
            }
            for &successor in &node.successors {
                if !contains(span, self.graph.nodes[successor].span) {
                    live_on_exit.extend(self.analysis.live_before[successor].iter().copied());
                }
            }
        }
        self.finish(ending, &live_on_exit)
    }

    /// Select operations belonging to the enclosing source evaluation.
    fn in_span(&self, span: HirSourceSpan) -> impl Iterator<Item = usize> + '_ {
        self.points
            .range(span.start..span.end)
            .flat_map(|(_, nodes)| nodes.iter().copied())
            .filter(move |&index| contains(span, self.graph.nodes[index].span))
    }

    /// A carrier ends only when all of its retained loans are dead on the selected boundary.
    fn finish(
        &self,
        mut ending: BTreeSet<&'a CanonicalSymbolId>,
        live: &BTreeSet<flow::LoanId>,
    ) -> BTreeSet<&'a CanonicalSymbolId> {
        ending.retain(|binding| {
            self.graph.dependent_locals[*binding]
                .iter()
                .all(|loan| !live.contains(loan))
        });
        ending
    }

    /// Select only owners whose stored representation can still hold this checked source loan.
    fn add_owners(&self, loan: flow::LoanId, ending: &mut BTreeSet<&'a CanonicalSymbolId>) {
        if let Some(owners) = self.owners.get(&loan) {
            ending.extend(owners.iter().copied());
        }
    }
}

/// Original byte coordinates and vocabulary expansion must agree before one operation belongs to a statement.
fn contains(span: HirSourceSpan, site: HirSourceSpan) -> bool {
    span.start <= site.start && site.end <= span.end && site.expansion == span.expansion
}

impl<'a> CheckedInputBody<'a> {
    /// Give lowering the owned source bindings whose loans end at the selected evaluation boundary.
    pub(crate) fn storage_ends(&self, span: HirSourceSpan, before: bool) -> BTreeSet<&'a CanonicalSymbolId> {
        if before {
            self.storage_ends.before(span)
        } else {
            self.storage_ends.after(span)
        }
    }
}

impl TypeCheckInfo {
    /// Select only the current revision's exact static-reader owner and settled liveness. This grants storage
    /// lifetimes and consuming captures alone, so a source-only graph never becomes an executable input ABI.
    pub(crate) fn checked_static_storage(&self, owner: &CanonicalSymbolId) -> Option<CheckedStaticStorage<'_>> {
        let flow = self.protocols.static_reader_flows.get(owner)?;
        if &flow.graph.owner != owner || !flow.analysis.settles(&flow.graph) {
            return None;
        }
        Some(CheckedStaticStorage {
            storage_ends: StorageEnds::static_readers(&flow.graph, &flow.analysis, self),
        })
    }
}

impl<'a> CheckedStaticStorage<'a> {
    /// Transfer an owned reader into a local Callable only when the validated capture graph records that move.
    /// Capturing it makes the Callable FnOnce; argument ABI and authored ownership modes remain unchanged.
    pub(crate) fn capture_transfers(&self, span: HirSourceSpan) -> impl Iterator<Item = &'a CanonicalSymbolId> + 'a {
        let graph = self.storage_ends.graph;
        graph.closures.get(&span).into_iter().flat_map(move |closure| closure.reads.iter().filter_map(move |(capture, index)| {
            matches!(&graph.nodes[*index].event, flow::Event::Access { place, access: flow::Access::Move, through: None }
                if place.projection.is_empty() && matches!(&place.root, flow::Root::Binding(root) if root == capture))
                .then_some(capture)
        }))
    }

    /// Give Body IR the owning reader bindings that finish on this exact source evaluation boundary.
    pub(crate) fn storage_ends(&self, span: HirSourceSpan, before: bool) -> BTreeSet<&'a CanonicalSymbolId> {
        if before {
            self.storage_ends.before(span)
        } else {
            self.storage_ends.after(span)
        }
    }
}
