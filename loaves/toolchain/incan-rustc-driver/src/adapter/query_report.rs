//! Read rustc's dependency-graph outcomes without demanding the reported queries.

use super::{PlanReader, TyCtxt};
use rustc_hir::def::DefKind;
use rustc_hir::def_id::DefId;
use rustc_middle::dep_graph::{DepKind, DepNode};
use std::cell::RefCell;
use std::collections::HashSet;
use std::io::Write;
use std::path::PathBuf;

thread_local! {
    // The serial rustc thread owns exactly one adapter session.
    static EVALUATED: RefCell<HashSet<(DefId, DepKind)>> = RefCell::default();
}

/// Record provider execution separately from rustc's color. Re-evaluating an equal result can mark it green.
pub(super) fn evaluated(tcx: TyCtxt<'_>, def: DefId, kind: DepKind) {
    if tcx.sess.opts.unstable_opts.query_dep_graph {
        EVALUATED.with(|evaluated| evaluated.borrow_mut().insert((def, kind)));
    }
}

/// The existing opt-in incremental evidence request, shared by configuration and the final observation.
pub(super) fn requested() -> Option<PathBuf> {
    if std::env::var_os("INCAN_NATIVE_TIMING").as_deref() != Some(std::ffi::OsStr::new("incremental")) {
        return None;
    }
    incan_driver::invocation_inputs::setting("INCAN_NATIVE_FINGERPRINT_REPORT").map(PathBuf::from)
}

/// Append rustc's color and disk-load bit for authored functions and native type aliases to the existing report.
/// Include provider execution so that green after evaluation and green after reuse stay distinguishable. Code
/// generation has asked for every query it needs when this runs, so an optimized body taken from the previous session
/// is green and one built again is red. It reads colors and starts no query of its own.
pub(super) fn write(tcx: TyCtxt<'_>) -> Result<(), String> {
    let Some(path) = requested() else {
        return Ok(());
    };
    if !tcx.sess.opts.unstable_opts.query_dep_graph || !tcx.dep_graph.is_fully_enabled() {
        return Ok(());
    }
    let plan = super::rustc_queries::active_plan().map_err(|error| error.to_string())?;
    write_rows(tcx, &plan, &path).map_err(|error| format!("cannot write native query report: {error}"))
}

/// Append one row per reported query of each authored function and native alias.
fn write_rows(tcx: TyCtxt<'_>, plan: &PlanReader, path: &std::path::Path) -> std::io::Result<()> {
    let mut rows = Vec::new();
    for item in tcx.hir_crate_items(()).free_items() {
        let def = item.owner_id.def_id;
        if let Some((_, function)) = plan.function_at(tcx, def) {
            for kind in [
                DepKind::fn_sig,
                DepKind::mir_built,
                DepKind::mir_drops_elaborated_and_const_checked,
                DepKind::optimized_mir,
            ] {
                rows.push(row(tcx, def.to_def_id(), kind, &function.name));
            }
        } else if tcx.def_kind(def) == DefKind::TyAlias && tcx.parent(def.to_def_id()).is_crate_root() {
            let name = tcx.item_name(def.to_def_id());
            if plan.alias_input(name.as_str()).is_some() {
                rows.push(row(tcx, def.to_def_id(), DepKind::type_of, name.as_str()));
            }
        }
    }
    rows.sort();
    let mut report = std::fs::OpenOptions::new().append(true).open(path)?;
    for row in rows {
        writeln!(report, "{row}")?;
    }
    Ok(())
}

/// Take the current session's color and load result for this exact rustc definition.
fn row(tcx: TyCtxt<'_>, def: DefId, kind: DepKind, name: &str) -> String {
    let owner = tcx.def_path_hash(def);
    let node = DepNode::from_def_path_hash(tcx, owner, kind);
    let color = if tcx.dep_graph.is_green(&node) {
        "green"
    } else if tcx.dep_graph.is_red(&node) {
        "red"
    } else {
        "unknown"
    };
    let loaded = tcx.dep_graph.debug_was_loaded_from_disk(node);
    let evaluated = EVALUATED.with(|evaluated| evaluated.borrow().contains(&(def, kind)));
    format!("query\t{kind:?}\t{name}\t{owner:?}\t{color}\t{loaded}\t{evaluated}")
}
