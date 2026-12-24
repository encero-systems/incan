//! Scalar places, constants, and expressions in the pinned rustc MIR vocabulary.

use crate::error::PlanError;
use crate::plan::{BinaryOp, Constant, Operand, OperandKind, Place, PlanType, Projection, RvalueKind, UnaryOp};
use crate::spans::Sources;
use crate::types::native_type;
use rustc_abi::FieldIdx;
use rustc_hir::def::{CtorKind, DefKind};
use rustc_hir::def_id::DefId;
use rustc_index::IndexVec;
use rustc_middle::mir::{self, interpret::Scalar};
use rustc_middle::ty::{self, Ty, TyCtxt};
use rustc_span::Span;

/// Preserve ownership across checked plan aliases only when rustc resolves both to the identical native type.
/// This is an identity move, with no cast, layout assumption, or conversion between distinct carriers. The one
/// exception is an owner of a sized value aliased to the same owner of a trait object, such as `Box<Original>` to
/// `Box<dyn Any>`: that alias is the pointer's unsizing coercion, which rustc must prove first (#2945).
fn native_alias<'tcx>(
    tcx: TyCtxt<'tcx>,
    sources: &Sources<'_>,
    value: &Operand,
    source: &PlanType,
    target: &PlanType,
    destination: &PlanType,
) -> Result<mir::Rvalue<'tcx>, PlanError> {
    let source_type = native_type(tcx, source)?;
    let target_type = native_type(tcx, target)?;
    let destination_type = native_type(tcx, destination)?;
    if source_type != target_type
        && target_type == destination_type
        && let Ok(unsized_owner) = trait_object_rvalue(tcx, sources, value, source, target, destination)
    {
        return Ok(unsized_owner);
    }
    if source_type != target_type || target_type != destination_type {
        return Err(PlanError::Invalid {
            function: "native alias".into(),
            reason: format!(
                "retained aliases name different native types: source {source:?} resolves to {source_type}; target {target:?} resolves to {target_type}; destination {destination:?} resolves to {destination_type}"
            ),
        });
    }
    Ok(mir::Rvalue::Use(operand(tcx, sources, value)?, mir::WithRetag::Yes))
}

/// Convert a prevalidated signed index without truncation.
pub fn index(value: i64) -> Result<usize, PlanError> {
    usize::try_from(value).map_err(|_| PlanError::Invalid {
        function: "index".into(),
        reason: format!("invalid index {value}"),
    })
}

/// Map a prevalidated local, checked component, or nominal receiver projection to rustc's place representation.
pub fn place<'tcx>(tcx: TyCtxt<'tcx>, value: &Place) -> Result<mir::Place<'tcx>, PlanError> {
    let local = mir::Local::from_usize(index(value.local)?);
    let place = mir::Place::from(local);
    Ok(match &value.projection {
        Projection::Whole => place,
        Projection::VariantField(variant, slot, ty) => {
            let downcast = place.project_deeper(
                &[mir::ProjectionElem::Downcast(
                    None,
                    rustc_abi::VariantIdx::from_usize(index(*variant)?),
                )],
                tcx,
            );
            tcx.mk_place_field(downcast, FieldIdx::from_usize(index(*slot)?), native_type(tcx, ty)?)
        }
        Projection::Field(slot, ty) => {
            tcx.mk_place_field(place, FieldIdx::from_usize(index(*slot)?), native_type(tcx, ty)?)
        }
        Projection::Deref(_) => tcx.mk_place_deref(place),
        Projection::DerefField(slot, ty) => tcx.mk_place_field(
            tcx.mk_place_deref(place),
            FieldIdx::from_usize(index(*slot)?),
            native_type(tcx, ty)?,
        ),
        Projection::Fields(fields) | Projection::DerefFields(fields) => {
            let mut projected = if matches!(value.projection, Projection::DerefFields(_)) {
                tcx.mk_place_deref(place)
            } else {
                place
            };
            for field in fields {
                for _ in 0..index(field.dereferences)? {
                    projected = tcx.mk_place_deref(projected);
                }
                if field.slot == -1 {
                    continue;
                }
                if field.variant >= 0 {
                    projected = projected.project_deeper(
                        &[mir::ProjectionElem::Downcast(
                            None,
                            rustc_abi::VariantIdx::from_usize(index(field.variant)?),
                        )],
                        tcx,
                    );
                }
                projected = tcx.mk_place_field(
                    projected,
                    FieldIdx::from_usize(index(field.slot)?),
                    native_type(tcx, &field.ty)?,
                );
            }
            projected
        }
        Projection::NumericValue(ty) => tcx.mk_place_field(place, FieldIdx::from_u32(0), native_type(tcx, ty)?),
        Projection::Value => tcx.mk_place_field(place, FieldIdx::from_u32(0), tcx.types.i64),
        Projection::Overflow => tcx.mk_place_field(place, FieldIdx::from_u32(1), tcx.types.bool),
    })
}

/// Translate explicit ownership intent and scalar constants, retaining the operand's source span.
pub fn operand<'tcx>(
    tcx: TyCtxt<'tcx>,
    sources: &Sources<'_>,
    value: &Operand,
) -> Result<mir::Operand<'tcx>, PlanError> {
    let span = sources.span(&value.span)?;
    Ok(match &value.kind {
        OperandKind::Copy(value) => mir::Operand::Copy(place(tcx, value)?),
        OperandKind::Move(value) => mir::Operand::Move(place(tcx, value)?),
        OperandKind::Literal(value) => constant(tcx, value, span)?,
    })
}

/// Encode fixed-width scalar constants without changing their bit representation.
fn constant<'tcx>(tcx: TyCtxt<'tcx>, value: &Constant, span: Span) -> Result<mir::Operand<'tcx>, PlanError> {
    Ok(match value {
        Constant::RustItem(path, carrier) => {
            let def = crate::callees::constant(tcx, path)?;
            let actual = tcx.erase_and_anonymize_regions(tcx.type_of(def).instantiate_identity().skip_normalization());
            if actual != tcx.erase_and_anonymize_regions(native_type(tcx, carrier)?) {
                return Err(PlanError::Invalid {
                    function: path.clone(),
                    reason: "Rust constant carrier differs from its checked type".into(),
                });
            }
            let const_ = native_constant(tcx, def, actual)?;
            mir::Operand::Constant(Box::new(mir::ConstOperand {
                span,
                user_ty: None,
                const_,
            }))
        }
        Constant::Int(value) => mir::Operand::const_from_scalar(tcx, tcx.types.i64, Scalar::from_i64(*value), span),
        Constant::Numeric(text, ty) => numeric_constant(tcx, text, ty, span)?,
        Constant::Float(value) => {
            mir::Operand::const_from_scalar(tcx, tcx.types.f64, Scalar::from_u64(value.to_bits()), span)
        }
        Constant::Bool(value) => mir::Operand::const_from_scalar(tcx, tcx.types.bool, Scalar::from_bool(*value), span),
        Constant::Unit => mir::Operand::Constant(Box::new(mir::ConstOperand {
            span,
            user_ty: None,
            const_: mir::Const::Val(mir::ConstValue::ZeroSized, tcx.types.unit),
        })),
        Constant::TypeToken(represented) => {
            let token = native_type(tcx, &PlanType::TypeToken(represented.clone()))?;
            mir::Operand::Constant(Box::new(mir::ConstOperand {
                span,
                user_ty: None,
                const_: mir::Const::Val(mir::ConstValue::ZeroSized, token),
            }))
        }
        Constant::Text(text) => {
            let alloc_id = tcx.allocate_bytes_dedup(text.as_bytes(), mir::interpret::CTFE_ALLOC_SALT);
            let meta = u64::try_from(text.len()).map_err(|_| PlanError::Invalid {
                function: "text".into(),
                reason: "string literal length exceeds the native representation".into(),
            })?;
            mir::Operand::Constant(Box::new(mir::ConstOperand {
                span,
                user_ty: None,
                const_: mir::Const::Val(
                    mir::ConstValue::Slice { alloc_id, meta },
                    native_type(tcx, &PlanType::StrRef)?,
                ),
            }))
        }
    })
}

/// Preserve ordinary constants for rustc evaluation, but realize a unit variant through its exact ADT index.
/// A unit constructor is not a const item and cannot enter `Instance::try_resolve`; rustc's value-tree conversion
/// determines the enum representation without assuming a discriminant width or layout.
fn native_constant<'tcx>(tcx: TyCtxt<'tcx>, def: DefId, actual: Ty<'tcx>) -> Result<mir::Const<'tcx>, PlanError> {
    if !matches!(tcx.def_kind(def), DefKind::Ctor(_, CtorKind::Const)) {
        return Ok(mir::Const::Unevaluated(
            mir::UnevaluatedConst::new(def, tcx.mk_args(&[])),
            actual,
        ));
    }
    let ty::Adt(adt, _) = actual.kind() else {
        return Err(PlanError::Invalid {
            function: tcx.def_path_str(def),
            reason: "native unit constructor requires an ADT carrier".into(),
        });
    };
    let variant = adt.variant_index_with_ctor_id(def);
    if !adt.variant(variant).fields.is_empty() {
        return Err(PlanError::Invalid {
            function: tcx.def_path_str(def),
            reason: "native unit constructor exposes payload fields".into(),
        });
    }
    let index = ty::Const::new_value(
        tcx,
        ty::ValTree::from_scalar_int(tcx, variant.as_u32().into()),
        tcx.types.u32,
    );
    let valtree = ty::ValTree::from_branches(tcx, [index]);
    Ok(mir::Const::Val(
        tcx.valtree_to_const_val(ty::Value { ty: actual, valtree }),
        actual,
    ))
}

/// Construct the dependency-owned frozen wrapper only after verifying its single static string field.
///
/// The literal allocation is static; its operand takes the field's exact lifetime rather than a body borrow.
fn frozen_text<'tcx>(tcx: TyCtxt<'tcx>, sources: &Sources<'_>, text: &Operand) -> Result<mir::Rvalue<'tcx>, PlanError> {
    // ---- Carrier: the dependency-owned static text layout ----
    let ty = native_type(tcx, &PlanType::FrozenStr)?;
    let rustc_middle::ty::Adt(definition, args) = ty.kind() else {
        return Err(PlanError::Invalid {
            function: "FrozenStr".into(),
            reason: "frozen carrier is not an ADT".into(),
        });
    };
    if !definition.is_struct() || definition.non_enum_variant().fields.len() != 1 {
        return Err(PlanError::Invalid {
            function: "FrozenStr".into(),
            reason: "frozen carrier must have one field".into(),
        });
    }
    // The concrete frozen carrier has no parameters or associated-type projections to normalize.
    let field = definition.non_enum_variant().fields[FieldIdx::from_usize(0)]
        .ty(tcx, *args)
        .skip_normalization();
    if !matches!(field.kind(), rustc_middle::ty::Ref(region, pointee, rustc_hir::Mutability::Not)
        if region.is_static() && pointee.is_str())
    {
        return Err(PlanError::Invalid {
            function: "FrozenStr".into(),
            reason: "frozen carrier field is not static shared text".into(),
        });
    }

    // ---- Literal: the existing allocation with the carrier field's lifetime ----
    let mir::Operand::Constant(mut literal) = operand(tcx, sources, text)? else {
        return Err(PlanError::Invalid {
            function: "FrozenStr".into(),
            reason: "frozen text is not a constant".into(),
        });
    };
    let mir::Const::Val(value, _) = literal.const_ else {
        return Err(PlanError::Invalid {
            function: "FrozenStr".into(),
            reason: "frozen text has no literal allocation".into(),
        });
    };
    literal.const_ = mir::Const::Val(value, field);

    // ---- Construction: the admitted single-field carrier ----
    Ok(mir::Rvalue::Aggregate(
        Box::new(mir::AggregateKind::Adt(
            definition.did(),
            rustc_abi::VariantIdx::from_usize(0),
            *args,
            None,
            None,
        )),
        IndexVec::from_raw(vec![mir::Operand::Constant(literal)]),
    ))
}

/// Build the dependency-owned frozen byte wrapper over a static allocation, validating its exact field shape and
/// every unsigned byte before any MIR is constructed. Empty literals keep a valid zero-length slice.
fn frozen_bytes<'tcx>(tcx: TyCtxt<'tcx>, values: &[i64], span: Span) -> Result<mir::Rvalue<'tcx>, PlanError> {
    let invalid = |reason: &str| PlanError::Invalid {
        function: "FrozenBytes".into(),
        reason: reason.into(),
    };
    let ty = native_type(tcx, &PlanType::FrozenBytes)?;
    let rustc_middle::ty::Adt(definition, args) = ty.kind() else {
        return Err(invalid("frozen byte carrier is not an ADT"));
    };
    if !definition.is_struct() || definition.non_enum_variant().fields.len() != 1 {
        return Err(invalid("frozen byte carrier must have one field"));
    }
    let field = definition.non_enum_variant().fields[FieldIdx::from_usize(0)]
        .ty(tcx, *args)
        .skip_normalization();
    if !matches!(field.kind(), rustc_middle::ty::Ref(region, pointee, rustc_hir::Mutability::Not)
        if region.is_static() && matches!(pointee.kind(), rustc_middle::ty::Slice(element) if *element == tcx.types.u8))
    {
        return Err(invalid("frozen byte carrier field is not a static shared byte slice"));
    }
    let bytes = values
        .iter()
        .map(|value| u8::try_from(*value))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| invalid("frozen literal contains a non-byte value"))?;
    let alloc_id = tcx.allocate_bytes_dedup(&bytes, mir::interpret::CTFE_ALLOC_SALT);
    let meta = u64::try_from(bytes.len())
        .map_err(|_| invalid("frozen byte literal length exceeds its native representation"))?;
    let literal = mir::Operand::Constant(Box::new(mir::ConstOperand {
        span,
        user_ty: None,
        const_: mir::Const::Val(mir::ConstValue::Slice { alloc_id, meta }, field),
    }));
    Ok(mir::Rvalue::Aggregate(
        Box::new(mir::AggregateKind::Adt(
            definition.did(),
            rustc_abi::VariantIdx::from_usize(0),
            *args,
            None,
            None,
        )),
        IndexVec::from_raw(vec![literal]),
    ))
}

/// Map an operation name; overflow variants are selected only for integer arithmetic.
pub fn binary(op: &BinaryOp, checked: bool) -> mir::BinOp {
    match op {
        BinaryOp::Add if checked => mir::BinOp::AddWithOverflow,
        BinaryOp::Subtract if checked => mir::BinOp::SubWithOverflow,
        BinaryOp::Multiply if checked => mir::BinOp::MulWithOverflow,
        BinaryOp::Add => mir::BinOp::Add,
        BinaryOp::Subtract => mir::BinOp::Sub,
        BinaryOp::Multiply => mir::BinOp::Mul,
        BinaryOp::Divide => mir::BinOp::Div,
        BinaryOp::Equal => mir::BinOp::Eq,
        BinaryOp::NotEqual => mir::BinOp::Ne,
        BinaryOp::Less => mir::BinOp::Lt,
        BinaryOp::LessEqual => mir::BinOp::Le,
        BinaryOp::Greater => mir::BinOp::Gt,
        BinaryOp::GreaterEqual => mir::BinOp::Ge,
        BinaryOp::BitAnd => mir::BinOp::BitAnd,
        BinaryOp::BitOr => mir::BinOp::BitOr,
        BinaryOp::BitXor => mir::BinOp::BitXor,
        BinaryOp::ShiftLeft => mir::BinOp::Shl,
        BinaryOp::ShiftRight => mir::BinOp::Shr,
    }
}

/// Resolve the checked box coercion for a canonical callable view assignment.
pub fn callable_view_box<'tcx>(
    tcx: TyCtxt<'tcx>,
    sources: &Sources<'_>,
    value: &RvalueKind,
    destination_type: &PlanType,
) -> Result<Option<(Ty<'tcx>, mir::Rvalue<'tcx>)>, PlanError> {
    let RvalueKind::UnsizeTraitObject(operand, source, target) = value else {
        return Ok(None);
    };
    if target != destination_type {
        return Ok(None);
    }
    let Some(object) = owned_callable_object(tcx, target)? else {
        return Ok(None);
    };
    let boxed = Ty::new_box(tcx, object);
    let mut native_source = native_type(tcx, source)?;
    let mut operand = self::operand(tcx, sources, operand)?;
    if let (PlanType::Closure(signature), mir::Operand::Move(owner)) = (source, &operand) {
        native_source = Ty::new_box(tcx, crate::types::callable_object_type(tcx, signature)?);
        operand = mir::Operand::Move(tcx.mk_place_field(*owner, FieldIdx::from_u32(0), native_source));
    }
    let coercion = trait_object_coercion(tcx, operand, native_source, boxed)?;
    Ok(Some((boxed, coercion)))
}

/// Return the dynamic object field used by the two owned stored callable views.
fn owned_callable_object<'tcx>(tcx: TyCtxt<'tcx>, ty: &PlanType) -> Result<Option<Ty<'tcx>>, PlanError> {
    match ty {
        PlanType::Closure(signature) => crate::types::callable_object_type(tcx, signature).map(Some),
        PlanType::ExclusiveClosure(signature) => {
            crate::types::borrowing_callable_object_type(tcx, signature, true).map(Some)
        }
        _ => Ok(None),
    }
}

/// Translate a scalar expression; preflight validation has established all result and operand types.
pub fn rvalue<'tcx>(
    tcx: TyCtxt<'tcx>,
    sources: &Sources<'_>,
    value: &RvalueKind,
    destination_type: &PlanType,
) -> Result<mir::Rvalue<'tcx>, PlanError> {
    Ok(match value {
        RvalueKind::UnitFunction(name) => unit_function_rvalue(tcx, name)?,
        RvalueKind::Discriminant(value) => mir::Rvalue::Discriminant(place(tcx, value)?),
        RvalueKind::IsVariant(..) => {
            return Err(PlanError::UnknownCallee(
                "variant test requires statement expansion".into(),
            ));
        }
        RvalueKind::FrozenText(text) => frozen_text(tcx, sources, text)?,
        RvalueKind::FrozenBytes(values) => frozen_bytes(tcx, values, rustc_span::DUMMY_SP)?,
        RvalueKind::FrozenCollection(ty, values) => crate::frozen_values::construct(tcx, ty, values)?,
        RvalueKind::TagToInt(value) => {
            mir::Rvalue::Cast(mir::CastKind::IntToInt, operand(tcx, sources, value)?, tcx.types.i64)
        }
        RvalueKind::Use(value) => mir::Rvalue::Use(operand(tcx, sources, value)?, mir::WithRetag::Yes),
        RvalueKind::NativeAlias(value, source, target) => {
            native_alias(tcx, sources, value, source, target, destination_type)?
        }
        RvalueKind::NumericCast(value, source, target) => numeric_cast_rvalue(tcx, sources, value, source, target)?,
        RvalueKind::FunctionItem(callee) => function_item_rvalue(tcx, sources, callee)?,
        RvalueKind::ClosureObject(value) => closure_receiver(tcx, value, destination_type)?,
        RvalueKind::ReifyFunction(value) => reify_function_rvalue(tcx, sources, value, destination_type)?,
        RvalueKind::FunctionAddress(value) => mir::Rvalue::Cast(
            mir::CastKind::PointerExposeProvenance,
            operand(tcx, sources, value)?,
            tcx.types.usize,
        ),
        RvalueKind::IntToFloat(value) => {
            mir::Rvalue::Cast(mir::CastKind::IntToFloat, operand(tcx, sources, value)?, tcx.types.f64)
        }
        RvalueKind::FloatToInt(value) => {
            mir::Rvalue::Cast(mir::CastKind::FloatToInt, operand(tcx, sources, value)?, tcx.types.i64)
        }
        RvalueKind::BoolToInt(value) => {
            mir::Rvalue::Cast(mir::CastKind::IntToInt, operand(tcx, sources, value)?, tcx.types.i64)
        }
        RvalueKind::Unary(op, value) => unary_rvalue(tcx, sources, op, value)?,
        RvalueKind::Binary(op, left, right) => mir::Rvalue::BinaryOp(
            binary(
                op,
                matches!(destination_type, PlanType::CheckedInt | PlanType::CheckedNumeric(_)),
            ),
            Box::new((operand(tcx, sources, left)?, operand(tcx, sources, right)?)),
        ),
        // A range value's native layout is the tuple of its declared fields.
        RvalueKind::Tuple(elements) | RvalueKind::Range(elements) => tuple_rvalue(tcx, sources, elements)?,

        RvalueKind::Model(_, elements) | RvalueKind::OpenModel(_, elements) | RvalueKind::Enum(_, _, elements) => {
            nominal_aggregate(tcx, sources, value, destination_type, elements)?
        }
        RvalueKind::Array(elements) => formatting_array(tcx, sources, destination_type, elements)?,
        RvalueKind::RawAddressOf(value, mutable) => mir::Rvalue::RawPtr(
            if *mutable {
                mir::RawPtrKind::Mut
            } else {
                mir::RawPtrKind::Const
            },
            place(tcx, value)?,
        ),
        RvalueKind::PointerCast(value, target) => mir::Rvalue::Cast(
            mir::CastKind::PtrToPtr,
            operand(tcx, sources, value)?,
            native_type(tcx, target)?,
        ),
        RvalueKind::PointerOffset(pointer, offset) => mir::Rvalue::BinaryOp(
            mir::BinOp::Offset,
            Box::new((operand(tcx, sources, pointer)?, operand(tcx, sources, offset)?)),
        ),
        RvalueKind::PointerAddress(pointer) => mir::Rvalue::Cast(
            mir::CastKind::PointerExposeProvenance,
            operand(tcx, sources, pointer)?,
            tcx.types.usize,
        ),
        RvalueKind::MutBorrow(value) => mir::Rvalue::Ref(
            tcx.lifetimes.re_erased,
            mir::BorrowKind::Mut {
                kind: mir::MutBorrowKind::Default,
            },
            place(tcx, value)?,
        ),
        RvalueKind::Borrow(value) => {
            mir::Rvalue::Ref(tcx.lifetimes.re_erased, mir::BorrowKind::Shared, place(tcx, value)?)
        }
        RvalueKind::UnsizeTraitObject(value, source, target) => {
            trait_object_rvalue(tcx, sources, value, source, target, destination_type)?
        }
        RvalueKind::UnsizeSlice(value) => mir::Rvalue::Cast(
            mir::CastKind::PointerCoercion(
                rustc_middle::ty::adjustment::PointerCoercion::Unsize,
                mir::CoercionSource::Implicit,
            ),
            operand(tcx, sources, value)?,
            native_type(tcx, destination_type)?,
        ),
    })
}

/// Borrow the boxed callable's referent for the shared or exclusive receiver required by its call.
fn closure_receiver<'tcx>(
    tcx: TyCtxt<'tcx>,
    value: &crate::plan::Place,
    destination_type: &PlanType,
) -> Result<mir::Rvalue<'tcx>, PlanError> {
    let mut boxed = place(tcx, value)?;
    let object = match destination_type {
        PlanType::ClosureRef(signature) => Some(crate::types::callable_object_type(tcx, signature)?),
        PlanType::ExclusiveClosureRef(signature) => {
            Some(crate::types::borrowing_callable_object_type(tcx, signature, true)?)
        }
        PlanType::LendingClosureRef(signature) => Some(crate::types::lending_callable_object_type(tcx, signature)?),
        _ => None,
    };
    if let Some(object) = object {
        let ty = Ty::new_box(tcx, object);
        boxed = tcx.mk_place_field(boxed, FieldIdx::from_usize(0), ty);
    }
    Ok(mir::Rvalue::Ref(
        tcx.lifetimes.re_erased,
        if matches!(
            destination_type,
            PlanType::ExclusiveClosureRef(_) | PlanType::LendingClosureRef(_)
        ) {
            mir::BorrowKind::Mut {
                kind: mir::MutBorrowKind::Default,
            }
        } else {
            mir::BorrowKind::Shared
        },
        boxed.project_deeper(&[mir::ProjectionElem::Deref], tcx),
    ))
}

/// The function handle of a resolved callee, as a value.
fn function_item_rvalue<'tcx>(
    tcx: TyCtxt<'tcx>,
    sources: &Sources<'_>,
    callee: &crate::plan::Callee,
) -> Result<mir::Rvalue<'tcx>, PlanError> {
    Ok(mir::Rvalue::Use(
        mir::Operand::function_handle(
            tcx,
            crate::callees::resolve(tcx, callee)?,
            [],
            sources.span(&callee.span)?,
        ),
        mir::WithRetag::Yes,
    ))
}

/// Coerce a safe function item to the function pointer its destination declares.
fn reify_function_rvalue<'tcx>(
    tcx: TyCtxt<'tcx>,
    sources: &Sources<'_>,
    value: &Operand,
    destination_type: &PlanType,
) -> Result<mir::Rvalue<'tcx>, PlanError> {
    Ok(mir::Rvalue::Cast(
        mir::CastKind::PointerCoercion(
            rustc_middle::ty::adjustment::PointerCoercion::ReifyFnPointer(rustc_hir::Safety::Safe),
            mir::CoercionSource::Implicit,
        ),
        operand(tcx, sources, value)?,
        native_type(tcx, destination_type)?,
    ))
}

/// Convert a reference to a concrete value into a reference to the Rust trait object its destination holds. rustc's
/// trait solver first proves the whole conversion, the principal trait and every auto trait such as `Send` included;
/// the plan's request is never evidence that the value implements the object.
fn trait_object_rvalue<'tcx>(
    tcx: TyCtxt<'tcx>,
    sources: &Sources<'_>,
    value: &Operand,
    source: &PlanType,
    target: &PlanType,
    destination: &PlanType,
) -> Result<mir::Rvalue<'tcx>, PlanError> {
    let mut native_source = native_type(tcx, source)?;
    let native_target = native_type(tcx, target)?;
    if native_target != native_type(tcx, destination)? {
        return Err(PlanError::Invalid {
            function: "trait object conversion".into(),
            reason: "the coercion target differs from the destination type".into(),
        });
    }
    let mut operand = self::operand(tcx, sources, value)?;
    // A stored view hands Rust's owned callback box the allocation it already owns.
    if let (PlanType::Closure(signature), PlanType::NativeClosure(..), mir::Operand::Move(owner)) =
        (source, target, &operand)
    {
        native_source = Ty::new_box(tcx, crate::types::callable_object_type(tcx, signature)?);
        operand = mir::Operand::Move(tcx.mk_place_field(*owner, FieldIdx::from_u32(0), native_source));
    }
    trait_object_coercion(tcx, operand, native_source, native_target)
}

/// Prove a native pointer unsizing with the rustc trait solver before emitting its MIR.
fn trait_object_coercion<'tcx>(
    tcx: TyCtxt<'tcx>,
    value: mir::Operand<'tcx>,
    source: Ty<'tcx>,
    target: Ty<'tcx>,
) -> Result<mir::Rvalue<'tcx>, PlanError> {
    use rustc_infer::infer::TyCtxtInferExt;
    use rustc_trait_selection::traits::query::evaluate_obligation::InferCtxtExt;

    let refused = || PlanError::Invalid {
        function: "trait object conversion".into(),
        reason: format!("rustc cannot prove `{source}` converts to `{target}`"),
    };
    let coerce = tcx.lang_items().coerce_unsized_trait().ok_or_else(refused)?;
    let (infcx, environment) = tcx
        .infer_ctxt()
        .build_with_typing_env(ty::TypingEnv::fully_monomorphized());
    let obligation = rustc_infer::traits::Obligation::new(
        tcx,
        rustc_middle::traits::ObligationCause::dummy(),
        environment,
        ty::TraitRef::new(tcx, coerce, [source, target]),
    );
    if !infcx.predicate_must_hold_modulo_regions(&obligation) {
        return Err(refused());
    }
    Ok(mir::Rvalue::Cast(
        mir::CastKind::PointerCoercion(
            rustc_middle::ty::adjustment::PointerCoercion::Unsize,
            mir::CoercionSource::Implicit,
        ),
        value,
        target,
    ))
}

/// Resolve a retained executor callback before reifying its safe no-argument, unit-returning function pointer.
fn unit_function_rvalue<'tcx>(tcx: TyCtxt<'tcx>, name: &str) -> Result<mir::Rvalue<'tcx>, PlanError> {
    let def = crate::callees::planned(tcx, name)?;
    Ok(mir::Rvalue::Cast(
        mir::CastKind::PointerCoercion(
            rustc_middle::ty::adjustment::PointerCoercion::ReifyFnPointer(rustc_hir::Safety::Safe),
            mir::CoercionSource::Implicit,
        ),
        mir::Operand::function_handle(tcx, def, [], rustc_span::DUMMY_SP),
        native_type(tcx, &PlanType::UnitFunction)?,
    ))
}

/// Select the native numeric cast from the checked source/target families, resolving the operand before its target.
fn numeric_cast_rvalue<'tcx>(
    tcx: TyCtxt<'tcx>,
    sources: &Sources<'_>,
    value: &Operand,
    source: &PlanType,
    target: &PlanType,
) -> Result<mir::Rvalue<'tcx>, PlanError> {
    let source_float = matches!(source, PlanType::Float | PlanType::F32 | PlanType::F64);
    let target_float = matches!(target, PlanType::Float | PlanType::F32 | PlanType::F64);
    let kind = match (source_float, target_float) {
        (true, true) => mir::CastKind::FloatToFloat,
        (true, false) => mir::CastKind::FloatToInt,
        (false, true) => mir::CastKind::IntToFloat,
        (false, false) => mir::CastKind::IntToInt,
    };
    Ok(mir::Rvalue::Cast(
        kind,
        operand(tcx, sources, value)?,
        native_type(tcx, target)?,
    ))
}

/// Map checked unary intent to MIR after preflight admission; operand construction still propagates source errors.
fn unary_rvalue<'tcx>(
    tcx: TyCtxt<'tcx>,
    sources: &Sources<'_>,
    op: &UnaryOp,
    value: &Operand,
) -> Result<mir::Rvalue<'tcx>, PlanError> {
    Ok(mir::Rvalue::UnaryOp(
        match op {
            UnaryOp::Not => mir::UnOp::Not,
            UnaryOp::Negate => mir::UnOp::Neg,
            UnaryOp::Invert => mir::UnOp::Not,
        },
        operand(tcx, sources, value)?,
    ))
}

/// Construct a tuple aggregate from its borrowed source operands in order; ranges use this same declared layout.
fn tuple_rvalue<'tcx>(
    tcx: TyCtxt<'tcx>,
    sources: &Sources<'_>,
    elements: &[Operand],
) -> Result<mir::Rvalue<'tcx>, PlanError> {
    Ok(mir::Rvalue::Aggregate(
        Box::new(mir::AggregateKind::Tuple),
        IndexVec::from_raw(
            elements
                .iter()
                .map(|element| operand(tcx, sources, element))
                .collect::<Result<Vec<_>, _>>()?,
        ),
    ))
}

/// Construct a checked nominal payload with its exact native field count. An opaque zero-field metadata view never
/// authorizes constructing a native owner that actually contains hidden fields; real unit structs remain supported.
fn nominal_aggregate<'tcx>(
    tcx: TyCtxt<'tcx>,
    sources: &Sources<'_>,
    value: &RvalueKind,
    destination_type: &PlanType,
    elements: &[Operand],
) -> Result<mir::Rvalue<'tcx>, PlanError> {
    let ty = native_type(tcx, destination_type)?;
    let ty::Adt(definition, args) = ty.kind() else {
        return Err(PlanError::Invalid {
            function: "model".into(),
            reason: "model construction requires an ADT destination".into(),
        });
    };
    let mut operands = elements
        .iter()
        .map(|value| operand(tcx, sources, value))
        .collect::<Result<Vec<_>, _>>()?;
    if matches!(value, RvalueKind::Model(..) | RvalueKind::OpenModel(..)) {
        if let Some(marker) = crate::generic_layouts::marker_type(tcx, *definition, args, operands.len()) {
            operands.push(mir::Operand::Constant(Box::new(mir::ConstOperand {
                span: rustc_span::DUMMY_SP,
                user_ty: None,
                const_: mir::Const::Val(mir::ConstValue::ZeroSized, marker),
            })));
        }
        if !definition.is_struct() || definition.non_enum_variant().fields.len() != operands.len() {
            return Err(PlanError::Unsupported {
                function: tcx.def_path_str(definition.did()),
                reason: "constructor payload does not match the complete native struct layout".into(),
            });
        }
    }
    Ok(mir::Rvalue::Aggregate(
        Box::new(mir::AggregateKind::Adt(
            definition.did(),
            rustc_abi::VariantIdx::from_usize(match value {
                RvalueKind::Enum(_, variant, _) => index(*variant)?,
                _ => 0,
            }),
            *args,
            None,
            None,
        )),
        IndexVec::from_raw(operands),
    ))
}

/// Preserve owned versus borrowed text elements in the formatting helper's fixed native array.
fn formatting_array<'tcx>(
    tcx: TyCtxt<'tcx>,
    sources: &Sources<'_>,
    destination_type: &PlanType,
    elements: &[Operand],
) -> Result<mir::Rvalue<'tcx>, PlanError> {
    let element = match destination_type {
        PlanType::StringArray(_) => native_type(tcx, &PlanType::String)?,
        PlanType::StrArray(_) => native_type(tcx, &PlanType::StrRef)?,
        _ => {
            return Err(PlanError::Invalid {
                function: "array".into(),
                reason: "array expression requires a formatting array destination".into(),
            });
        }
    };
    let operands = elements
        .iter()
        .map(|value| operand(tcx, sources, value))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(mir::Rvalue::Aggregate(
        Box::new(mir::AggregateKind::Array(element)),
        IndexVec::from_raw(operands),
    ))
}

/// Decode exact frontend-owned numeric payloads only after the Incan admission table selects their carrier.
fn numeric_constant<'tcx>(
    tcx: TyCtxt<'tcx>,
    text: &str,
    ty: &PlanType,
    span: Span,
) -> Result<mir::Operand<'tcx>, PlanError> {
    let native = native_type(tcx, ty)?;
    let scalar = numeric_constant_scalar(tcx, text, ty)?;
    Ok(mir::Operand::const_from_scalar(tcx, native, scalar, span))
}

/// Decode the exact carrier for immediate MIR values and scalar fields of baked allocations.
pub(crate) fn numeric_constant_scalar(tcx: TyCtxt<'_>, text: &str, ty: &PlanType) -> Result<Scalar, PlanError> {
    let invalid = || PlanError::Invalid {
        function: "numeric constant".into(),
        reason: format!("invalid payload {text}"),
    };
    Ok(match ty {
        PlanType::ISize => Scalar::from_int(
            text.parse::<i128>().map_err(|_| invalid())?,
            tcx.data_layout.pointer_size(),
        ),
        PlanType::USize => Scalar::from_uint(
            text.parse::<u128>().map_err(|_| invalid())?,
            tcx.data_layout.pointer_size(),
        ),
        PlanType::Int => Scalar::from_i64(text.parse::<i64>().map_err(|_| invalid())?),
        PlanType::F32 => Scalar::from_u32(text.parse::<u32>().map_err(|_| invalid())?),
        PlanType::F64 => Scalar::from_u64(text.parse::<u64>().map_err(|_| invalid())?),
        PlanType::I8 => Scalar::from_i8(text.parse::<i8>().map_err(|_| invalid())?),
        PlanType::I16 => Scalar::from_i16(text.parse::<i16>().map_err(|_| invalid())?),
        PlanType::I32 => Scalar::from_i32(text.parse::<i32>().map_err(|_| invalid())?),
        PlanType::I128 => Scalar::from_i128(text.parse::<i128>().map_err(|_| invalid())?),
        PlanType::U8 => Scalar::from_u8(text.parse::<u8>().map_err(|_| invalid())?),
        PlanType::U16 => Scalar::from_u16(text.parse::<u16>().map_err(|_| invalid())?),
        PlanType::U32 => Scalar::from_u32(text.parse::<u32>().map_err(|_| invalid())?),
        PlanType::U64 => Scalar::from_u64(text.parse::<u64>().map_err(|_| invalid())?),
        PlanType::U128 => Scalar::from_u128(text.parse::<u128>().map_err(|_| invalid())?),
        _ => return Err(invalid()),
    })
}
