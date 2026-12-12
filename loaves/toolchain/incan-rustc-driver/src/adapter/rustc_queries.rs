//! Planned native types, the active plan, refusals, and the native alias, signature and MIR queries.

use super::{
    Arc, Body, COMPILATION, Carrier, DriverError, FAILURE, LocalDefId, PlanError, PlanReader, PlanType, Steal, Ty,
    TyCtxt,
    active_plan::{self},
    bodies, callees, declarations, types,
};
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

/// The existing selected input and HIR map read by its query.
struct TrackedDefinition<'tcx, 'plan> {
    input: &'plan active_plan::DefinitionInput,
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
    let tracked = super::late_hir::adopted_body(def, plan)
        .and_then(|function| plan.function_input(&function.name))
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
/// as a source-owned alias lifetime. Ordinary source aliases keep rustc's provider.
pub(super) fn native_alias_type<'tcx>(
    tcx: TyCtxt<'tcx>,
    def: LocalDefId,
) -> rustc_middle::ty::EarlyBinder<'tcx, Ty<'tcx>> {
    if tcx.def_kind(def) != rustc_hir::def::DefKind::TyAlias || !tcx.parent(def.to_def_id()).is_crate_root() {
        return (rustc_interface::DEFAULT_QUERY_PROVIDERS.queries.type_of)(tcx, def);
    }
    let plan = match active_plan() {
        Ok(plan) => plan,
        Err(error) => tcx.dcx().fatal(error.to_string()),
    };
    let _ = track_definition(tcx, def, &plan);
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
    let plan = match active_plan() {
        Ok(plan) => plan,
        Err(error) => tcx.dcx().fatal(error.to_string()),
    };
    if let Some(function) = planned_function(tcx, def, &plan)
        && super::late_hir::native_signature(def, function)
    {
        super::late_hir::track_input(tcx, def);
        let signature = super::late_closure::native_signature(tcx, function).unwrap_or_else(|error| refuse(tcx, error));
        return rustc_middle::ty::EarlyBinder::bind(tcx, signature);
    }
    let tracked = track_definition(tcx, def, &plan);
    (rustc_interface::DEFAULT_QUERY_PROVIDERS.queries.fn_sig)(tcx, def).map_bound(|signature| {
        let sites = planned_function(tcx, def, &plan).map_or(&[][..], |function| function.generic_loans.as_slice());
        let retained = match crate::generic_loans::signature(tcx, signature, sites) {
            Ok(signature) => signature,
            Err(error) => refuse(tcx, error),
        };
        let function = planned_function(tcx, def, &plan);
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
        if let (Some(function), Some(tracked)) = (function, tracked.as_ref())
            && function.name == "main"
        {
            record_main_signature(tcx, def, &plan, function, tracked, (signature, native));
        }
        native
    })
}

/// Observe the already-computed closed main signature and exactly the HIR attribute map the provider read.
fn record_main_signature<'tcx>(
    tcx: TyCtxt<'tcx>,
    def: LocalDefId,
    plan: &PlanReader,
    function: &crate::plan::Function,
    tracked: &TrackedDefinition<'tcx, '_>,
    (stock, native): (rustc_middle::ty::PolyFnSig<'tcx>, rustc_middle::ty::PolyFnSig<'tcx>),
) {
    if std::env::var_os("INCAN_NATIVE_TIMING").as_deref() != Some(std::ffi::OsStr::new("incremental"))
        || incan_driver::invocation_inputs::setting("INCAN_NATIVE_FINGERPRINT_REPORT").is_none()
        || std::env::var_os("INCAN_ENGINE_TRACE").is_none()
    {
        return;
    }
    let input = tracked.input;
    let selected = tracked.hir.is_owner()
        && tracked.hir.owner.def_id == def
        && plan
            .function_input(&function.name)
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
        && function.return_type == PlanType::Unit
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

/// Select only the plan's source-named root functions; synthesized closures retain their separate contracts.
pub(super) fn planned_function<'plan>(
    tcx: TyCtxt<'_>,
    def: LocalDefId,
    plan: &'plan PlanReader,
) -> Option<&'plan crate::plan::Function> {
    if let Some(function) = super::late_hir::adopted_body(def, plan) {
        return Some(function);
    }
    if tcx.def_kind(def) != rustc_hir::def::DefKind::Fn
        || !super::late_hir::owns(def).unwrap_or_else(|| declared_at_root(tcx, def))
    {
        return None;
    }
    plan.function(tcx.opt_item_name(def.to_def_id())?.as_str())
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

/// Override only source-named planned functions; all compiler-generated items retain rustc's provider.
pub(super) fn mir_built<'tcx>(tcx: TyCtxt<'tcx>, def: LocalDefId) -> &'tcx Steal<Body<'tcx>> {
    super::late_hir::track_input(tcx, def);
    if super::late_hir::owns(def) == Some(false) && super::late_hir::owns(tcx.local_parent(def)) != Some(true) {
        return (rustc_interface::DEFAULT_QUERY_PROVIDERS.queries.mir_built)(tcx, def);
    }
    let plan = match active_plan() {
        Ok(plan) => plan,
        Err(error) => tcx.dcx().fatal(error.to_string()),
    };
    let _ = track_definition(tcx, def, &plan);
    let function = planned_function(tcx, def, &plan);
    match function {
        // A closure constructor keeps rustc's own body, built from its injected boxing expression.
        Some(function)
            if crate::closures::constructor(function).is_some()
                || crate::shared_callables::constructor(function).is_some()
                || function.is_async
                || function.future_callee.is_some() =>
        {
            (rustc_interface::DEFAULT_QUERY_PROVIDERS.queries.mir_built)(tcx, def)
        }
        Some(function) => match if crate::captured_generators::producer(function).is_some() {
            crate::captured_generators::constructor(tcx, def, function)
        } else {
            bodies::body(tcx, def, function)
        } {
            Ok(body) => tcx.alloc_steal_mir(body),
            Err(error) => refuse(tcx, error),
        },
        None => {
            let parent = tcx.parent(def.to_def_id());
            let coroutine = plan.functions.iter().find(|function| {
                function.is_async
                    && tcx.def_kind(def) == rustc_hir::def::DefKind::Closure
                    && tcx
                        .opt_item_name(parent)
                        .is_some_and(|name| name.as_str() == function.name)
            });
            if let Some(function) = coroutine {
                return match crate::coroutines::body(tcx, def, function) {
                    Ok(body) => tcx.alloc_steal_mir(body),
                    Err(error) => refuse(tcx, error),
                };
            }
            let constructor = plan.functions.iter().find(|function| {
                tcx.def_kind(def) == rustc_hir::def::DefKind::Closure
                    && tcx
                        .opt_item_name(parent)
                        .is_some_and(|name| name.as_str() == function.name)
                    && crate::captured_generators::producer(function).is_some()
            });
            let closure = plan.functions.iter().find(|function| {
                tcx.def_kind(def) == rustc_hir::def::DefKind::Closure
                    && tcx
                        .opt_item_name(parent)
                        .is_some_and(|name| name.as_str() == function.name)
                    && crate::closures::constructor(function).is_some()
            });
            match (constructor, closure) {
                (Some(function), _) => match crate::captured_generators::callback(tcx, def, function) {
                    Ok(body) => tcx.alloc_steal_mir(body),
                    Err(error) => refuse(tcx, error),
                },
                (None, Some(function)) => match crate::closures::callback(tcx, def, function) {
                    Ok(body) => tcx.alloc_steal_mir(body),
                    Err(error) => refuse(tcx, error),
                },
                (None, None) => (rustc_interface::DEFAULT_QUERY_PROVIDERS.queries.mir_built)(tcx, def),
            }
        }
    }
}
