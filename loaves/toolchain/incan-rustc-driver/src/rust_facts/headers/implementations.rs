//! Implementation headers selected before rustc's crate inventory can be fixed.

use super::{DefId, DefKind, HashMap, TyCtxt};
use crate::rust_facts::item_descriptions;
use incan_lang::interop::RustImplementedTrait;
use rustc_hir as hir;
use rustc_hir::def::Res;

/// Index resolved impl owners once for the header phase. The regular coherence and inherent-impl queries still own
/// selection after the mixed crate's declarations are complete.
pub(super) struct Implementations<'tcx> {
    tcx: TyCtxt<'tcx>,
    inherent: HashMap<DefId, Vec<DefId>>,
    explicit: HashMap<DefId, Vec<DefId>>,
}

impl<'tcx> Implementations<'tcx> {
    /// Lower only the resolved owners of authored impl declarations. Never enumerate HIR crate items here.
    pub(super) fn collect(tcx: TyCtxt<'tcx>) -> Self {
        let mut result = Self {
            tcx,
            inherent: HashMap::new(),
            explicit: HashMap::new(),
        };
        for (def, _) in tcx.index_ast(()).iter_enumerated() {
            let id = def.to_def_id();
            let DefKind::Impl { of_trait } = tcx.def_kind(id) else {
                continue;
            };
            let hir::Node::Item(item) = tcx.hir_node_by_def_id(def) else {
                continue;
            };
            let hir::ItemKind::Impl(implementation) = item.kind else {
                continue;
            };
            let Some(owner) = self_definition(implementation.self_ty) else {
                continue;
            };
            let index = if of_trait {
                &mut result.explicit
            } else {
                &mut result.inherent
            };
            index.entry(owner).or_default().push(id);
        }
        result
    }

    /// The public methods' declaring impls in the resolved authored crate.
    pub(super) fn inherent(&self, owner: DefId) -> &[DefId] {
        self.inherent.get(&owner).map_or(&[], Vec::as_slice)
    }

    /// The owner-specific, explicitly written trait templates. Trait-bound checks still verify the selected impl
    /// after all native and Incan impls have been declared.
    pub(super) fn for_type(&self, owner: DefId, named: &mut super::HashSet<DefId>) -> Vec<RustImplementedTrait> {
        self.explicit
            .get(&owner)
            .into_iter()
            .flatten()
            .filter_map(|&implementation| item_descriptions::trait_impl_template(self.tcx, implementation, named))
            .collect()
    }

    /// The trait's resolved authored impl headers, including its blanket candidates.
    pub(super) fn for_trait(&self, owner: DefId) -> Vec<RustImplementedTrait> {
        let mut named = super::HashSet::new();
        self.tcx
            .resolutions(())
            .trait_impls
            .get(&owner)
            .into_iter()
            .flatten()
            .filter_map(|implementation| {
                item_descriptions::trait_impl_template(self.tcx, implementation.to_def_id(), &mut named)
            })
            .collect()
    }
}

/// A resolved nominal Self selects the exact impl bucket, including references in trait implementations.
fn self_definition(self_ty: &hir::Ty<'_>) -> Option<DefId> {
    let hir::TyKind::Path(hir::QPath::Resolved(_, path)) = self_ty.peel_refs().kind else {
        return None;
    };
    match path.res {
        Res::Def(DefKind::Struct | DefKind::Enum | DefKind::Union | DefKind::TyAlias, owner) => Some(owner),
        _ => None,
    }
}
