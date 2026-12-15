//! Planned native types, the active plan, refusals, and the native alias, signature and MIR queries.

use super::active_plan::{DefinitionInput, MirSource};
use super::{
    Arc, Body, COMPILATION, Carrier, DriverError, FAILURE, LocalDefId, PlanError, PlanReader, Steal, Ty, TyCtxt,
    bodies, callees, declarations, types,
};
use crate::plan::PlanType;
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

/// Switch the active query reader after native metadata refines the request's declarations.
pub(super) fn replace_active_plan(previous: &Arc<PlanReader>, next: Arc<PlanReader>) -> Result<(), DriverError> {
    REQUEST_PLAN.with(|slot| {
        let mut slot = slot.borrow_mut();
        if !slot.as_ref().is_some_and(|reader| Arc::ptr_eq(previous, reader)) {
            return Err(DriverError::State);
        }
        *slot = Some(next);
        Ok(())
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

/// The existing selected input and HIR map read by its query.
struct TrackedDefinition<'tcx, 'plan> {
    input: &'plan DefinitionInput,
    hir: rustc_hir::HirId,
    attrs: &'tcx rustc_hir::AttributeMap<'tcx>,
}

/// Register the HIR owner carrying this definition's complete plan-record fingerprint as a query dependency.
fn track_definition<'tcx, 'plan>(
    tcx: TyCtxt<'tcx>,
    def: LocalDefId,
    plan: &'plan PlanReader,
) -> Option<TrackedDefinition<'tcx, 'plan>> {
    let direct = tcx.opt_item_name(def.to_def_id()).map(|name| name.as_str().to_owned());
    let parent = tcx
        .opt_item_name(tcx.parent(def.to_def_id()))
        .map(|name| name.as_str().to_owned());
    let tracked = super::late_hir::adopted_name(def)
        .and_then(|name| plan.function_input(name.as_str()))
        .or_else(|| {
            direct
                .as_deref()
                .and_then(|name| plan.function_input(name).or_else(|| plan.alias_input(name)))
        })
        .or_else(|| parent.as_deref().and_then(|name| plan.function_input(name)));
    let input = tracked?;
    let hir = tcx.local_def_id_to_hir_id(def);
    let attrs = tcx.hir_attr_map(hir.owner);
    Some(TrackedDefinition { input, hir, attrs })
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
        let native = crate::native_loans::signature(tcx, retained);
        if let Some(owner) = function
            && owner.name == "main"
            && let Some(declaration) = plan.callable_declaration(&owner.name)
        {
            record_main_signature(tcx, def, &plan, &declaration, (signature, native));
        }
        native
    })
}

/// Observe the already-computed closed main signature and exactly the HIR attribute map the provider read.
fn record_main_signature<'tcx>(
    tcx: TyCtxt<'tcx>,
    def: LocalDefId,
    plan: &PlanReader,
    function: &crate::native_declarations::CallableDeclaration<'_>,
    (stock, native): (rustc_middle::ty::PolyFnSig<'tcx>, rustc_middle::ty::PolyFnSig<'tcx>),
) {
    if std::env::var_os("INCAN_NATIVE_TIMING").as_deref() != Some(std::ffi::OsStr::new("incremental"))
        || incan_driver::invocation_inputs::setting("INCAN_NATIVE_FINGERPRINT_REPORT").is_none()
        || std::env::var_os("INCAN_ENGINE_TRACE").is_none()
    {
        return;
    }
    let Some(tracked) = track_definition(tcx, def, plan) else {
        return;
    };
    let input = tracked.input;
    let selected = tracked.hir.is_owner()
        && tracked.hir.owner.def_id == def
        && plan
            .function_input(function.name)
            .is_some_and(|current| std::ptr::eq(current, input));
    let mut markers = tracked
        .attrs
        .get(tracked.hir.local_id)
        .iter()
        .filter_map(rustc_hir::Attribute::doc_str)
        .filter_map(|doc| doc.as_str().strip_prefix("incan-native-input:").map(str::to_owned));
    let marker = markers.next().filter(|_| markers.next().is_none());
    let raw = stock.skip_binder();
    let closed = function.parameters.is_empty()
        && *function.return_type == PlanType::Unit
        && !function.is_async
        && function.future_callee.is_none()
        && function.attributes.is_empty()
        && function.signature_lifetimes.iter().all(Vec::is_empty)
        && function.generic_loans.is_empty()
        && function.retained_result_source < 0
        && stock.bound_vars().is_empty()
        && raw.inputs().is_empty()
        && raw.output().is_unit()
        && raw.abi() == rustc_abi::ExternAbi::Rust
        && raw.safety() == rustc_hir::Safety::Safe
        && !raw.c_variadic();
    let record = serde_json::json!({
        "owner": format!("{:?}", tcx.def_path_hash(def.to_def_id())),
        "source": function.span.file.as_str(),
        "input": format!("{}\t{}\t{}\t{}", input.identity(), function.name, input.fingerprint(), input.partition()),
        "marker": marker,
        "selected": selected,
        "closed": closed,
        "typed_equal": stock == native,
    });
    incan_frontend::trace_flags::emit(
        incan_frontend::trace_flags::Category::NativeTiming,
        &format!("native-fn-sig: {record}"),
    );
}

/// A planned callable is declared at the crate root or in one of the root's callable partition modules.
pub(super) fn declared_at_root(tcx: TyCtxt<'_>, def: LocalDefId) -> bool {
    let parent = tcx.parent(def.to_def_id());
    parent.is_crate_root()
        || (tcx.def_kind(parent) == rustc_hir::def::DefKind::Mod
            && tcx.parent(parent).is_crate_root()
            && tcx
                .opt_item_name(parent)
                .is_some_and(|name| name.as_str().starts_with(declarations::PARTITION_MODULE_PREFIX)))
}

/// Select the admitted mixed owner or the exact declaration of an ordinary native partition.
fn selected_function<'a>(
    tcx: TyCtxt<'_>,
    def: LocalDefId,
    plan: &'a PlanReader,
) -> Option<(usize, &'a super::active_plan::NativeQueryOwner)> {
    if super::late_hir::active() {
        super::late_hir::selected_owner(tcx, def, plan)
    } else {
        plan.function_at(tcx, def)
    }
}

/// Get the primary compiler-injected closure or coroutine of a planned function. A nested or later closure
/// belongs to rustc, even if its parent has the same spelling as a planned item.
fn planned_closure_owner(tcx: TyCtxt<'_>, def: LocalDefId) -> Option<LocalDefId> {
    let id = def.to_def_id();
    if tcx.def_kind(id) != rustc_hir::def::DefKind::Closure {
        return None;
    }
    let parent = tcx.parent(id).as_local()?;
    let primary = super::late_hir::callback_owner(def, parent)
        .unwrap_or_else(|| tcx.def_key(id).disambiguated_data.disambiguator == 0);
    primary.then_some(parent)
}

/// Supply planned MIR from the selected owner and refuse an unclaimed native placeholder.
pub(super) fn mir_built<'tcx>(tcx: TyCtxt<'tcx>, def: LocalDefId) -> &'tcx Steal<Body<'tcx>> {
    super::late_hir::track_input(tcx, def);
    if super::late_hir::owns(def) == Some(false) && super::late_hir::owns(tcx.local_parent(def)) != Some(true) {
        return placeholders::stock_mir(tcx, def);
    }
    let plan = match active_plan() {
        Ok(plan) => plan,
        Err(error) => tcx.dcx().fatal(error.to_string()),
    };
    let _ = track_definition(tcx, def, &plan);
    let closure_owner = planned_closure_owner(tcx, def);
    let Some((position, function)) = selected_function(tcx, closure_owner.unwrap_or(def), &plan) else {
        return placeholders::stock_mir(tcx, def);
    };
    super::query_report::evaluated(tcx, def.to_def_id(), DepKind::mir_built);
    let source = function.mir_source(plan.injected_body(&function.name), closure_owner.is_some());
    let mut lease = None;
    let body = match source {
        MirSource::Stock => return placeholders::stock_mir(tcx, def),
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
        Ok(mut body) => {
            body.span = crate::spans::debug_root_span(body.span, tcx.def_span(def));
            let mir = tcx.alloc_steal_mir(body);
            drop(lease);
            mir
        }
        Err(error) => refuse(tcx, error),
    }
}

#[path = "placeholders.rs"]
pub(super) mod placeholders;
