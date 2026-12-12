//! Register the late implementations declared by checked mixed-crate trait adoptions.

use rustc_hir::def::DefKind;
use rustc_hir::def_id::{DefId, LocalDefId};
use rustc_hir::definitions::PerParentDisambiguatorState;
use rustc_middle::ty::{TyCtxt, Visibility};
use rustc_span::{Span, Symbol};

/// Make generated implementations visible to rustc's trait selection and coherence queries.
pub(super) fn local_trait_impls(tcx: TyCtxt<'_>, trait_id: DefId) -> &[LocalDefId] {
    crate::rust_facts::require_post_header_query(tcx, "Rust trait implementation selection");
    let stock = (rustc_interface::DEFAULT_QUERY_PROVIDERS.queries.local_trait_impls)(tcx, trait_id);
    let late = super::late_hir::trait_impls_for(trait_id);
    if late.is_empty() {
        return stock;
    }
    tcx.arena.alloc_from_iter(stock.iter().copied().chain(late))
}

/// Run rustc's well-formedness and coherence checks for the late impl inventory before MIR can dispatch through it.
/// Rustc's stock analysis also performs these checks, but defers its error boundary until after MIR borrow checking.
pub(super) fn analysis(tcx: TyCtxt<'_>, (): ()) {
    crate::rust_facts::require_post_header_query(tcx, "Rust crate analysis");
    let traits = super::late_hir::late_traits();
    if !traits.is_empty() {
        if let Err(error) = tcx.ensure_result().check_type_wf(()) {
            error.raise_fatal();
        }
        for trait_id in traits {
            if let Err(error) = tcx.ensure_result().coherent_trait(trait_id) {
                error.raise_fatal();
            }
        }
        super::late_hir::verify_adoptions(tcx);
        if let Some(error) = tcx.dcx().has_errors_excluding_lint_errors() {
            error.raise_fatal();
        }
    }
    (rustc_interface::DEFAULT_QUERY_PROVIDERS.queries.analysis)(tcx, ());
}

/// Reserve one definition, feeding the visibility rustc would otherwise read from resolution.
pub(super) fn define(
    tcx: TyCtxt<'_>,
    span: Span,
    parent: LocalDefId,
    disambiguator: &mut PerParentDisambiguatorState,
    name: Option<&str>,
    kind: DefKind,
    public: bool,
) -> LocalDefId {
    let feed = tcx
        .at(span)
        .create_def(parent, name.map(Symbol::intern), kind, None, disambiguator);
    feed.visibility(if public {
        Visibility::Public
    } else {
        Visibility::Restricted(parent.to_def_id())
    });
    feed.def_id()
}
