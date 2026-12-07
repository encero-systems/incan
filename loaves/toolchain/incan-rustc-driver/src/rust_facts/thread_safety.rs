//! Indexed structural inputs for Send and Sync from the same native metadata as the public ABI.

use incan_lang::interop::{RustAutoTraitImpl, RustThreadSafety, rust_thread_safety_key};
use rustc_middle::ty::{TypeSuperFoldable, TypeVisitableExt};

use super::crate_discovery::has_selected_native_crate;
use super::item_descriptions::{
    recorded_impl_template, signature_display, sort_trait_implementations, type_parameters,
};
use super::{
    BTreeMap, DefId, DefKind, HashSet, RustItemKind, RustItemMetadata, RustVisibility, Ty, TyCtxt, TypeFoldable,
    TypeFolder, note_named, sym, ty, visible_path,
};

/// Follow the carrier of a Rust pattern type, as rustc does for structural auto traits.
struct StorageCarriers<'tcx>(TyCtxt<'tcx>);

impl<'tcx> TypeFolder<TyCtxt<'tcx>> for StorageCarriers<'tcx> {
    /// Keep all other components in the native metadata session that owns them.
    fn cx(&self) -> TyCtxt<'tcx> {
        self.0
    }

    /// Range and pointer patterns restrict values without changing the thread-safety obligations of their carrier.
    fn fold_ty(&mut self, ty: Ty<'tcx>) -> Ty<'tcx> {
        match ty.kind() {
            ty::Pat(carrier, _) => carrier.fold_with(self),
            _ => ty.super_fold_with(self),
        }
    }
}

/// Close the storage dependencies of the extracted surface. Only type information is retained for a private field's
/// owner, under a key that source imports cannot name. Native crate identity gates the closure before path indexing.
pub(super) fn retain(tcx: TyCtxt<'_>, facts: &mut BTreeMap<String, RustItemMetadata>, mut pending: HashSet<DefId>) {
    let markers = [sym::Send, sym::Sync].map(|name| tcx.get_diagnostic_item(name));
    let mut visited = HashSet::new();
    while let Some(def) = pending.iter().next().copied() {
        pending.remove(&def);
        if !matches!(tcx.def_kind(def), DefKind::Struct | DefKind::Enum | DefKind::Union)
            || !visited.insert(def)
            || !has_selected_native_crate(tcx, def)
        {
            continue;
        }
        let adt = tcx.adt_def(def);
        let owner = tcx.type_of(def).instantiate_identity().skip_normalization();
        let (type_params, type_param_defaults) = type_parameters(tcx, def);
        let mut parts = Vec::new();
        // PhantomData is a compiler-defined ownership marker. rustc follows its parameter in structural auto traits.
        if adt.is_phantom_data() {
            parts.extend(type_params.iter().cloned());
        } else {
            for field in adt.all_fields() {
                let field_type = field_storage_type(tcx, field.did);
                note_named(field_type, &mut pending);
                parts.push(signature_display(tcx, field.did, field_type));
            }
        }
        let mut impls = Vec::new();
        for marker in markers.into_iter().flatten() {
            tcx.for_each_relevant_impl(marker, owner, |implementation| {
                impls.push(implementation);
            });
        }
        sort_trait_implementations(tcx, &mut impls);
        let implementations = impls
            .into_iter()
            .filter_map(|implementation| auto_trait_impl(tcx, implementation, &mut pending))
            .collect();
        let key = rust_thread_safety_key(&visible_path(tcx, def));
        facts.insert(
            key.clone(),
            RustItemMetadata {
                canonical_path: key,
                definition_path: None,
                visibility: RustVisibility::Restricted,
                kind: RustItemKind::ThreadSafety(RustThreadSafety {
                    type_params,
                    type_param_defaults,
                    parts: (!owner.has_unsafe_fields()).then_some(parts),
                    implementations,
                }),
            },
        );
    }
}

/// Normalize projections known in the field's native declaration environment before projecting its carrier.
/// A projection depending on an open owner parameter remains explicit.
fn field_storage_type(tcx: TyCtxt<'_>, field: DefId) -> Ty<'_> {
    let ty = tcx.type_of(field).instantiate_identity().skip_normalization();
    let ty = if ty.has_aliases() {
        tcx.try_normalize_erasing_regions(
            ty::TypingEnv::non_body_analysis(tcx, field),
            ty::Unnormalized::new_wip(ty),
        )
        .unwrap_or(ty)
    } else {
        ty
    };
    ty.fold_with(&mut StorageCarriers(tcx))
}

/// Keep explicit polarity and mark predicates the checker cannot interpret as incomplete. Lifetime outlives clauses
/// do not affect a Send or Sync query. Higher-ranked trait and other native predicates must remain unproven.
fn auto_trait_impl(tcx: TyCtxt<'_>, implementation: DefId, pending: &mut HashSet<DefId>) -> Option<RustAutoTraitImpl> {
    let negative = match tcx.impl_polarity(implementation) {
        ty::ImplPolarity::Positive => false,
        ty::ImplPolarity::Negative => true,
        ty::ImplPolarity::Reservation => return None,
    };
    let complete = tcx.predicates_of(implementation).predicates.iter().all(|(clause, _)| {
        let clause = clause.kind();
        match clause.skip_binder() {
            ty::ClauseKind::RegionOutlives(_) | ty::ClauseKind::TypeOutlives(_) => true,
            ty::ClauseKind::Trait(predicate) => {
                clause.bound_vars().is_empty() && predicate.polarity == ty::PredicatePolarity::Positive
            }
            _ => false,
        }
    });
    let template = recorded_impl_template(tcx, implementation, pending)?;
    Some(RustAutoTraitImpl {
        template,
        negative,
        complete,
    })
}
