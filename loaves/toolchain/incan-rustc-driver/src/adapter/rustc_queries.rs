//! Planned native types, the active plan, refusals, and the native alias, signature and MIR queries.

use super::{
    Arc, Body, COMPILATION, Carrier, DriverError, FAILURE, LocalDefId, PlanError, PlanReader, Steal, Ty, TyCtxt,
    bodies, callees, declarations, types,
};
use rustc_middle::dep_graph::DepKind;
use std::cell::RefCell;

thread_local! {
    // `psess_created` installs this on the fresh serial compiler thread.
    // The joined thread drops the reader on normal return or unwind.
    static REQUEST_PLAN: RefCell<Option<Arc<PlanReader>>> = const { RefCell::new(None) };
}

/// Make compilation and typed failure handling usable again after a contained panic.
pub(crate) fn recover() {
    COMPILATION.clear_poison();
    FAILURE.clear_poison();
    crate::native_macro_reach::recover();
    if let Ok(mut failure) = FAILURE.lock() {
        *failure = None;
    }
}

/// Refuse a nested compile before it can wait for the outer compilation's lease.
pub(super) fn ensure_no_active_plan() -> Result<(), DriverError> {
    REQUEST_PLAN.with(|slot| {
        if slot.borrow().is_some() {
            return Err(DriverError::Invocation(
                "a native compilation is already active on this thread".into(),
            ));
        }
        Ok(())
    })
}

/// Transfer the request reader into the actual compiler thread from its session creation callback.
pub(super) fn install_active_plan(reader: Arc<PlanReader>) -> Result<(), DriverError> {
    ensure_no_active_plan()?;
    REQUEST_PLAN.with(|slot| *slot.borrow_mut() = Some(reader));
    Ok(())
}

/// Take the Plan out of the expansion session so executable ownership can move into the MIR query table.
pub(super) fn take_active_plan() -> Result<PlanReader, DriverError> {
    let reader = REQUEST_PLAN
        .with(|slot| slot.borrow_mut().take())
        .ok_or(DriverError::State)?;
    Arc::try_unwrap(reader).map_err(|_| DriverError::State)
}

/// Release the reader on the compiler thread after rustc leaves the global query context.
pub(super) fn retire_active_plan() -> Result<(), DriverError> {
    REQUEST_PLAN.with(|slot| {
        let reader = slot.borrow_mut().take().ok_or(DriverError::State)?;
        drop(reader);
        Ok(())
    })
}

/// Get this thread's request plan without retaining the slot borrow across nested rustc queries.
pub(crate) fn active_plan() -> Result<Arc<PlanReader>, DriverError> {
    REQUEST_PLAN.with(|slot| slot.borrow().as_ref().map(Arc::clone).ok_or(DriverError::State))
}

/// Retain a typed adapter error, then abort this rustc invocation through its diagnostic boundary.
pub(super) fn refuse(tcx: TyCtxt<'_>, error: PlanError) -> ! {
    let message = error.to_string();
    if let Ok(mut failure) = FAILURE.lock() {
        *failure = Some(error);
    }
    tcx.dcx().fatal(message)
}

/// Supply native aliases' exact metadata types, independently of their placeholder AST declarations. Concrete
/// Option/Result aliases also use retained payload types, including erased native references that cannot be spelled
/// as a source-owned alias lifetime. A bare imported trait alias has Rust's default static object bound, including
/// inside a model field or another native generic. Ordinary source aliases keep rustc's provider.
pub(super) fn native_alias_type<'tcx>(
    tcx: TyCtxt<'tcx>,
    def: LocalDefId,
) -> rustc_middle::ty::EarlyBinder<'tcx, Ty<'tcx>> {
    if tcx.def_kind(def) != rustc_hir::def::DefKind::TyAlias || !tcx.parent(def.to_def_id()).is_crate_root() {
        return (rustc_interface::DEFAULT_QUERY_PROVIDERS.queries.type_of)(tcx, def);
    }
    super::query_report::evaluated(tcx, def.to_def_id(), DepKind::type_of);
    let plan = match active_plan() {
        Ok(plan) => plan,
        Err(error) => tcx.dcx().fatal(error.to_string()),
    };
    // Track the alias declaration even when the ordinary provider handles this name.
    tcx.hir_attr_map(rustc_hir::OwnerId { def_id: def });
    let name = tcx.item_name(def.to_def_id());
    if let Some(carrier) = plan
        .enums
        .iter()
        .find(|value| value.carrier != Carrier::Declared && name.as_str() == value.name)
    {
        let (segments, fields) = crate::declarations::standard_carrier(carrier);
        let path = format!("std::{}", segments.join("::"));
        let native = match callees::library_item(tcx, &path, rustc_hir::def::DefKind::Enum) {
            Ok(native) => native,
            Err(error) => refuse(tcx, error),
        };
        let arguments = match callees::arguments(tcx, native, &fields) {
            Ok(arguments) => arguments,
            Err(error) => refuse(tcx, error),
        };
        return rustc_middle::ty::EarlyBinder::bind(
            tcx,
            tcx.type_of(native).instantiate(tcx, arguments).skip_normalization(),
        );
    }
    let record = plan
        .models
        .iter()
        .filter(|model| !model.library_item.is_empty())
        .map(|model| {
            (
                &model.name,
                &model.library_item,
                &model.library_type_arguments,
                rustc_hir::def::DefKind::Struct,
            )
        })
        .chain(
            plan.enums
                .iter()
                .filter(|value| !value.library_item.is_empty())
                .map(|value| {
                    (
                        &value.name,
                        &value.library_item,
                        &value.library_type_arguments,
                        rustc_hir::def::DefKind::Enum,
                    )
                }),
        )
        .find(|(alias, _, _, _)| name.as_str() == alias.as_str());
    let Some((_, path, types, kind)) = record else {
        return (rustc_interface::DEFAULT_QUERY_PROVIDERS.queries.type_of)(tcx, def);
    };
    let ty = types::linked_layout_type(tcx, path, types, kind).unwrap_or_else(|error| refuse(tcx, error));
    rustc_middle::ty::EarlyBinder::bind(tcx, ty)
}

/// Resolve the checked native type of a mixed unit's plan layout through its original Rust declaration.
pub(crate) fn mixed_layout_type<'tcx>(tcx: TyCtxt<'tcx>, name: &str) -> Option<Result<Ty<'tcx>, PlanError>> {
    use rustc_hir::def::DefKind;
    let slot = super::late_hir::native_layout(name)?;
    let plan = active_plan().ok()?;
    Some(match slot {
        super::late_hir::NativeLayout::Model(index) => {
            let model = &plan.models[index];
            types::linked_layout_type(tcx, &model.library_item, &model.library_type_arguments, DefKind::Struct)
        }
        super::late_hir::NativeLayout::Enum(index) => {
            let value = &plan.enums[index];
            if value.carrier != Carrier::Declared {
                let (segments, fields) = declarations::standard_carrier(value);
                types::linked_layout_type(tcx, &format!("std::{}", segments.join("::")), &fields, DefKind::Enum)
            } else {
                types::linked_layout_type(tcx, &value.library_item, &value.library_type_arguments, DefKind::Enum)
            }
        }
    })
}

/// Retain source type-parameter loan relationships and independently bind other opaque native inputs before rustc
/// computes implied outlives bounds. Only injected source functions and native callback bridges use this provider;
/// external metadata stays with rustc's separate provider, and body-local native storage remains region-erased.
pub(super) fn native_function_signature<'tcx>(
    tcx: TyCtxt<'tcx>,
    def: LocalDefId,
) -> rustc_middle::ty::EarlyBinder<'tcx, rustc_middle::ty::PolyFnSig<'tcx>> {
    if super::late_hir::owns(def) == Some(false) || active_plan().is_err() {
        return (rustc_interface::DEFAULT_QUERY_PROVIDERS.queries.fn_sig)(tcx, def);
    }
    super::query_report::evaluated(tcx, def.to_def_id(), DepKind::fn_sig);
    let plan = match active_plan() {
        Ok(plan) => plan,
        Err(error) => tcx.dcx().fatal(error.to_string()),
    };
    let function = match plan.function_at(tcx, def) {
        Ok(function) => function,
        Err(error) => tcx.dcx().fatal(error.to_string()),
    };
    if let Some(function) = function.as_deref()
        && super::late_hir::native_signature(def, function)
    {
        super::late_hir::track_input(tcx, def);
        let signature = super::late_closure::native_signature(tcx, function).unwrap_or_else(|error| refuse(tcx, error));
        return rustc_middle::ty::EarlyBinder::bind(tcx, signature);
    }
    if let Some(function) = function.as_deref() {
        plan.query_inputs.track_signature(tcx, &function.name);
    }
    (rustc_interface::DEFAULT_QUERY_PROVIDERS.queries.fn_sig)(tcx, def).map_bound(|signature| {
        let sites = function
            .as_deref()
            .map_or(&[][..], |function| function.generic_loans.as_slice());
        let retained = match crate::generic_loans::signature(tcx, signature, sites) {
            Ok(signature) => signature,
            Err(error) => refuse(tcx, error),
        };
        let retained = match function.as_deref() {
            Some(function) => {
                match crate::retained_result_loans::signature(tcx, retained, function.retained_result_source) {
                    Ok(signature) => signature,
                    Err(error) => refuse(tcx, error),
                }
            }
            None => retained,
        };
        crate::native_loans::signature(tcx, retained)
    })
}

/// Supply planned MIR from the selected owner, releasing its executable after the final query consumes it.
pub(super) fn mir_built<'tcx>(tcx: TyCtxt<'tcx>, def: LocalDefId) -> &'tcx Steal<Body<'tcx>> {
    use super::native_frames::MirKind;

    super::late_hir::track_input(tcx, def);
    if super::late_hir::owns(def) == Some(false) && super::late_hir::owns(tcx.local_parent(def)) != Some(true) {
        return (rustc_interface::DEFAULT_QUERY_PROVIDERS.queries.mir_built)(tcx, def);
    }
    let plan = match active_plan() {
        Ok(plan) => plan,
        Err(error) => tcx.dcx().fatal(error.to_string()),
    };
    let read = match plan.mir_function(tcx, def) {
        Ok(Some(read)) => read,
        Ok(None) => return (rustc_interface::DEFAULT_QUERY_PROVIDERS.queries.mir_built)(tcx, def),
        Err(error) => tcx.dcx().fatal(error.to_string()),
    };
    let function = read.function();
    super::query_report::evaluated(tcx, def.to_def_id(), DepKind::mir_built);
    plan.query_inputs.track_body(tcx, &function.name);
    let result = match read.kind() {
        Some(MirKind::Ordinary) => bodies::body(tcx, def, function),
        Some(MirKind::GeneratorConstructor) => crate::captured_generators::constructor(tcx, def, function),
        Some(MirKind::Coroutine) => crate::coroutines::body(tcx, def, function),
        Some(MirKind::GeneratorCallback) => crate::captured_generators::callback(tcx, def, function),
        Some(MirKind::ClosureCallback) => {
            let lifted = match crate::closures::constructor(function)
                .map(|(name, _)| plan.function(name))
                .transpose()
            {
                Ok(lifted) => lifted.flatten(),
                Err(error) => tcx.dcx().fatal(error.to_string()),
            };
            crate::closures::callback(tcx, def, function, lifted.as_deref())
        }
        None => {
            drop(read);
            return (rustc_interface::DEFAULT_QUERY_PROVIDERS.queries.mir_built)(tcx, def);
        }
    };
    match result {
        Ok(body) => {
            if let Err(error) = read.finish() {
                tcx.dcx().fatal(error.to_string());
            }
            tcx.alloc_steal_mir(body)
        }
        Err(error) => refuse(tcx, error),
    }
}
