//! Project the boxing expression of a late Incan closure constructor into the resolved crate.

use super::late_hir::OwnerBuilder;
use crate::native_declarations::CallableDeclaration;
use crate::plan::PlanType;
use rustc_ast::{BorrowKind, CaptureBy, Mutability};
use rustc_hir as hir;
use rustc_hir::def::{DefKind, Res};
use rustc_hir::def_id::LocalDefId;
use rustc_middle::ty::{self, Ty, TyCtxt};

/// Return the checked callback signature when the object uses a native Fn-family trait and closed storage.
pub(super) fn signature<'a>(function: &CallableDeclaration<'a>) -> Option<&'a [PlanType]> {
    match function.return_type {
        PlanType::NativeClosure(signature, ..)
        | PlanType::ClosureOnce(signature)
        | PlanType::BorrowingClosureOnce(signature)
        | PlanType::Closure(signature)
        | PlanType::ExclusiveClosure(signature)
        | PlanType::LendingClosure(signature)
        | PlanType::BorrowingClosure(signature) => Some(signature),
        _ => None,
    }
}

/// Closed reference carriers that can enter a late constructor or lifted callback.
pub(super) fn capture_reference(ty: &PlanType) -> bool {
    match ty {
        PlanType::StringRef | PlanType::StrRef => true,
        PlanType::ScalarRef(types) => matches!(types.as_slice(), [ty] if super::late_hir::closed_carrier(ty)),
        _ => false,
    }
}

/// Declare the checked native signature of a boxed callback constructor or a lifted body with reference input.
/// All shared captures can be reborrowed for the single common lifetime of a borrowing constructor's result.
pub(super) fn native_signature<'tcx>(
    tcx: TyCtxt<'tcx>,
    function: &CallableDeclaration<'_>,
) -> Result<ty::PolyFnSig<'tcx>, crate::error::PlanError> {
    let inputs = function
        .parameters
        .iter()
        .map(|parameter| crate::types::native_type(tcx, &parameter.ty))
        .collect::<Result<Vec<_>, _>>()?;
    if let PlanType::BorrowingClosure(signature) = function.return_type {
        let kind = ty::BoundRegionKind::Anon;
        let region = ty::Region::new_bound(
            tcx,
            ty::INNERMOST,
            ty::BoundRegion {
                var: ty::BoundVar::from_usize(0),
                kind,
            },
        );
        let inputs = inputs.into_iter().map(|ty| match ty.kind() {
            ty::Ref(_, inner, mutability) => Ty::new_ref(tcx, region, *inner, *mutability),
            _ => ty,
        });
        let output = crate::types::lent_callable_type(tcx, signature, region)?;
        return Ok(ty::Binder::bind_with_vars(
            tcx.mk_fn_sig_safe_rust_abi(inputs, output),
            tcx.mk_bound_variable_kinds(&[ty::BoundVariableKind::Region(kind)]),
        ));
    }
    let output = crate::types::native_type(tcx, function.return_type)?;
    let signature = ty::Binder::dummy(tcx.mk_fn_sig_safe_rust_abi(inputs, output));
    Ok(crate::native_loans::signature(tcx, signature))
}

/// Build the same boxing operation as the ordinary declaration adapter. Rustc owns the environment and
/// coercion; the existing closure MIR provider forwards checked captures and inputs to the lifted function.
pub(super) fn construct<'tcx>(
    owner: &mut OwnerBuilder<'tcx>,
    def: LocalDefId,
    function: &CallableDeclaration<'_>,
    captures: &'tcx [hir::Param<'tcx>],
) -> &'tcx hir::Expr<'tcx> {
    let Some((result, inputs)) = signature(function).and_then(<[_]>::split_last) else {
        owner.tcx.dcx().fatal("late closure has no checked signature")
    };
    let view = matches!(
        function.return_type,
        PlanType::Closure(_) | PlanType::ExclusiveClosure(_) | PlanType::LendingClosure(_)
    )
    .then(|| owner.reserve(hir::ItemLocalId::ZERO));
    let parent = view.map_or(hir::ItemLocalId::ZERO, |id| id.local_id);
    let call = owner.reserve(parent);
    let callee = box_new(owner, call.local_id);
    let definition = owner.reserve(call.local_id);
    let declaration = owner.signature(inputs.iter(), result, definition.local_id);
    let params = parameters(owner, definition.local_id, inputs.len());
    let consumes = matches!(
        function.return_type,
        PlanType::ClosureOnce(_) | PlanType::NativeClosureOnce(..) | PlanType::BorrowingClosureOnce(_)
    );
    let value = environment_body(owner, definition.local_id, captures, consumes);
    let tcx = owner.tcx;
    let span = owner.span;
    let body = tcx.arena.alloc(hir::Body { params, value });
    owner.bodies.insert(value.hir_id.local_id, body);
    let closure = tcx.arena.alloc(hir::Closure {
        def_id: def,
        binder: hir::ClosureBinder::Default,
        constness: hir::Constness::NotConst,
        capture_clause: CaptureBy::Value { move_kw: span },
        bound_generic_params: &[],
        fn_decl: tcx.arena.alloc(declaration),
        body: body.id(),
        fn_decl_span: span,
        fn_arg_span: Some(span),
        kind: hir::ClosureKind::Closure,
        explicit_captures: &[],
    });
    let closure = expression(owner, definition, hir::ExprKind::Closure(closure));
    owner.children.insert(def, hir::MaybeOwner::NonOwner(definition));
    let args = tcx.arena.alloc_from_iter([*closure]);
    owner.nodes[definition.local_id].node = hir::Node::Expr(&args[0]);
    let boxed = expression(owner, call, hir::ExprKind::Call(callee, args));
    let Some(view) = view else { return boxed };
    let constructor =
        crate::cloneable_closures::view_constructor(tcx).unwrap_or_else(|error| tcx.dcx().fatal(error.to_string()));
    let callee_id = owner.reserve(view.local_id);
    let constructor = Res::Def(
        DefKind::Ctor(rustc_hir::def::CtorOf::Struct, rustc_hir::def::CtorKind::Fn),
        constructor,
    );
    let path = owner.path(callee_id.local_id, "View", constructor, true);
    let callee = expression(owner, callee_id, hir::ExprKind::Path(hir::QPath::Resolved(None, path)));
    let args = tcx.arena.alloc_from_iter([*boxed]);
    owner.nodes[call.local_id].node = hir::Node::Expr(&args[0]);
    expression(owner, view, hir::ExprKind::Call(callee, args))
}

/// Resolve the standard Box constructor from its language item without adding a source name or import.
pub(super) fn box_new<'tcx>(owner: &mut OwnerBuilder<'tcx>, parent: hir::ItemLocalId) -> &'tcx hir::Expr<'tcx> {
    let tcx = owner.tcx;
    let boxed = tcx
        .lang_items()
        .owned_box()
        .unwrap_or_else(|| tcx.dcx().fatal("rustc has no Box language item"));
    let callee = owner.reserve(parent);
    let ty_id = owner.reserve(callee.local_id);
    let path = owner.path(ty_id.local_id, "Box", Res::Def(DefKind::Struct, boxed), true);
    let ty = tcx.arena.alloc(hir::Ty {
        hir_id: ty_id,
        span: owner.span,
        kind: hir::TyKind::Path(hir::QPath::Resolved(None, path)),
    });
    owner.nodes[ty_id.local_id].node = hir::Node::Ty(ty);
    let segment = owner.path(callee.local_id, "new", Res::Err, true);
    expression(
        owner,
        callee,
        hir::ExprKind::Path(hir::QPath::TypeRelative(ty, &segment.segments[0])),
    )
}

/// Add anonymous callback parameters with their own HIR nodes. Native MIR forwards them in declaration order.
fn parameters<'tcx>(
    owner: &mut OwnerBuilder<'tcx>,
    parent: hir::ItemLocalId,
    count: usize,
) -> &'tcx [hir::Param<'tcx>] {
    let tcx = owner.tcx;
    let span = owner.span;
    let params = tcx.arena.alloc_from_iter((0..count).map(|_| {
        let hir_id = owner.reserve(parent);
        let pattern = owner.reserve(hir_id.local_id);
        let pat = tcx.arena.alloc(hir::Pat {
            hir_id: pattern,
            span,
            default_binding_modes: true,
            kind: hir::PatKind::Wild,
        });
        owner.nodes[pattern.local_id].node = hir::Node::Pat(pat);
        hir::Param {
            hir_id,
            pat,
            ty_span: span,
            span,
        }
    }));
    for parameter in params.iter() {
        owner.nodes[parameter.hir_id.local_id].node = hir::Node::Param(parameter);
    }
    params
}

/// Select by-value capture layout and Fn access using the same read or consuming uses as the AST constructor.
fn environment_body<'tcx>(
    owner: &mut OwnerBuilder<'tcx>,
    parent: hir::ItemLocalId,
    captures: &[hir::Param<'tcx>],
    consumes: bool,
) -> &'tcx hir::Expr<'tcx> {
    let tcx = owner.tcx;
    let span = owner.span;
    let outer = owner.reserve(parent);
    let block = owner.reserve(outer.local_id);
    let statement = owner.reserve(block.local_id);
    let tuple = owner.reserve(statement.local_id);
    let values = tcx.arena.alloc_from_iter(captures.iter().map(|parameter| {
        let hir::PatKind::Binding(_, binding, name, _) = parameter.pat.kind else {
            tcx.dcx()
                .fatal("late Incan closure capture does not name a constructor parameter");
        };
        let place = owner.reserve(tuple.local_id);
        let local = if consumes { place } else { owner.reserve(place.local_id) };
        let path = owner.path(local.local_id, name.name.as_str(), Res::Local(binding), false);
        let value = expression(owner, local, hir::ExprKind::Path(hir::QPath::Resolved(None, path)));
        if consumes {
            return *value;
        }
        *expression(
            owner,
            place,
            hir::ExprKind::AddrOf(BorrowKind::Ref, Mutability::Not, value),
        )
    }));
    for value in values.iter() {
        owner.nodes[value.hir_id.local_id].node = hir::Node::Expr(value);
    }
    let captures = expression(owner, tuple, hir::ExprKind::Tup(values));
    let statements = tcx.arena.alloc_from_iter([hir::Stmt {
        hir_id: statement,
        kind: hir::StmtKind::Semi(captures),
        span,
    }]);
    owner.nodes[statement.local_id].node = hir::Node::Stmt(&statements[0]);
    let tail = owner.diverge(block.local_id);
    let contents = tcx.arena.alloc(hir::Block {
        stmts: statements,
        expr: Some(tail),
        hir_id: block,
        rules: hir::BlockCheckMode::DefaultBlock,
        span,
        targeted_by_break: false,
    });
    owner.nodes[block.local_id].node = hir::Node::Block(contents);
    expression(owner, outer, hir::ExprKind::Block(contents, None))
}

/// Install an arena-backed expression at the corresponding HIR identity.
pub(super) fn expression<'tcx>(
    owner: &mut OwnerBuilder<'tcx>,
    id: hir::HirId,
    kind: hir::ExprKind<'tcx>,
) -> &'tcx hir::Expr<'tcx> {
    let expression = owner.tcx.arena.alloc(hir::Expr {
        hir_id: id,
        kind,
        span: owner.span,
    });
    owner.nodes[id.local_id].node = hir::Node::Expr(expression);
    expression
}
