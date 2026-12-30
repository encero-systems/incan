//! Indexed structural inputs for Send and Sync from the same native metadata as the public ABI.

use incan_lang::interop::metadata::RustStoredField;
use incan_lang::interop::{RustAutoTraitImpl, RustThreadSafety, rust_thread_safety_key};
use rustc_middle::ty::{TypeSuperFoldable, TypeVisitableExt};

use super::crate_discovery::has_selected_native_crate;
use super::definition_paths::{DefinitionPaths, ordered_definitions};
use super::item_descriptions::{
    recorded_impl_template, signature_display, sort_trait_implementations, type_parameters,
};
use super::{
    BTreeMap, DefId, DefKind, HashMap, HashSet, RustItemKind, RustItemMetadata, RustVisibility, Ty, TyCtxt,
    TypeFoldable, TypeFolder, note_named, sym, ty, visible_path,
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

/// One storage slot and the native definitions named by its type.
pub(super) struct StoredField {
    pub(super) field: RustStoredField,
    pub(super) dependencies: HashSet<DefId>,
}

/// Close the storage dependencies of the extracted surface. Only type information is retained for a private field's
/// owner, under a key that source imports cannot name. Native crate identity gates the closure before path indexing.
pub(super) fn retain(
    tcx: TyCtxt<'_>,
    facts: &mut BTreeMap<String, RustItemMetadata>,
    pending: HashSet<DefId>,
    definitions: &mut BTreeMap<String, DefId>,
    layouts: &mut HashMap<DefId, Vec<StoredField>>,
    leaves_foreign: bool,
) {
    let markers = [sym::Send, sym::Sync].map(|name| tcx.get_diagnostic_item(name));
    let mut visited = HashSet::new();
    let mut pending = ordered_definitions(tcx, pending);
    let mut addressed = DefinitionPaths::default();
    while let Some((_, def)) = pending.pop_first() {
        if !matches!(tcx.def_kind(def), DefKind::Struct | DefKind::Enum | DefKind::Union)
            || !visited.insert(def)
            || !has_selected_native_crate(tcx, def)
            || (leaves_foreign && !def.is_local())
        {
            continue;
        }
        let fields = stored_fields(tcx, def);
        let mut named = fields
            .iter()
            .flat_map(|field| field.dependencies.iter().copied())
            .collect();
        let evidence = evidence(tcx, def, &fields, markers, &mut named);
        pending.extend(named.into_iter().map(|def| (tcx.def_path_hash(def), def)));
        layouts.insert(def, fields);
        let key = rust_thread_safety_key(&visible_path(tcx, def));
        addressed.record(
            tcx,
            facts,
            definitions,
            key.clone(),
            def,
            RustItemMetadata {
                canonical_path: key,
                definition_path: None,
                visibility: RustVisibility::Restricted,
                kind: RustItemKind::ThreadSafety(evidence),
            },
        );
    }
}

/// Describe each layout slot once for both the structural evaluator and the declaration writer.
pub(super) fn stored_fields(tcx: TyCtxt<'_>, def: DefId) -> Vec<StoredField> {
    let adt = tcx.adt_def(def);
    adt.variants()
        .iter()
        .flat_map(|variant| {
            variant.fields.iter().map(move |field| {
                let ty = field_storage_type(tcx, field.did);
                let mut dependencies = HashSet::new();
                note_named(ty, &mut dependencies);
                StoredField {
                    field: RustStoredField {
                        variant: adt.is_enum().then(|| variant.name.to_string()),
                        name: field.name.to_string(),
                        type_display: signature_display(tcx, field.did, ty),
                        visibility: if field.vis.is_public() {
                            RustVisibility::Public
                        } else {
                            RustVisibility::Restricted
                        },
                    },
                    dependencies,
                }
            })
        })
        .collect()
}

/// Retain Rust's structural auto-trait inputs, including positive and negative explicit implementations.
pub(super) fn evidence(
    tcx: TyCtxt<'_>,
    def: DefId,
    fields: &[StoredField],
    markers: [Option<DefId>; 2],
    pending: &mut HashSet<DefId>,
) -> RustThreadSafety {
    let owner = tcx.type_of(def).instantiate_identity().skip_normalization();
    let (type_params, type_param_defaults) = type_parameters(tcx, def);
    let parts = (!owner.has_unsafe_fields()).then(|| {
        if tcx.adt_def(def).is_phantom_data() {
            type_params.clone()
        } else {
            fields.iter().map(|field| field.field.type_display.clone()).collect()
        }
    });
    let mut impls = Vec::new();
    for marker in markers.into_iter().flatten() {
        tcx.for_each_relevant_impl(marker, owner, |implementation| impls.push(implementation));
    }
    sort_trait_implementations(tcx, &mut impls);
    let implementations = impls
        .into_iter()
        .filter_map(|implementation| auto_trait_impl(tcx, implementation, pending))
        .collect();
    RustThreadSafety {
        type_params,
        type_param_defaults,
        parts,
        implementations,
    }
}

/// Normalize projections known in the field's native declaration environment before projecting its carrier.
/// A projection depending on an open owner parameter remains explicit.
pub(super) fn field_storage_type(tcx: TyCtxt<'_>, field: DefId) -> Ty<'_> {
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
    let template = recorded_impl_template(tcx, implementation, pending);
    Some(RustAutoTraitImpl {
        template,
        negative,
        complete,
    })
}
