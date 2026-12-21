//! Read resolved Rust declarations before the mixed unit has declared its body-local definitions.

use super::{BTreeSet, DefId, DefKind, HashMap, HashSet, NativeFacts, RustItemKind, TyCtxt};
use rustc_hir::def_id::{LOCAL_CRATE, LocalDefId};
use rustc_middle::ty::TypeckResults;
use std::cell::RefCell;

mod implementations;
mod projection;

thread_local! {
    static HEADER: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Read the selected Rust declaration records while individual resolved owners are available. Rust-owned body,
/// coherence and crate-wide HIR queries wait until every generated definition is present.
pub(crate) fn local_headers(
    tcx: TyCtxt<'_>,
    requested: &BTreeSet<String>,
    injected: &HashSet<DefId>,
) -> Result<NativeFacts, String> {
    rustc_middle::ty::print::with_resolve_crate_name!(projection::project(tcx, requested, injected))
}

/// Resolve an already checked adoption to its native trait, using the authored crate for its own names.
pub(crate) fn resolve_mixed_header(tcx: TyCtxt<'_>, path: &str) -> Option<DefId> {
    let _source_crate = super::crate_discovery::SourceCrate::enter(LOCAL_CRATE.as_def_id());
    super::resolve(tcx, path, false)
}

/// Retain the source import while rustc answers the dependent header queries for its declaration.
struct HeaderQuery(Option<String>);

impl HeaderQuery {
    /// Enter one selected header and restore the previous context on return or refusal.
    fn enter(path: &str) -> Self {
        Self(HEADER.with_borrow_mut(|current| current.replace(path.to_owned())))
    }
}

impl Drop for HeaderQuery {
    /// Clear the selected header before any subsequent compiler request.
    fn drop(&mut self) {
        HEADER.with_borrow_mut(|current| *current = self.0.take());
    }
}

/// Refuse a header whose projection would fix the mixed crate's declarations or depend on a Rust body.
pub(crate) fn require_post_header_query(tcx: TyCtxt<'_>, query: &str) {
    HEADER.with_borrow(|header| {
        if let Some(path) = header {
            tcx.dcx().fatal(format!(
                "Rust header `{path}` requires {query} before the mixed crate's declaration inventory is complete"
            ));
        }
    });
}

/// Guard rustc's inventory query while the resolved header reader is active.
pub(crate) fn hir_crate_items(tcx: TyCtxt<'_>, (): ()) -> rustc_middle::hir::ModuleItems {
    require_post_header_query(tcx, "the crate-wide HIR item query");
    (rustc_interface::DEFAULT_QUERY_PROVIDERS.queries.hir_crate_items)(tcx, ())
}

/// A body-dependent return or inferred constant cannot settle a mixed declaration from written headers.
pub(crate) fn typeck_root(tcx: TyCtxt<'_>, def: LocalDefId) -> &TypeckResults<'_> {
    require_post_header_query(tcx, "Rust body type checking");
    (rustc_interface::DEFAULT_QUERY_PROVIDERS.queries.typeck_root)(tcx, def)
}
