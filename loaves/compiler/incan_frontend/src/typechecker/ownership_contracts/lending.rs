//! Place relations shared by the source ownership graph and executable lending.

use std::collections::BTreeMap;

use incan_semantics_core::{CanonicalSymbolId, body_ir as bir};

use super::{InputFlow, TypeCheckInfo, flow};

/// One storage step whose exact identity can prove disjointness.
pub(super) enum ProjectionKey<'a> {
    Field(&'a CanonicalSymbolId),
    Tuple(usize),
    Overlapping,
}

/// Compare two paths into the same owner. Statically distinct fields and tuple slots are disjoint.
/// An unknown element overlaps every element, independently of how its index was evaluated.
pub(super) fn projections_overlap<'a>(
    left: impl Iterator<Item = ProjectionKey<'a>>,
    right: impl Iterator<Item = ProjectionKey<'a>>,
) -> bool {
    left.zip(right).all(|(left, right)| match (left, right) {
        (ProjectionKey::Field(left), ProjectionKey::Field(right)) => left == right,
        (ProjectionKey::Tuple(left), ProjectionKey::Tuple(right)) => left == right,
        _ => true,
    })
}

impl flow::Projection {
    /// Convert a checked source projection into the graph's disjointness key.
    pub(super) fn overlap_key(&self) -> ProjectionKey<'_> {
        match self {
            Self::Field(field) => ProjectionKey::Field(field),
            Self::TupleSlot(slot) => ProjectionKey::Tuple(*slot),
            Self::Element(_) => ProjectionKey::Overlapping,
        }
    }
}

/// Borrow the exact source loans the checker retained. Compiler-created storage keeps its physical Body IR root.
#[derive(Default)]
pub(crate) struct LendingPlaces<'a> {
    aliases: BTreeMap<&'a CanonicalSymbolId, Alias<'a>>,
    carried: BTreeMap<&'a CanonicalSymbolId, (&'a flow::Graph, &'a [flow::LoanId])>,
}

/// One graph-owned alias and the live loan the checker analyzed for it.
struct Alias<'a> {
    graph: &'a flow::Graph,
    analysis: &'a flow::Analysis,
    id: flow::LoanId,
}

/// Denote source storage without losing the exact identity of an invocation-owned temporary.
#[derive(PartialEq, Eq)]
enum StorageRoot<'a> {
    Slot(LendingSlot<'a>),
    Invocation(&'a flow::Root),
}

/// A physical binding slot. Checked source bindings carry their canonical identity, including through shadowing.
/// Temporaries, unresolved bindings and separate capture slots keep their executable identity.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum LendingSlot<'a> {
    Source(&'a CanonicalSymbolId),
    Compiler(bir::LocalId),
}

impl<'a> LendingSlot<'a> {
    /// Resolve a frame slot without following the loan it may store.
    pub(crate) fn for_local(local: bir::LocalId, locals: &'a [bir::LocalDecl]) -> Self {
        locals
            .get(local.index())
            .filter(|declaration| declaration.origin != bir::LocalOrigin::Captured)
            .and_then(|declaration| declaration.identity.as_deref())
            .map_or(Self::Compiler(local), Self::Source)
    }
}

/// A checked source path followed by any additional projections the executable read selected.
struct StoragePath<'a> {
    root: StorageRoot<'a>,
    prefix: &'a [flow::Projection],
    suffix: &'a [bir::PlaceElem],
}

impl<'a> StoragePath<'a> {
    /// Stream checked and executable steps through the same disjointness rule without copying a projection.
    fn keys(&self) -> impl Iterator<Item = ProjectionKey<'a>> + '_ {
        self.prefix
            .iter()
            .map(flow::Projection::overlap_key)
            .chain(self.suffix.iter().map(|step| match step {
                bir::PlaceElem::Field {
                    canonical: Some(field), ..
                } => ProjectionKey::Field(field),
                bir::PlaceElem::Field {
                    name, structural: true, ..
                } => name.parse().map_or(ProjectionKey::Overlapping, ProjectionKey::Tuple),
                _ => ProjectionKey::Overlapping,
            }))
    }
}

impl<'a> LendingPlaces<'a> {
    /// Index each validated alias by its lexical declaration. The graph remains the owner of all projection paths.
    pub(crate) fn new(modules: &[&'a TypeCheckInfo]) -> Self {
        let flows = modules
            .iter()
            .flat_map(|facts| facts.protocols.explicit_input_flow.values())
            .filter_map(|flow| match flow {
                InputFlow::Checked { graph, analysis } => Some((graph, analysis)),
                _ => None,
            });
        let mut places = Self::default();
        for (graph, analysis) in flows {
            places
                .aliases
                .extend(graph.local_loans.iter().filter_map(|(identity, &id)| {
                    graph.loans.get(id.0).map(|_| (identity, Alias { graph, analysis, id }))
                }));
            places.carried.extend(
                graph
                    .dependent_locals
                    .iter()
                    .map(move |(identity, loans)| (identity, (graph, loans.as_slice()))),
            );
        }
        places
    }

    /// Test two executable places against the checker's source storage relation. Lookup is lexical, so a
    /// shadowed name and an unrelated temporary never accidentally become aliases.
    pub(crate) fn overlaps(&self, left: &bir::Place, right: &bir::Place, locals: &[bir::LocalDecl]) -> bool {
        let left = self.storage(left, locals);
        let right = self.storage(right, locals);
        left.root == right.root && projections_overlap(left.keys(), right.keys())
    }

    /// Check whether an executable slot reaches the selected owner's storage through a source alias or a loan
    /// stored inside an owned carrier. The carrier itself has independent storage.
    pub(crate) fn retains(&self, owner: &bir::Place, holder: bir::LocalId, locals: &[bir::LocalDecl]) -> bool {
        if locals
            .get(holder.index())
            .is_some_and(|local| local.origin == bir::LocalOrigin::Captured)
        {
            return owner.local_id() == Some(holder);
        }
        if self.overlaps(owner, &bir::Place::from_local(holder), locals) {
            return true;
        }
        let LendingSlot::Source(identity) = LendingSlot::for_local(holder, locals) else {
            return false;
        };
        let Some((graph, loans)) = self.carried.get(identity) else {
            return false;
        };
        let owner = self.storage(owner, locals);
        loans.iter().filter_map(|loan| graph.loans.get(loan.0)).any(|loan| {
            owner.root == StorageRoot::from_source(&loan.source.root)
                && projections_overlap(
                    owner.keys(),
                    loan.source.projection.iter().map(flow::Projection::overlap_key),
                )
        })
    }

    /// Ask whether the source declaration has a checked loan and whether an overlapping write invalidates it.
    /// Operations outside the loan's live range do not constrain the executable reference.
    pub(crate) fn alias_has_live_write(&self, declaration: &bir::LocalDecl) -> Option<bool> {
        let alias = self.aliases.get(declaration.identity.as_deref()?)?;
        let loan = &alias.graph.loans[alias.id.0];
        Some(alias.analysis.conflicts.iter().any(|conflict| {
            matches!(conflict.kind, flow::ConflictKind::ActiveLoan(id) if id == alias.id)
                && matches!(&alias.graph.nodes[conflict.node].event,
                    flow::Event::Access { place, access: flow::Access::Write | flow::Access::Replace, .. }
                    if loan.source.overlaps(place))
        }))
    }

    /// A whole-local destination that initializes an alias writes its own reference slot.
    pub(crate) fn writes_alias_binding(&self, place: &bir::Place, locals: &[bir::LocalDecl]) -> bool {
        place.projection.is_empty()
            && place
                .local_id()
                .and_then(|id| locals.get(id.index()))
                .is_some_and(|local| {
                    matches!(
                        local.ty,
                        incan_semantics_core::IncanType::Ref(_) | incan_semantics_core::IncanType::RefMut(_)
                    ) && local
                        .identity
                        .as_deref()
                        .is_some_and(|identity| self.aliases.contains_key(identity))
                })
    }

    /// Resolve a source alias before following executable projections. Its first dereference only enters the
    /// checked loan, so the remaining projections extend that loan rather than a second storage root.
    fn storage<'b>(&'b self, place: &'b bir::Place, locals: &'b [bir::LocalDecl]) -> StoragePath<'b> {
        let suffix = place.projection.as_slice();
        match &place.root {
            bir::PlaceRoot::Global(global) => StoragePath {
                root: StorageRoot::Slot(LendingSlot::Source(&global.identity)),
                prefix: &[],
                suffix,
            },
            bir::PlaceRoot::Local(id) => {
                let identity = locals.get(id.index()).and_then(|local| local.identity.as_deref());
                let slot = identity.map_or(LendingSlot::Compiler(*id), LendingSlot::Source);
                if let LendingSlot::Source(identity) = slot
                    && let Some(alias) = self.aliases.get(identity)
                {
                    let loan = &alias.graph.loans[alias.id.0].source;
                    let suffix = suffix.strip_prefix(&[bir::PlaceElem::Deref]).unwrap_or(suffix);
                    return StoragePath {
                        root: StorageRoot::from_source(&loan.root),
                        prefix: &loan.projection,
                        suffix,
                    };
                }
                StoragePath {
                    root: StorageRoot::Slot(slot),
                    prefix: &[],
                    suffix,
                }
            }
        }
    }
}

impl<'a> StorageRoot<'a> {
    /// Resolve the graph's root to the same storage identity used by executable places.
    fn from_source(root: &'a flow::Root) -> Self {
        match root {
            flow::Root::Binding(identity) => Self::Slot(LendingSlot::Source(identity)),
            root @ (flow::Root::Temporary { .. } | flow::Root::DeferredEnvironment { .. }) => Self::Invocation(root),
        }
    }
}
