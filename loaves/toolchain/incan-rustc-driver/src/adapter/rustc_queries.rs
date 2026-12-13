//! Planned native types, the active plan, refusals, and the native alias, signature and MIR queries.

use super::active_plan::MirSource;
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

/// Keep refinement on the same request and the same reader generation as the callbacks own.
pub(super) fn replace_active_plan(expected: &Arc<PlanReader>, reader: Arc<PlanReader>) -> Result<(), DriverError> {
    REQUEST_PLAN.with(|slot| {
        let mut slot = slot.borrow_mut();
        match slot.as_mut() {
            Some(current) if Arc::ptr_eq(current, expected) => {
                *current = reader;
                Ok(())
            }
            _ => Err(DriverError::State),
        }
    })
}

/// Retire the last preflight body reader before analysis starts, keeping only the product provider's owner leases.
pub(super) fn release_preflight_bodies(reader: Arc<PlanReader>) -> Result<(), DriverError> {
    REQUEST_PLAN.with(|slot| {
        let mut slot = slot.borrow_mut();
        if !slot.as_ref().is_some_and(|current| Arc::ptr_eq(current, &reader)) {
            return Err(DriverError::State);
        }
        drop(slot.take());
        let mut owned = Arc::try_unwrap(reader).map_err(|_| {
            DriverError::Invocation("the native preflight reader is still borrowed after expansion".into())
        })?;
        owned.release_preflight_bodies()?;
        *slot = Some(Arc::new(owned));
        Ok(())
    })
}

/// Release the reader on the compiler thread after rustc leaves the global query context.
pub(super) fn retire_active_plan() -> Result<(), DriverError> {
    REQUEST_PLAN.with(|slot| {
        let reader = slot.borrow_mut().take().ok_or(DriverError::State)?;
        reader.finish_checked_report()?;
        drop(reader);
        Ok(())
    })
}

/// Get this thread's request plan without retaining the slot borrow across nested rustc queries.
pub(crate) fn active_plan() -> Result<Arc<PlanReader>, DriverError> {
    REQUEST_PLAN.with(|slot| slot.borrow().as_ref().map(Arc::clone).ok_or(DriverError::State))
}

/// Publish the first typed adapter refusal. Remaining queries can unwind without replacing its diagnostic.
pub(super) fn refuse(tcx: TyCtxt<'_>, error: PlanError) -> ! {
    if let Ok(mut failure) = FAILURE.lock() {
        if failure.is_some() {
            drop(failure);
            rustc_span::fatal_error::FatalError.raise();
        }
        let message = error.to_string();
        *failure = Some(error);
        drop(failure);
        tcx.dcx().fatal(message);
    }
    tcx.dcx().fatal(error.to_string())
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
    let function = selected_function(tcx, def, &plan).map(|(_, owner)| owner);
    if let Some(owner) = function
        && let Some(declaration) = plan.declarations_for(&plan).function(&owner.name)
        && super::late_hir::native_signature(def, &declaration)
    {
        super::late_hir::track_input(tcx, def);
        plan.query_inputs.track_signature(tcx, &owner.name);
        let signature =
            super::late_closure::native_signature(tcx, &declaration).unwrap_or_else(|error| refuse(tcx, error));
        return rustc_middle::ty::EarlyBinder::bind(tcx, signature);
    }
    if let Some(function) = function {
        plan.query_inputs.track_signature(tcx, &function.name);
    }
    (rustc_interface::DEFAULT_QUERY_PROVIDERS.queries.fn_sig)(tcx, def).map_bound(|signature| {
        let sites = function.map_or(&[][..], |function| function.generic_loans.as_slice());
        let retained = match crate::generic_loans::signature(tcx, signature, sites) {
            Ok(signature) => signature,
            Err(error) => refuse(tcx, error),
        };
        let retained = match function {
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

/// Select the admitted mixed owner or the exact declaration of an ordinary native partition.
fn selected_function<'a>(
    tcx: TyCtxt<'_>,
    def: LocalDefId,
    plan: &'a PlanReader,
) -> Option<(usize, &'a super::active_plan::NativeQueryOwner)> {
    if !super::late_hir::active() {
        return plan.function_at(tcx, def);
    }
    if let Some(function) = super::late_hir::adopted_body(def, plan) {
        return Some(function);
    }
    if tcx.def_kind(def) == rustc_hir::def::DefKind::Fn && super::late_hir::owns(def) == Some(true) {
        return plan.query_owner(tcx.opt_item_name(def.to_def_id())?.as_str());
    }
    None
}

/// Get the primary compiler-injected closure or coroutine of a planned function. A nested or later closure
/// belongs to rustc, even if its parent has the same spelling as a planned item.
fn planned_closure_owner(tcx: TyCtxt<'_>, def: LocalDefId) -> Option<LocalDefId> {
    let id = def.to_def_id();
    if tcx.def_kind(id) != rustc_hir::def::DefKind::Closure || tcx.def_key(id).disambiguated_data.disambiguator != 0 {
        return None;
    }
    tcx.parent(id).as_local()
}

/// Supply planned MIR from the selected owner. Native placeholders and generated items retain stock MIR.
pub(super) fn mir_built<'tcx>(tcx: TyCtxt<'tcx>, def: LocalDefId) -> &'tcx Steal<Body<'tcx>> {
    super::late_hir::track_input(tcx, def);
    if super::late_hir::owns(def) == Some(false) && super::late_hir::owns(tcx.local_parent(def)) != Some(true) {
        return (rustc_interface::DEFAULT_QUERY_PROVIDERS.queries.mir_built)(tcx, def);
    }
    let plan = match active_plan() {
        Ok(plan) => plan,
        Err(error) => tcx.dcx().fatal(error.to_string()),
    };
    let closure_owner = planned_closure_owner(tcx, def);
    let Some((position, function)) = selected_function(tcx, closure_owner.unwrap_or(def), &plan) else {
        return (rustc_interface::DEFAULT_QUERY_PROVIDERS.queries.mir_built)(tcx, def);
    };
    super::query_report::evaluated(tcx, def.to_def_id(), DepKind::mir_built);
    let source = function.mir_source(plan.injected_body(&function.name), closure_owner.is_some());
    let mut lease = None;
    let body = match source {
        MirSource::Stock => return (rustc_interface::DEFAULT_QUERY_PROVIDERS.queries.mir_built)(tcx, def),
        MirSource::Frame { .. } | MirSource::Coroutine => {
            plan.query_inputs.track_body(tcx, &function.name);
            let frame = lease.insert(
                plan.take_body(position, function)
                    .unwrap_or_else(|error| refuse(tcx, error)),
            );
            match source {
                MirSource::Coroutine => crate::coroutines::body(tcx, def, frame),
                MirSource::Frame {
                    generator: Some(generator),
                } => crate::captured_generators::constructor(tcx, def, frame, generator),
                _ => bodies::body(tcx, def, frame),
            }
        }
        MirSource::GeneratorCallback(generator) => {
            plan.query_inputs.track_callback(tcx, &function.name);
            crate::captured_generators::callback(tcx, def, &function.name, generator)
        }
        MirSource::ClosureCallback(closure) => {
            plan.query_inputs.track_callback(tcx, &function.name);
            crate::closures::callback(tcx, def, &function.name, closure)
        }
    };
    match body {
        Ok(body) => {
            let mir = tcx.alloc_steal_mir(body);
            drop(lease);
            mir
        }
        Err(error) => refuse(tcx, error),
    }
}
