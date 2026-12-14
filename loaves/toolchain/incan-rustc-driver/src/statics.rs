//! Native storage for computed module statics and the accessors planned code calls.
//!
//! Legacy declares a computed static as `static S: LazyLock<StaticCell<T>> = LazyLock::new(|| StaticCell::new(init))`
//! (RFC 052): the value is computed once, by whichever comes first of the module's declaration-order forcing and a
//! read, and lives behind a read-write lock. The adapter declares the same lazily initialized, lock-guarded storage,
//! `LazyLock<RwLock<T>>`, initialized by the static's planned initializer function, together with load/store/force
//! accessors and guarded method accessors. Load returns a clone of the current value, store replaces it, and force
//! initializes it unless it already is. A guarded accessor holds the actual storage lock throughout the selected
//! planned method call. The storage and accessors keep rustc's own MIR; only initializers and selected methods are
//! planned bodies.

use crate::ast_build::{RUST_CLONE_SYMBOL, function_pointer, ident, path_ty};
use crate::plan::{CalleeKind, Function, ListLeaf, PlanType, StaticCell, TerminatorKind, tuple_element_type};
use crate::{declarations, error::PlanError, plan::Plan};
use incan_mir_plan_native::plan::static_accessor_name;
use rustc_ast as ast;
use rustc_middle::ty::{self, Ty, TyCtxt};
use rustc_span::{Span, Symbol};
use std::collections::BTreeSet;
use thin_vec::{ThinVec, thin_vec};

/// The unit operand of a call `incan_lowering::is_unit_keyed_runtime_call` names: this crate's stable id, in place of
/// the plan's 0.
///
/// The runtime keeps one cell table per carrier for the whole process, and every unit (a Loaf, or the program)
/// numbers its statics from 0, so a cell is keyed by its unit and its slot; rustc gives every crate of one build its
/// own stable id.
pub(crate) fn unit_operand<'tcx>(tcx: TyCtxt<'tcx>, span: Span) -> rustc_middle::mir::Operand<'tcx> {
    let unit = tcx.stable_crate_id(rustc_hir::def_id::LOCAL_CRATE).as_u64();
    rustc_middle::mir::Operand::const_from_scalar(
        tcx,
        tcx.types.u64,
        rustc_middle::mir::interpret::Scalar::from_u64(unit),
        span,
    )
}

/// Name the guarded accessor for one exact storage slot and selected planned method.
pub(crate) fn method_name(slot: i64, method: &str) -> String {
    format!("__incan_static_method_{slot}_{method}")
}

/// Require an exact guarded cell carrier and a result that outlives the guard. List element writes take the same
/// exclusive guard as dictionary insertions and model writes.
pub(crate) fn method_target<'plan>(plan: &'plan Plan, slot: i64, name: &str) -> Result<&'plan Function, PlanError> {
    let cell = cell(plan, slot)?;
    let method = plan
        .functions
        .iter()
        .find(|method| method.name == name)
        .ok_or_else(|| PlanError::UnknownCallee(name.into()))?;
    let receiver = method.parameters.first().ok_or_else(|| PlanError::Invalid {
        function: name.into(),
        reason: "unsupported static method without receiver".into(),
    })?;
    let (carrier, _) = incan_lowering::reference_contract(&receiver.ty).map_err(|reason| PlanError::Invalid {
        function: method.name.clone(),
        reason,
    })?;
    if cell.ty != carrier || !result_outlives_guard(plan, method, None) {
        return Err(PlanError::Invalid {
            function: method.name.clone(),
            reason: "unsupported static method carrier or escaping result".into(),
        });
    }
    Ok(method)
}

/// Whether a guarded method's result borrows nothing from the storage its guard protects. A dictionary reader
/// returns a clone of the value type the cell itself stores, which a static can only hold when it is owned.
fn result_outlives_guard(plan: &Plan, method: &Function, tcx: Option<TyCtxt<'_>>) -> bool {
    if let Some(PlanType::DictRef(_, value)) = method.parameters.first().map(|receiver| &receiver.ty)
        && crate::plan::list_leaf_type(&value) == method.return_type
    {
        return true;
    }
    guard_owned_result(plan, &method.return_type, &mut BTreeSet::new(), tcx)
        || (method
            .parameters
            .first()
            .and_then(|receiver| incan_lowering::reference_contract(&receiver.ty).ok())
            .is_some_and(|(carrier, mutable)| !mutable && carrier == method.return_type)
            && native_result_is_owned(tcx, &method.return_type))
}

/// Require owned source layouts and defer opaque native ownership to the exact metadata type. Preflight has no
/// native type context; `verify_method_results` must discharge those provisional native results before MIR is built.
/// Borrowed source fields and recursive source layouts remain refused.
fn guard_owned_result(
    plan: &Plan,
    ty: &PlanType,
    visiting: &mut BTreeSet<(bool, i64)>,
    tcx: Option<TyCtxt<'_>>,
) -> bool {
    if incan_lowering::numeric_carrier(ty) {
        return true;
    }
    match ty {
        PlanType::Bool
        | PlanType::Unit
        | PlanType::String
        | PlanType::FunctionPointer(_)
        | PlanType::Decimal
        | PlanType::FrozenStr
        | PlanType::FrozenBytes
        | PlanType::StaticText
        | PlanType::StaticBytes => true,
        PlanType::TypeToken(elements) => elements.len() == 1,
        // A frozen collection is a view of `'static` storage: it borrows nothing from the guarded cell.
        PlanType::FrozenCollection(..) => true,
        PlanType::List(leaf, depth) => *depth > 0 && guard_owned_leaf(plan, leaf, visiting, tcx),
        PlanType::Set(leaf) => guard_owned_leaf(plan, leaf, visiting, tcx),
        PlanType::Dict(key, value) => {
            guard_owned_leaf(plan, key, visiting, tcx) && guard_owned_leaf(plan, value, visiting, tcx)
        }
        PlanType::Tuple(elements) => elements
            .iter()
            .all(|element| guard_owned_result(plan, &tuple_element_type(&element), visiting, tcx)),
        PlanType::Model(index, name) => {
            if !visiting.insert((false, *index)) {
                return false;
            }
            let admitted = usize::try_from(*index)
                .ok()
                .and_then(|index| plan.models.get(index))
                .is_some_and(|model| {
                    model.name == *name
                        && if model.library_item.is_empty() {
                            model
                                .fields
                                .iter()
                                .all(|field| guard_owned_result(plan, &field.ty, visiting, tcx))
                        } else {
                            native_result_is_owned(tcx, ty)
                        }
                });
            visiting.remove(&(false, *index));
            admitted
        }
        PlanType::Enum(index, name) => {
            if !visiting.insert((true, *index)) {
                return false;
            }
            let admitted = usize::try_from(*index)
                .ok()
                .and_then(|index| plan.enums.get(index))
                .is_some_and(|owner| {
                    owner.name == *name
                        && if !owner.library_item.is_empty() {
                            native_result_is_owned(tcx, ty)
                        } else {
                            !owner.variants.is_empty()
                                && owner.variants.iter().all(|variant| {
                                    variant
                                        .fields
                                        .iter()
                                        .all(|field| guard_owned_result(plan, field, visiting, tcx))
                                })
                        }
                });
            visiting.remove(&(true, *index));
            admitted
        }
        _ => false,
    }
}

/// Recurse through each owned collection's exact element representation without accepting borrowed model fields.
fn guard_owned_leaf(
    plan: &Plan,
    leaf: &ListLeaf,
    visiting: &mut BTreeSet<(bool, i64)>,
    tcx: Option<TyCtxt<'_>>,
) -> bool {
    match leaf {
        ListLeaf::Reference(_)
        | ListLeaf::Closure(_)
        | ListLeaf::ExclusiveClosure(_)
        | ListLeaf::Parameter(..)
        | ListLeaf::Applied(..) => false,
        ListLeaf::Model(index, name) => guard_owned_result(plan, &PlanType::Model(*index, name.clone()), visiting, tcx),
        ListLeaf::Enum(index, name) => guard_owned_result(plan, &PlanType::Enum(*index, name.clone()), visiting, tcx),
        ListLeaf::Tuple(elements) => guard_owned_result(plan, &PlanType::Tuple(elements.clone()), visiting, tcx),
        ListLeaf::FrozenCollection(name, elements) => guard_owned_result(
            plan,
            &PlanType::FrozenCollection(name.clone(), elements.clone()),
            visiting,
            tcx,
        ),
        ListLeaf::TypeToken(represented) => {
            represented.len() == 1 && guard_owned_result(plan, &PlanType::TypeToken(represented.clone()), visiting, tcx)
        }
        ListLeaf::List(elements, depth) => {
            *depth > 0
                && elements.len() == 1
                && elements
                    .iter()
                    .all(|element| guard_owned_leaf(plan, element, visiting, tcx))
        }
        ListLeaf::Dict(elements) => {
            elements.len() == 2
                && elements
                    .iter()
                    .all(|element| guard_owned_leaf(plan, element, visiting, tcx))
        }
        ListLeaf::Set(elements) => {
            elements.len() == 1
                && elements
                    .iter()
                    .all(|element| guard_owned_leaf(plan, element, visiting, tcx))
        }
        ListLeaf::Int
        | ListLeaf::Float
        | ListLeaf::Bool
        | ListLeaf::Str
        | ListLeaf::U8
        | ListLeaf::Numeric(_)
        | ListLeaf::USize
        | ListLeaf::Unit
        | ListLeaf::Never
        | ListLeaf::Decimal
        | ListLeaf::FrozenStr
        | ListLeaf::FrozenBytes
        | ListLeaf::FunctionPointer(_) => true,
    }
}

/// Discharge provisional native results against rustc's exact instantiated type. An opaque ADT can hide borrowed
/// storage only through its lifetime or type arguments; no nonstatic region may escape the guard. Function pointers
/// own their pointer independently of the argument and result lifetimes bound by their callable signature.
fn native_result_is_owned(tcx: Option<TyCtxt<'_>>, planned: &PlanType) -> bool {
    let Some(tcx) = tcx else { return true };
    crate::types::native_type(tcx, planned).is_ok_and(native_type_is_owned)
}

/// Inspect native ownership arguments, including metadata defaults and expanded aliases, without guessing hidden
/// fields or accepting erased lifetimes. Unresolved projections and pointer carriers grant no ownership proof.
fn native_type_is_owned(value: Ty<'_>) -> bool {
    match value.kind() {
        ty::Adt(_, arguments) => arguments.iter().all(|argument| match argument.kind() {
            ty::GenericArgKind::Lifetime(region) => region.is_static(),
            ty::GenericArgKind::Type(value) => native_type_is_owned(value),
            ty::GenericArgKind::Const(_) => true,
        }),
        ty::Tuple(elements) => elements.iter().all(native_type_is_owned),
        ty::Array(element, _) | ty::Slice(element) => native_type_is_owned(*element),
        ty::Ref(region, element, _) => region.is_static() && native_type_is_owned(*element),
        ty::Bool | ty::Char | ty::Int(_) | ty::Uint(_) | ty::Float(_) | ty::Str | ty::Never | ty::FnPtr(..) => true,
        _ => false,
    }
}

/// Validate every selected static method result after native aliases resolve and before any planned MIR is built.
/// This is the ownership half of `method_target`; a provisional opaque result is never executable without it.
pub(crate) fn verify_method_results(tcx: TyCtxt<'_>, plan: &Plan) -> Result<(), PlanError> {
    for function in &plan.functions {
        for block in &function.blocks {
            let TerminatorKind::Call(callee, ..) = &block.terminator.kind else {
                continue;
            };
            let (method, name) = match &callee.kind {
                CalleeKind::StaticMethod(slot, name) => (method_target(plan, *slot, name)?, name),
                CalleeKind::LinkedStaticMethod(path, name) => (linked_method_target(plan, path, name)?, name),
                _ => continue,
            };
            if !result_outlives_guard(plan, method, Some(tcx)) {
                return Err(PlanError::Invalid {
                    function: name.clone(),
                    reason: "static method result contains a borrowed or unresolved native carrier".into(),
                });
            }
        }
    }
    Ok(())
}

/// Resolve a consumer helper only when its receiver mutability agrees with the producer callback operation.
pub(crate) fn linked_method_target<'plan>(
    plan: &'plan Plan,
    path: &str,
    method: &str,
) -> Result<&'plan Function, PlanError> {
    let Some((root, item)) = path.split_once("::") else {
        return Err(PlanError::UnknownCallee(path.into()));
    };
    let prefix = incan_semantics_core::body_ir::LINKED_STATIC_ACCESSOR_PREFIX;
    let Some(operation) = item.strip_prefix(prefix) else {
        return Err(PlanError::UnknownCallee(path.into()));
    };
    if root.is_empty() || item.contains("::") {
        return Err(PlanError::UnknownCallee(path.into()));
    }
    let function = plan
        .functions
        .iter()
        .find(|function| function.name == method)
        .ok_or_else(|| PlanError::UnknownCallee(method.into()))?;
    let matching_guard = function
        .parameters
        .first()
        .and_then(|parameter| incan_lowering::reference_contract(&parameter.ty).ok())
        .is_some_and(|(_, mutable)| operation.starts_with(if mutable { "with_mut_" } else { "with_ref_" }));
    if !matching_guard || !result_outlives_guard(plan, function, None) {
        return Err(PlanError::Invalid {
            function: method.into(),
            reason: "invalid linked static guard or escaping result".into(),
        });
    }
    Ok(function)
}

/// Name a consumer's native forwarder by the producer accessor and its specialized helper.
pub(crate) fn linked_method_name(path: &str, method: &str) -> String {
    format!("__incan_static_delegate_{}_{method}", hex::encode(path.as_bytes()))
}

/// Emit one forwarder per distinct producer operation and consumer helper selected by the native plan.
pub(crate) fn linked_method_items(plan: &Plan, span: Span) -> Result<Vec<Box<ast::Item>>, PlanError> {
    let selected = plan
        .functions
        .iter()
        .flat_map(|function| &function.blocks)
        .filter_map(|block| {
            let TerminatorKind::Call(callee, ..) = &block.terminator.kind else {
                return None;
            };
            let CalleeKind::LinkedStaticMethod(path, method) = &callee.kind else {
                return None;
            };
            Some((path.as_str(), method.as_str()))
        })
        .collect::<BTreeSet<_>>();
    let mut items = Vec::new();
    for (accessor, method) in selected {
        let method = linked_method_target(plan, accessor, method)?;
        items.extend(linked_method_forwarders(accessor, method, span)?);
    }
    Ok(items)
}

/// Pass an ordinary argument tuple to the producer under its native callback ABI, then unpack it inside the guard.
fn linked_method_forwarders(accessor: &str, method: &Function, span: Span) -> Result<[Box<ast::Item>; 2], PlanError> {
    let (receiver, parameters) = method
        .parameters
        .split_first()
        .ok_or_else(|| PlanError::UnknownCallee(method.name.clone()))?;
    let names = (0..parameters.len())
        .map(|position| format!("__arg_{position}"))
        .collect::<Vec<_>>();
    let result = || Some(declarations::ty(&method.return_type, span));
    let name = linked_method_name(accessor, &method.name);
    let callback = format!("{name}__callback");
    let mut forwarded = vec![path_expr(&["cell"], false, span)];
    forwarded.extend((0..names.len()).map(|position| {
        expression(
            ast::ExprKind::Field(
                path_expr(&["arguments"], false, span),
                ident(&position.to_string(), span),
            ),
            span,
        )
    }));
    let tuple_ty = Box::new(ast::Ty {
        id: ast::DUMMY_NODE_ID,
        kind: ast::TyKind::Tup(
            parameters
                .iter()
                .map(|parameter| declarations::ty(&parameter.ty, span))
                .collect(),
        ),
        span,
        tokens: None,
    });
    let adapter = function(
        &callback,
        vec![("cell", declarations::ty(&receiver.ty, span)), ("arguments", tuple_ty)],
        result(),
        vec![tail(call_local(&method.name, forwarded, span), span)],
        span,
    );
    let arguments = expression(
        ast::ExprKind::Tup(names.iter().map(|name| path_expr(&[name], false, span)).collect()),
        span,
    );
    let path = accessor.split("::").collect::<Vec<_>>();
    let wrapper = function(
        &name,
        names
            .iter()
            .zip(parameters)
            .map(|(name, parameter)| (name.as_str(), declarations::ty(&parameter.ty, span)))
            .collect(),
        result(),
        vec![tail(
            call(&path, vec![arguments, path_expr(&[&callback], false, span)], span),
            span,
        )],
        span,
    );
    Ok([adapter, wrapper])
}
/// Emit the cell and its selected operations. Only a snapshot call or export needs a whole-value clone.
pub(crate) fn cell_items(
    plan: &Plan,
    cell: &StaticCell,
    exports: &BTreeSet<&str>,
    span: Span,
) -> Result<Vec<Box<ast::Item>>, PlanError> {
    let mut load = exports.contains(load_name(cell.slot).as_str());
    let names = plan
        .functions
        .iter()
        .flat_map(|function| &function.blocks)
        .filter_map(|block| match &block.terminator.kind {
            TerminatorKind::Call(callee, ..) => match &callee.kind {
                CalleeKind::StaticLoad(slot) if *slot == cell.slot => {
                    load = true;
                    None
                }
                CalleeKind::StaticMethod(slot, name) if *slot == cell.slot => Some(name.as_str()),
                _ => None,
            },
            _ => None,
        })
        .collect::<BTreeSet<_>>();
    let mut items = storage_items(cell, load, span);
    items.extend(callback_items(cell, exports, span));
    for name in names {
        items.push(guarded_method_item(
            cell.slot,
            method_target(plan, cell.slot, name)?,
            span,
        )?);
    }
    Ok(items)
}

/// Emit a normal Rust body that keeps the actual read/write guard alive throughout the selected planned method call.
/// Only the selected method's body is replaced with planned MIR.
fn guarded_method_item(slot: i64, method: &Function, span: Span) -> Result<Box<ast::Item>, PlanError> {
    // ---- Parameters: the selected method's ordinary inputs ----
    let receiver = method
        .parameters
        .first()
        .ok_or_else(|| PlanError::UnknownCallee(method.name.clone()))?;
    let (_, mutable) = incan_lowering::reference_contract(&receiver.ty).map_err(|reason| PlanError::Invalid {
        function: method.name.clone(),
        reason,
    })?;
    let names = method
        .parameters
        .iter()
        .skip(1)
        .enumerate()
        .map(|(index, _)| format!("__incan_arg_{index}"))
        .collect::<Vec<_>>();
    let parameters = names
        .iter()
        .zip(method.parameters.iter().skip(1))
        .map(|(name, parameter)| (name.as_str(), declarations::ty(&parameter.ty, span)))
        .collect();

    // ---- Storage: the actual shared or exclusive guard ----
    let lock = expression(
        ast::ExprKind::AddrOf(
            ast::BorrowKind::Ref,
            ast::Mutability::Not,
            deref(path_expr(&[storage_name(slot).as_str()], false, span), span),
        ),
        span,
    );
    let guard = call(
        &["std", "result", "Result", "unwrap_or_else"],
        vec![
            call(
                &["std", "sync", "RwLock", if mutable { "write" } else { "read" }],
                vec![lock],
                span,
            ),
            path_expr(&["std", "sync", "PoisonError", "into_inner"], true, span),
        ],
        span,
    );
    let reference = expression(
        ast::ExprKind::AddrOf(
            ast::BorrowKind::Ref,
            if mutable {
                ast::Mutability::Mut
            } else {
                ast::Mutability::Not
            },
            deref(guard, span),
        ),
        span,
    );

    // ---- Dispatch: keep the guard alive through the complete call ----
    let mut arguments = vec![reference];
    arguments.extend(names.iter().map(|name| path_expr(&[name.as_str()], false, span)));
    Ok(function(
        &method_name(slot, &method.name),
        parameters,
        Some(declarations::ty(&method.return_type, span)),
        vec![tail(call_local(&method.name, arguments, span), span)],
        span,
    ))
}

/// Name the static item that stores slot `slot`.
fn storage_name(slot: i64) -> String {
    format!("__INCAN_STATIC_{slot}")
}

/// Name the function that builds slot `slot`'s lock from its initializer's value.
fn cell_name(slot: i64) -> String {
    format!("__incan_static_cell_{slot}")
}

/// Name the accessor returning a clone of slot `slot`'s current value.
pub(crate) fn load_name(slot: i64) -> String {
    static_accessor_name(slot, "load")
}

/// Name the accessor replacing slot `slot`'s value.
pub(crate) fn store_name(slot: i64) -> String {
    static_accessor_name(slot, "store")
}

/// Name the accessor initializing slot `slot` unless it already is.
pub(crate) fn force_name(slot: i64) -> String {
    static_accessor_name(slot, "force")
}

/// Select the declared cell of slot `slot`.
pub(crate) fn cell(plan: &Plan, slot: i64) -> Result<&StaticCell, PlanError> {
    plan.statics
        .iter()
        .find(|cell| cell.slot == slot)
        .ok_or_else(|| PlanError::UnknownCallee(format!("static slot {slot}")))
}

/// Name the completion probe for the module keyed by its first computed cell.
pub(crate) fn initialized_name(slot: i64) -> String {
    format!("__incan_module_initialized_{slot}")
}

/// Name the publication operation used after declaration-order initialization succeeds.
pub(crate) fn complete_name(slot: i64) -> String {
    format!("__incan_module_complete_{slot}")
}

/// Declare a monotonic completion flag and its acquire/release accessors. The flag never claims initialization;
/// incomplete and reentrant calls still use the runtime's original claim protocol.
fn completion_items(slot: i64, span: Span) -> Vec<Box<ast::Item>> {
    let name = format!("__INCAN_MODULE_COMPLETE_{slot}");
    let atomic_type = Box::new(ast::Ty {
        id: ast::DUMMY_NODE_ID,
        kind: ast::TyKind::Path(None, path(&["std", "sync", "atomic", "AtomicBool"], true, span)),
        span,
        tokens: None,
    });
    let boolean = |value| {
        expression(
            ast::ExprKind::Lit(ast::token::Lit::new(
                ast::token::LitKind::Bool,
                Symbol::intern(if value { "true" } else { "false" }),
                None,
            )),
            span,
        )
    };
    let flag = || {
        expression(
            ast::ExprKind::AddrOf(
                ast::BorrowKind::Ref,
                ast::Mutability::Not,
                path_expr(&[&name], false, span),
            ),
            span,
        )
    };
    let storage = declarations::item(
        ast::ItemKind::Static(Box::new(ast::StaticItem {
            ident: ident(&name, span),
            ty: atomic_type,
            safety: ast::Safety::Default,
            mutability: ast::Mutability::Not,
            expr: Some(call(
                &["std", "sync", "atomic", "AtomicBool", "new"],
                vec![boolean(false)],
                span,
            )),
            define_opaque: None,
            eii_impls: ThinVec::new(),
        })),
        span,
    );
    let load = call(
        &["std", "sync", "atomic", "AtomicBool", "load"],
        vec![
            flag(),
            path_expr(&["std", "sync", "atomic", "Ordering", "Acquire"], true, span),
        ],
        span,
    );
    let probe = function(
        &initialized_name(slot),
        Vec::new(),
        Some(declarations::ty(&PlanType::Bool, span)),
        vec![tail(load, span)],
        span,
    );
    let store = call(
        &["std", "sync", "atomic", "AtomicBool", "store"],
        vec![
            flag(),
            boolean(true),
            path_expr(&["std", "sync", "atomic", "Ordering", "Release"], true, span),
        ],
        span,
    );
    let complete = function(&complete_name(slot), Vec::new(), None, vec![semi(store, span)], span);
    vec![storage, probe, complete]
}

/// Declare the storage and its initialization and replacement operations. Materialize a snapshot accessor on demand.
fn storage_items(cell: &StaticCell, load: bool, span: Span) -> Vec<Box<ast::Item>> {
    let value_ty = || declarations::ty(&cell.ty, span);
    let lock_ty = || std_type(&["sync", "RwLock"], value_ty(), span);
    let storage = || path_expr(&[storage_name(cell.slot).as_str()], false, span);
    // `&*S` is the lock inside the lazily initialized storage; reaching it initializes the storage first.
    let lock = || {
        expression(
            ast::ExprKind::AddrOf(ast::BorrowKind::Ref, ast::Mutability::Not, deref(storage(), span)),
            span,
        )
    };
    let recover_lock = |value: Box<ast::Expr>| {
        call(
            &["std", "result", "Result", "unwrap_or_else"],
            vec![
                value,
                path_expr(&["std", "sync", "PoisonError", "into_inner"], true, span),
            ],
            span,
        )
    };

    // ---- static S: LazyLock<RwLock<T>> = LazyLock::new(cell_fn) ----
    let storage_item = declarations::item(
        ast::ItemKind::Static(Box::new(ast::StaticItem {
            ident: ident(&storage_name(cell.slot), span),
            ty: std_type(&["sync", "LazyLock"], lock_ty(), span),
            safety: ast::Safety::Default,
            mutability: ast::Mutability::Not,
            expr: Some(call(
                &["std", "sync", "LazyLock", "new"],
                vec![path_expr(&[cell_name(cell.slot).as_str()], false, span)],
                span,
            )),
            define_opaque: None,
            eii_impls: ThinVec::new(),
        })),
        span,
    );

    // ---- fn cell() -> RwLock<T> { RwLock::new(initializer()) } ----
    let initializer = call_local(&cell.initializer, Vec::new(), span);
    let cell_item = function(
        &cell_name(cell.slot),
        Vec::new(),
        Some(lock_ty()),
        vec![tail(
            call(&["std", "sync", "RwLock", "new"], vec![initializer], span),
            span,
        )],
        span,
    );

    // ---- Read a snapshot, recovering a poisoned lock as legacy's StaticCell does ----
    let mut items = vec![storage_item, cell_item];
    if load {
        let guard = recover_lock(call(&["std", "sync", "RwLock", "read"], vec![lock()], span));
        let current = expression(
            ast::ExprKind::AddrOf(ast::BorrowKind::Ref, ast::Mutability::Not, deref(guard, span)),
            span,
        );
        items.push(function(
            &load_name(cell.slot),
            Vec::new(),
            Some(value_ty()),
            vec![tail(
                call(&["std", "clone", RUST_CLONE_SYMBOL, "clone"], vec![current], span),
                span,
            )],
            span,
        ));
    }

    // ---- Replace the current value with the same lock recovery ----
    let guard = recover_lock(call(&["std", "sync", "RwLock", "write"], vec![lock()], span));
    let assignment = expression(
        ast::ExprKind::Assign(deref(guard, span), path_expr(&["value"], false, span), span),
        span,
    );
    let store_item = function(
        &store_name(cell.slot),
        vec![("value", value_ty())],
        None,
        vec![semi(assignment, span)],
        span,
    );

    // ---- fn force() { LazyLock::force(&S); } ----
    let forced = call(
        &["std", "sync", "LazyLock", "force"],
        vec![expression(
            ast::ExprKind::AddrOf(ast::BorrowKind::Ref, ast::Mutability::Not, storage()),
            span,
        )],
        span,
    );
    let force_item = function(&force_name(cell.slot), Vec::new(), None, vec![semi(forced, span)], span);

    items.extend([store_item, force_item]);
    if cell.module_completion {
        items.extend(completion_items(cell.slot, span));
    }
    items
}

/// Emit only the producer's selected guarded callback operations. The argument pack and return type are native
/// generics so a consumer can use a signature the producer was never asked to instantiate.
pub(crate) fn callback_items(cell: &StaticCell, exports: &BTreeSet<&str>, span: Span) -> Vec<Box<ast::Item>> {
    [("with_ref", ast::Mutability::Not), ("with_mut", ast::Mutability::Mut)]
        .into_iter()
        .filter_map(|(operation, mutability)| {
            let name = static_accessor_name(cell.slot, operation);
            exports
                .contains(name.as_str())
                .then(|| callback_item(cell, &name, mutability, span))
        })
        .collect()
}

/// Run a consumer callback while this producer owns the guard. `fn(&T, A) -> R` cannot return a borrow of the guard.
fn callback_item(cell: &StaticCell, name: &str, mutability: ast::Mutability, span: Span) -> Box<ast::Item> {
    let args_ty = || path_ty(path(&["A"], false, span), span);
    let result_ty = || path_ty(path(&["R"], false, span), span);
    let receiver = Box::new(ast::Ty {
        id: ast::DUMMY_NODE_ID,
        kind: ast::TyKind::Ref(
            None,
            ast::MutTy {
                ty: declarations::ty(&cell.ty, span),
                mutbl: mutability,
            },
        ),
        span,
        tokens: None,
    });
    let callback = function_pointer(thin_vec![receiver, args_ty()], result_ty(), span);
    let lock = expression(
        ast::ExprKind::AddrOf(
            ast::BorrowKind::Ref,
            ast::Mutability::Not,
            deref(path_expr(&[&storage_name(cell.slot)], false, span), span),
        ),
        span,
    );
    let operation = if mutability == ast::Mutability::Mut {
        "write"
    } else {
        "read"
    };
    let guard = call(
        &["std", "result", "Result", "unwrap_or_else"],
        vec![
            call(&["std", "sync", "RwLock", operation], vec![lock], span),
            path_expr(&["std", "sync", "PoisonError", "into_inner"], true, span),
        ],
        span,
    );
    let guarded = expression(
        ast::ExprKind::AddrOf(ast::BorrowKind::Ref, mutability, deref(guard, span)),
        span,
    );
    let invocation = expression(
        ast::ExprKind::Call(
            path_expr(&["callback"], false, span),
            thin_vec![guarded, path_expr(&["args"], false, span)],
        ),
        span,
    );
    let mut item = function(
        name,
        vec![("args", args_ty()), ("callback", callback)],
        Some(result_ty()),
        vec![tail(invocation, span)],
        span,
    );
    if let ast::ItemKind::Fn(function) = &mut item.kind {
        function.generics.params = ["A", "R"]
            .into_iter()
            .map(|name| ast::GenericParam {
                id: ast::DUMMY_NODE_ID,
                ident: ident(name, span),
                attrs: ThinVec::new(),
                bounds: Vec::new(),
                is_placeholder: false,
                kind: ast::GenericParamKind::Type { default: None },
                colon_span: None,
            })
            .collect();
    }
    item
}

/// Build an AST expression with identities left for rustc's node allocation.
fn expression(kind: ast::ExprKind, span: Span) -> Box<ast::Expr> {
    Box::new(ast::Expr {
        id: ast::DUMMY_NODE_ID,
        kind,
        span,
        attrs: ThinVec::new(),
        tokens: None,
    })
}

/// Dereference `value`.
fn deref(value: Box<ast::Expr>, span: Span) -> Box<ast::Expr> {
    expression(ast::ExprKind::Unary(ast::UnOp::Deref, value), span)
}

/// Spell a path from its segments, from the crate root when `rooted` (`::std::...`), so no declaration named like a
/// standard module can shadow it.
fn path(segments: &[&str], rooted: bool, span: Span) -> ast::Path {
    let mut path_segments = ThinVec::new();
    if rooted {
        path_segments.push(ast::PathSegment::path_root(span));
    }
    for segment in segments {
        path_segments.push(ast::PathSegment::from_ident(ident(segment, span)));
    }
    ast::Path {
        span,
        segments: path_segments,
        tokens: None,
    }
}

/// A path expression.
fn path_expr(segments: &[&str], rooted: bool, span: Span) -> Box<ast::Expr> {
    expression(ast::ExprKind::Path(None, path(segments, rooted, span)), span)
}

/// Call a rooted standard path with `arguments`.
fn call(segments: &[&str], arguments: Vec<Box<ast::Expr>>, span: Span) -> Box<ast::Expr> {
    expression(
        ast::ExprKind::Call(path_expr(segments, true, span), arguments.into_iter().collect()),
        span,
    )
}

/// Call a crate-root function by name with `arguments`.
fn call_local(name: &str, arguments: Vec<Box<ast::Expr>>, span: Span) -> Box<ast::Expr> {
    expression(
        ast::ExprKind::Call(
            path_expr(&["crate", name], false, span),
            arguments.into_iter().collect(),
        ),
        span,
    )
}

/// The rooted standard type `::std::<module path>::<Name><argument>`.
fn std_type(segments: &[&str], argument: Box<ast::Ty>, span: Span) -> Box<ast::Ty> {
    let mut full = vec!["std"];
    full.extend_from_slice(segments);
    let mut type_path = path(&full, true, span);
    if let Some(last) = type_path.segments.last_mut() {
        last.args = Some(Box::new(ast::GenericArgs::AngleBracketed(ast::AngleBracketedArgs {
            span,
            args: thin_vec![ast::AngleBracketedArg::Arg(ast::GenericArg::Type(argument))],
        })));
    }
    Box::new(ast::Ty {
        id: ast::DUMMY_NODE_ID,
        kind: ast::TyKind::Path(None, type_path),
        span,
        tokens: None,
    })
}

/// A statement evaluating `value` as the block's result.
fn tail(value: Box<ast::Expr>, span: Span) -> ast::Stmt {
    ast::Stmt {
        id: ast::DUMMY_NODE_ID,
        kind: ast::StmtKind::Expr(value),
        span,
    }
}

/// A statement evaluating `value` for its effect.
fn semi(value: Box<ast::Expr>, span: Span) -> ast::Stmt {
    ast::Stmt {
        id: ast::DUMMY_NODE_ID,
        kind: ast::StmtKind::Semi(value),
        span,
    }
}

/// A private crate-root function with named parameters, an optional return type and an authored body.
fn function(
    name: &str,
    parameters: Vec<(&str, Box<ast::Ty>)>,
    output: Option<Box<ast::Ty>>,
    statements: Vec<ast::Stmt>,
    span: Span,
) -> Box<ast::Item> {
    let inputs = parameters
        .into_iter()
        .map(|(parameter, ty)| ast::Param {
            attrs: ThinVec::new(),
            ty,
            pat: Box::new(ast::Pat {
                id: ast::DUMMY_NODE_ID,
                kind: ast::PatKind::Ident(ast::BindingMode::NONE, ident(parameter, span), None),
                span,
                tokens: None,
            }),
            id: ast::DUMMY_NODE_ID,
            span,
            is_placeholder: false,
        })
        .collect();
    let output = match output {
        Some(ty) => ast::FnRetTy::Ty(ty),
        None => ast::FnRetTy::Default(span),
    };
    declarations::item(
        ast::ItemKind::Fn(Box::new(ast::Fn {
            defaultness: ast::Defaultness::Implicit,
            ident: ident(name, span),
            generics: ast::Generics::default(),
            sig: ast::FnSig {
                header: ast::FnHeader::default(),
                decl: Box::new(ast::FnDecl { inputs, output }),
                span,
            },
            contract: None,
            define_opaque: None,
            body: Some(Box::new(ast::Block {
                stmts: statements.into_iter().collect(),
                id: ast::DUMMY_NODE_ID,
                rules: ast::BlockCheckMode::Default,
                span,
                tokens: None,
            })),
            eii_impls: ThinVec::new(),
        })),
        span,
    )
}
