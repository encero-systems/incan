//! Publish small optimized Loaf bodies through rustc's ordinary MIR metadata.

use rustc_hir::attrs::{InlineAttr, OptimizeAttr};
use rustc_hir::def::DefKind;
use rustc_hir::def_id::LocalDefId;
use rustc_middle::ty::{Instance, TyCtxt};
use rustc_session::config::InliningThreshold;

/// Keep rustc's inferred and annotated exports. For public monomorphic Loaf functions, also admit a small body
/// with calls. The stock heuristic rejects a residual call or landing pad regardless of size, which can hide the
/// entire body from a consumer. Use the existing threshold and rustc's codegen size estimate to bound publication.
/// The consumer still runs rustc's ordinary inlining checks and cost model.
pub(super) fn cross_crate_inlinable(tcx: TyCtxt<'_>, def: LocalDefId) -> bool {
    if (rustc_interface::DEFAULT_QUERY_PROVIDERS.queries.cross_crate_inlinable)(tcx, def) {
        return true;
    }
    let options = &tcx.sess.opts;
    let InliningThreshold::Sometimes(threshold) = options.unstable_opts.cross_crate_inline_threshold else {
        return false;
    };
    if options.incremental.is_some()
        || options.unstable_opts.inline_mir == Some(false)
        || tcx.def_kind(def) != DefKind::Fn
        || !super::rustc_queries::placeholders::unit_scope(tcx, def.to_def_id())
        || !tcx.visibility(def).is_public()
        || tcx.generics_of(def).requires_monomorphization(tcx)
        || !tcx.is_mir_available(def)
        || matches!(tcx.constness(def), rustc_hir::Constness::Const { always: true })
    {
        return false;
    }
    let attributes = tcx.codegen_fn_attrs(def);
    if attributes.contains_extern_indicator()
        || attributes.inline == InlineAttr::Never
        || attributes.optimize == OptimizeAttr::DoNotOptimize
    {
        return false;
    }
    tcx.size_estimate(Instance::mono(tcx, def.to_def_id())) <= threshold
}
