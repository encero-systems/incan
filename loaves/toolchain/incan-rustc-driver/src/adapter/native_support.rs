//! Check the toolchain's shared primitive storage before verifying individual native calls.

use incan_lang::lang::stdlib::STDLIB_PRIMITIVES_LOAF;
use incan_semantics_core::RuntimeCarrier;
use rustc_middle::ty::TyCtxt;

use crate::error::PlanError;

/// Compare the support library's primitives dependency with the unit's selected primitive storage once per session.
///
/// The public validation carrier re-export retains its defining crate even when none of the runtime's functions is
/// called. Its crate identity covers all of primitives, including edits that leave this struct's fields unchanged.
/// A compilation without compiled support or its carrier has no shared storage to compare. Compiling support itself
/// uses its direct primitive dependency and cannot have a stale, already compiled copy of its own re-export.
pub(super) fn verify(tcx: TyCtxt<'_>) -> Result<(), PlanError> {
    // ---- Loaded support's primitive storage ----
    let support = "incan_native_runtime";
    let Some(runtime) = crate::native_crates::root(tcx, support).filter(|root| !root.is_local()) else {
        return Ok(());
    };
    let Some(carrier) = tcx
        .module_children(runtime)
        .iter()
        .find(|child| child.ident.name.as_str() == "ValidationErrorCarrier")
        .and_then(|child| child.res.opt_def_id())
    else {
        return Ok(());
    };

    // ---- The unit's selected primitive dependency ----
    let path = RuntimeCarrier::ValidationError.path();
    let Some((primitive, _)) = path.split_once("::") else {
        return Ok(());
    };
    let Some(selected) = crate::native_crates::root(tcx, primitive) else {
        return Ok(());
    };

    // ---- Whole-crate compatibility before individual calls ----
    if carrier.krate != selected.krate {
        return Err(PlanError::NativeSupport {
            support: support.into(),
            loaf: STDLIB_PRIMITIVES_LOAF.into(),
            built: format!("{:?}", tcx.stable_crate_id(carrier.krate)),
            selected: format!("{:?}", tcx.stable_crate_id(selected.krate)),
        });
    }
    Ok(())
}

#[cfg(test)]
#[path = "native_support_tests.rs"]
mod tests;
