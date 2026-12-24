//! A validated scalar plan becomes rustc MIR directly, with no THIR or generated Rust body.

use crate::error::PlanError;
use crate::plan::{Function, PlanType, Statement, StatementKind};
use crate::spans::Sources;
use crate::{terminators, types, values};
use rustc_hir::def_id::LocalDefId;
use rustc_index::IndexVec;
use rustc_middle::mir;
use rustc_middle::mir::visit::{PlaceContext, Visitor};
use rustc_middle::ty::TyCtxt;
use std::collections::HashMap;

/// Translate a validated statement, expanding native variant tests into a private discriminant read and comparison.
fn statement<'tcx>(
    tcx: TyCtxt<'tcx>,
    sources: &Sources<'_>,
    function: &Function,
    value: &Statement,
    locals: &mut IndexVec<mir::Local, mir::LocalDecl<'tcx>>,
) -> Result<Vec<mir::Statement<'tcx>>, PlanError> {
    let span = sources.span(&value.span)?;
    if let StatementKind::Assign(destination, rvalue) = &value.kind
        && let crate::plan::RvalueKind::IsVariant(source, variant) = &rvalue.kind
    {
        return variant_test(tcx, function, span, destination, source, *variant, locals);
    }
    let kind = match &value.kind {
        StatementKind::Assign(destination, value) => {
            let ty = match &destination.projection {
                crate::plan::Projection::Field(_, ty)
                | crate::plan::Projection::DerefField(_, ty)
                | crate::plan::Projection::Deref(ty) => ty,
                crate::plan::Projection::Fields(fields) | crate::plan::Projection::DerefFields(fields) => {
                    &fields
                        .last()
                        .ok_or_else(|| PlanError::Invalid {
                            function: function.name.clone(),
                            reason: "field path must retain at least one field".into(),
                        })?
                        .ty
                }
                _ => &function.locals[values::index(destination.local)?].ty,
            };
            let native = values::place(tcx, destination)?;
            if let Some((boxed, coercion)) = values::callable_view_box(tcx, sources, &value.kind, ty)? {
                return initialize_callable_view(tcx, native, ty, boxed, coercion, span, locals);
            }
            let rvalue = values::rvalue(tcx, sources, &value.kind, ty)?;
            mir::StatementKind::Assign(Box::new((native, rvalue)))
        }
        StatementKind::StorageLive(index) => {
            mir::StatementKind::StorageLive(mir::Local::from_usize(values::index(*index)?))
        }
        StatementKind::StorageDead(index) => {
            mir::StatementKind::StorageDead(mir::Local::from_usize(values::index(*index)?))
        }
    };
    Ok(vec![mir::Statement::new(mir::SourceInfo::outermost(span), kind)])
}

/// Initialize the complete view from a coerced box so native move analysis sees one initialized owner.
fn initialize_callable_view<'tcx>(
    tcx: TyCtxt<'tcx>,
    destination: mir::Place<'tcx>,
    ty: &PlanType,
    boxed: rustc_middle::ty::Ty<'tcx>,
    coercion: mir::Rvalue<'tcx>,
    span: rustc_span::Span,
    locals: &mut IndexVec<mir::Local, mir::LocalDecl<'tcx>>,
) -> Result<Vec<mir::Statement<'tcx>>, PlanError> {
    let carrier = types::native_type(tcx, ty)?;
    let rustc_middle::ty::Adt(view, args) = carrier.kind() else {
        return Err(PlanError::Invalid {
            function: "stored callable initialization".into(),
            reason: "the canonical view must resolve to a native struct".into(),
        });
    };
    let temp = locals.push(mir::LocalDecl::new(boxed, span));
    let temp = mir::Place::from(temp);
    let aggregate = mir::Rvalue::Aggregate(
        Box::new(mir::AggregateKind::Adt(
            view.did(),
            rustc_abi::VariantIdx::from_u32(0),
            *args,
            None,
            None,
        )),
        IndexVec::from_raw(vec![mir::Operand::Move(temp)]),
    );
    let info = mir::SourceInfo::outermost(span);
    Ok(vec![
        mir::Statement::new(info, mir::StatementKind::Assign(Box::new((temp, coercion)))),
        mir::Statement::new(info, mir::StatementKind::Assign(Box::new((destination, aggregate)))),
    ])
}

/// Compare an enum's discriminant in its own native representation, using rustc's selected variant value. The
/// internal temporary never crosses the plan boundary; source enums, intrinsic carriers and foreign enums share it.
fn variant_test<'tcx>(
    tcx: TyCtxt<'tcx>,
    function: &Function,
    span: rustc_span::Span,
    destination: &crate::plan::Place,
    source: &crate::plan::Place,
    variant: i64,
    locals: &mut IndexVec<mir::Local, mir::LocalDecl<'tcx>>,
) -> Result<Vec<mir::Statement<'tcx>>, PlanError> {
    let invalid = |reason: &str| PlanError::Invalid {
        function: function.name.clone(),
        reason: reason.into(),
    };
    let source = values::place(tcx, source)?;
    let rustc_middle::ty::Adt(owner, _) = source.ty(locals, tcx).ty.kind() else {
        return Err(invalid("variant test requires native enum storage"));
    };
    let index = rustc_abi::VariantIdx::from_usize(values::index(variant)?);
    if owner.variants().get(index).is_none() {
        return Err(invalid("variant test index exceeds native enum layout"));
    }
    let discriminant = owner.discriminant_for_variant(tcx, index);
    let layout = tcx
        .layout_of(rustc_middle::ty::TypingEnv::fully_monomorphized().as_query_input(discriminant.ty))
        .map_err(|_| invalid("variant discriminant has no native layout"))?;
    let raw = locals.push(mir::LocalDecl::new(discriminant.ty, span));
    let expected = mir::Operand::Constant(Box::new(mir::ConstOperand {
        span,
        user_ty: None,
        const_: mir::Const::Val(
            mir::ConstValue::Scalar(mir::interpret::Scalar::from_uint(discriminant.val, layout.size)),
            discriminant.ty,
        ),
    }));
    let info = mir::SourceInfo::outermost(span);
    Ok(vec![
        mir::Statement::new(
            info,
            mir::StatementKind::Assign(Box::new((mir::Place::from(raw), mir::Rvalue::Discriminant(source)))),
        ),
        mir::Statement::new(
            info,
            mir::StatementKind::Assign(Box::new((
                values::place(tcx, destination)?,
                mir::Rvalue::BinaryOp(
                    mir::BinOp::Eq,
                    Box::new((mir::Operand::Copy(mir::Place::from(raw)), expected)),
                ),
            ))),
        ),
    ])
}

/// Supply a function's complete MIR body at the `mir_built` boundary.
pub fn body<'tcx>(tcx: TyCtxt<'tcx>, def: LocalDefId, function: &Function) -> Result<mir::Body<'tcx>, PlanError> {
    let sources = Sources::new(tcx.sess.source_map());
    let span = sources.span(&function.span)?;
    let locals = function
        .locals
        .iter()
        .map(|local| {
            Ok(mir::LocalDecl::new(
                types::native_type(tcx, &local.ty)?,
                sources.span(&local.span)?,
            ))
        })
        .collect::<Result<Vec<_>, PlanError>>()?;
    let mut locals = IndexVec::from_raw(locals);
    let open_owner = (!function.open_parameters.is_empty()).then_some(def);
    let blocks = function
        .blocks
        .iter()
        .map(|block| {
            let mut statements = Vec::new();
            for value in &block.statements {
                statements.extend(statement(tcx, &sources, function, value, &mut locals)?);
            }
            Ok(mir::BasicBlockData::new_stmts(
                statements,
                Some(terminators::terminator(
                    tcx,
                    &sources,
                    function,
                    &block.terminator,
                    open_owner,
                )?),
                block.cleanup,
            ))
        })
        .collect::<Result<Vec<_>, PlanError>>()?;
    let scopes = IndexVec::from_raw(vec![mir::SourceScopeData {
        span,
        parent_scope: None,
        inlined: None,
        inlined_parent_scope: None,
        local_data: mir::ClearCrossCrate::Clear,
    }]);
    let mut body = mir::Body::new(
        mir::MirSource::item(def.to_def_id()),
        IndexVec::from_raw(blocks),
        scopes,
        locals,
        IndexVec::new(),
        function.parameters.len(),
        vec![],
        span,
        None,
        None,
    );
    mark_runtime_storage(function, &mut body);
    Ok(body)
}

/// Give model storage and every mutably borrowed slot runtime identity for rustc's promotion pass.
///
/// Treating a slot as an anonymous temp lets PromoteTemps replace a later shared borrow with the slot's initial value
/// despite an intervening mutable call, so such a slot is a user variable to rustc. That includes the argument of a
/// `mut` parameter of any type, a Copy scalar or tuple too, that its caller reads after the call. A model temp stored
/// once from a constant and never mutated is the slot rustc itself builds for `&CONST`, so it stays anonymous: rustc
/// then decides whether a `'static` borrow of it promotes, and refuses one that cannot.
fn mark_runtime_storage(function: &Function, body: &mut mir::Body<'_>) {
    let mut writes = NominalWrites::default();
    writes.visit_body(body);
    for (index, local) in function.locals.iter().enumerate() {
        let slot = mir::Local::from_usize(index);
        let uses = writes.mutations.get(&slot);
        let needs_storage = match local.ty {
            PlanType::Model(..) => {
                let constant_owner = body.local_kind(slot) == mir::LocalKind::Temp
                    && writes.constant_stores.get(&slot) == Some(&1)
                    && uses.is_some_and(|uses| uses.count == 1);
                !constant_owner
            }
            _ => uses.is_some_and(|uses| uses.mutably_borrowed),
        };
        if !needs_storage {
            continue;
        }
        let declaration = &mut body.local_decls[slot];
        declaration.local_info = mir::ClearCrossCrate::Set(Box::new(mir::LocalInfo::User(mir::BindingForm::Var(
            mir::VarBindingForm {
                binding_mode: rustc_hir::BindingMode(rustc_hir::ByRef::No, rustc_ast::Mutability::Mut),
                opt_ty_info: None,
                opt_match_place: None,
                pat_span: declaration.source_info.span,
                introductions: Vec::new(),
            },
        ))));
    }
}

/// Count each local's whole-value constant stores and every mutating use but a drop, the stores included.
///
/// Every owned slot is dropped where it goes out of scope. Promotion ignores drops too, and refuses a constant whose
/// type needs one.
#[derive(Default)]
struct NominalWrites {
    constant_stores: HashMap<mir::Local, usize>,
    mutations: HashMap<mir::Local, NominalMutation>,
}

/// A slot's mutating uses, including whether it supplies an exclusive reference.
#[derive(Default)]
struct NominalMutation {
    count: usize,
    mutably_borrowed: bool,
}

impl<'tcx> Visitor<'tcx> for NominalWrites {
    /// Retain the root of an exclusive reference, including a reference to a projection of that root.
    fn visit_assign(&mut self, place: &mir::Place<'tcx>, rvalue: &mir::Rvalue<'tcx>, location: mir::Location) {
        if place.projection.is_empty() && matches!(rvalue, mir::Rvalue::Use(mir::Operand::Constant(_), _)) {
            *self.constant_stores.entry(place.local).or_default() += 1;
        }
        if let mir::Rvalue::Ref(_, mir::BorrowKind::Mut { .. }, referent) = rvalue {
            self.mutations.entry(referent.local).or_default().mutably_borrowed = true;
        }
        self.super_assign(place, rvalue, location);
    }

    /// Count assignments and mutable accesses while leaving drop-only promotion rules to rustc.
    fn visit_local(&mut self, local: mir::Local, context: PlaceContext, _location: mir::Location) {
        if context.is_mutating_use() && !context.is_drop() {
            self.mutations.entry(local).or_default().count += 1;
        }
    }
}
