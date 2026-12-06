//! Static literal storage for dependency-owned frozen collection carriers.

use crate::error::PlanError;
use crate::frozen_key_index;
use crate::plan::{Constant, FrozenValue, PlanType};
use crate::types::native_type;
use incan_lang::lang::types::collections::{self, CollectionTypeId};
use rustc_abi::{FieldIdx, Size, TagEncoding, VariantIdx, Variants};
use rustc_index::IndexVec;
use rustc_middle::mir::{
    self,
    interpret::{AllocId, AllocInit, Allocation, Pointer, Scalar, alloc_range},
};
use rustc_middle::ty::{self, Ty, TyCtxt};

/// Name unsupported static layouts before they can produce invalid MIR or uninitialized pointer data.
fn invalid(reason: impl Into<String>) -> PlanError {
    PlanError::Invalid {
        function: "frozen collection".into(),
        reason: format!("unsupported frozen collection {}", reason.into()),
    }
}

/// Build the dependency-owned wrapper over static rows and, for keyed collections, their baked lookup index.
pub fn construct<'tcx>(
    tcx: TyCtxt<'tcx>,
    ty: &PlanType,
    values: &[FrozenValue],
) -> Result<mir::Rvalue<'tcx>, PlanError> {
    let carrier = native_type(tcx, ty)?;
    let (definition, args) = static_carrier(carrier)?;
    let storage = bake_collection(tcx, carrier, ty, values)?;
    let fields = storage
        .into_iter()
        .map(|BakedSlice { field, alloc_id, count }| {
            mir::Operand::Constant(Box::new(mir::ConstOperand {
                span: rustc_span::DUMMY_SP,
                user_ty: None,
                const_: mir::Const::Val(mir::ConstValue::Slice { alloc_id, meta: count }, field),
            }))
        })
        .collect();
    Ok(mir::Rvalue::Aggregate(
        Box::new(mir::AggregateKind::Adt(
            definition.did(),
            VariantIdx::from_usize(0),
            args,
            None,
            None,
        )),
        IndexVec::from_raw(fields),
    ))
}

/// A typed slice backed by compiler-owned immutable memory.
struct BakedSlice<'tcx> {
    field: Ty<'tcx>,
    alloc_id: AllocId,
    count: u64,
}

/// Resolve the dependency-owned struct that will borrow the baked slices.
fn static_carrier<'tcx>(carrier: Ty<'tcx>) -> Result<(ty::AdtDef<'tcx>, ty::GenericArgsRef<'tcx>), PlanError> {
    let ty::Adt(definition, args) = carrier.kind() else {
        return Err(invalid("carrier is not an ADT"));
    };
    if !definition.is_struct() {
        return Err(invalid("carrier is not a struct"));
    }
    Ok((*definition, *args))
}

/// Read a static slice's type and its authoritative element layout from linked metadata.
fn slice_field<'tcx>(tcx: TyCtxt<'tcx>, carrier: Ty<'tcx>, slot: usize) -> Result<(Ty<'tcx>, Ty<'tcx>), PlanError> {
    let (definition, args) = static_carrier(carrier)?;
    let field = definition
        .non_enum_variant()
        .fields
        .get(FieldIdx::from_usize(slot))
        .ok_or_else(|| invalid("carrier slice field is missing"))?
        .ty(tcx, args)
        .skip_normalization();
    let ty::Ref(region, pointee, rustc_hir::Mutability::Not) = field.kind() else {
        return Err(invalid("field is not shared storage"));
    };
    let ty::Slice(element) = pointee.kind() else {
        return Err(invalid("field is not a slice"));
    };
    if !region.is_static() {
        return Err(invalid("slice lifetime is not static"));
    }
    Ok((field, *element))
}

/// Bake all backing slices in the linked carrier's field order, including for collections nested in literals.
fn bake_collection<'tcx>(
    tcx: TyCtxt<'tcx>,
    carrier: Ty<'tcx>,
    ty: &PlanType,
    values: &[FrozenValue],
) -> Result<Vec<BakedSlice<'tcx>>, PlanError> {
    let PlanType::FrozenCollection(name, elements) = ty else {
        return Err(invalid("expected a collection carrier"));
    };
    let (width, field_count) = match collections::from_str(name) {
        Some(CollectionTypeId::FrozenList) => (1, 1),
        Some(CollectionTypeId::FrozenSet) => (1, 2),
        Some(CollectionTypeId::FrozenDict) => (2, 2),
        _ => return Err(invalid("unknown collection carrier")),
    };
    let (definition, _) = static_carrier(carrier)?;
    if elements.len() != width || definition.non_enum_variant().fields.len() != field_count {
        return Err(invalid("unexpected collection arity or backing field count"));
    }
    let (field, element) = slice_field(tcx, carrier, 0)?;
    let (alloc_id, count) = allocate(tcx, element, width, values)?;
    let mut slices = Vec::with_capacity(field_count);
    slices.push(BakedSlice { field, alloc_id, count });
    if field_count == 2 {
        let (field, element) = slice_field(tcx, carrier, 1)?;
        if element != tcx.types.u64 {
            return Err(invalid("lookup index is not a static u64 slice"));
        }
        let index = frozen_key_index::bake(tcx, values, width)?;
        let (alloc_id, count) = allocate_index(tcx, &index)?;
        slices.push(BakedSlice { field, alloc_id, count });
    }
    Ok(slices)
}

/// Allocate the index at the target's u64 alignment and write its one-based row positions.
fn allocate_index(tcx: TyCtxt<'_>, slots: &[u64]) -> Result<(AllocId, u64), PlanError> {
    let layout = tcx
        .layout_of(ty::TypingEnv::fully_monomorphized().as_query_input(tcx.types.u64))
        .map_err(|error| invalid(format!("index layout: {error:?}")))?;
    let count = u64::try_from(slots.len()).map_err(|_| invalid("index length"))?;
    let size = layout
        .size
        .checked_mul(count, &tcx.data_layout)
        .ok_or_else(|| invalid("index exceeds target limits"))?;
    let mut allocation = Allocation::new(size, layout.align.abi, AllocInit::Uninit, ());
    for (offset, row) in (0..count).zip(slots) {
        put(
            tcx,
            &mut allocation,
            layout.size * offset,
            layout.size,
            Scalar::from_u64(*row),
        )?;
    }
    allocation.mutability = rustc_hir::Mutability::Not;
    let id = tcx.reserve_and_set_memory_dedup(tcx.mk_const_alloc(allocation), mir::interpret::CTFE_ALLOC_SALT);
    Ok((id, count))
}

/// Allocate source-ordered rows at their target-derived stride and alignment.
fn allocate<'tcx>(
    tcx: TyCtxt<'tcx>,
    element: Ty<'tcx>,
    width: usize,
    values: &[FrozenValue],
) -> Result<(AllocId, u64), PlanError> {
    let layout = tcx
        .layout_of(ty::TypingEnv::fully_monomorphized().as_query_input(element))
        .map_err(|error| invalid(format!("element layout: {error:?}")))?;
    if !values.len().is_multiple_of(width) {
        return Err(invalid("dictionary data is incomplete"));
    }
    let count = u64::try_from(values.len() / width).map_err(|_| invalid("literal length"))?;
    let size = layout
        .size
        .checked_mul(count, &tcx.data_layout)
        .ok_or_else(|| invalid("literal storage exceeds target limits"))?;
    let mut allocation = Allocation::new(size, layout.align.abi, AllocInit::Uninit, ());
    for (index, entries) in values.chunks(width).enumerate() {
        let index = u64::try_from(index).map_err(|_| invalid("literal index"))?;
        let offset = layout.size * index;
        if width == 2 {
            write_fields(tcx, &mut allocation, offset, element, entries)?;
        } else {
            write(tcx, &mut allocation, offset, element, &entries[0])?;
        }
    }
    allocation.mutability = rustc_hir::Mutability::Not;
    let id = tcx.reserve_and_set_memory_dedup(tcx.mk_const_alloc(allocation), mir::interpret::CTFE_ALLOC_SALT);
    Ok((id, count))
}

/// Write a tuple or a model in declaration order, using only the linked type's offsets and field types.
fn write_fields<'tcx>(
    tcx: TyCtxt<'tcx>,
    allocation: &mut Allocation,
    offset: Size,
    aggregate: Ty<'tcx>,
    values: &[FrozenValue],
) -> Result<(), PlanError> {
    let layout = tcx
        .layout_of(ty::TypingEnv::fully_monomorphized().as_query_input(aggregate))
        .map_err(|error| invalid(format!("aggregate layout: {error:?}")))?;
    if layout.fields.count() != values.len() {
        return Err(invalid("aggregate field arity"));
    }
    for (slot, value) in values.iter().enumerate() {
        let field = match aggregate.kind() {
            ty::Tuple(fields) => fields[slot],
            ty::Adt(definition, args) if definition.is_struct() => definition.non_enum_variant().fields
                [FieldIdx::from_usize(slot)]
            .ty(tcx, *args)
            .skip_normalization(),
            _ => return Err(invalid("literal field layout")),
        };
        write(tcx, allocation, offset + layout.fields.offset(slot), field, value)?;
    }
    Ok(())
}

/// Write a value using its exact native type, including pointer provenance for static strings and slices.
fn write<'tcx>(
    tcx: TyCtxt<'tcx>,
    allocation: &mut Allocation,
    offset: Size,
    ty: Ty<'tcx>,
    value: &FrozenValue,
) -> Result<(), PlanError> {
    if let FrozenValue::Collection(carrier, fields) = value
        && matches!(carrier, PlanType::Tuple(_) | PlanType::Model(..))
        && native_type(tcx, carrier)? == ty
    {
        return write_fields(tcx, allocation, offset, ty, fields);
    }
    let layout = tcx
        .layout_of(ty::TypingEnv::fully_monomorphized().as_query_input(ty))
        .map_err(|error| invalid(format!("value layout: {error:?}")))?;
    match (ty.kind(), value) {
        (ty::Adt(definition, _), FrozenValue::Collection(carrier @ PlanType::Enum(..), fields))
            if fields.is_empty() && native_type(tcx, carrier)? == ty =>
        {
            write_empty_variant(tcx, allocation, offset, layout, *definition)
        }
        (ty::Int(ty::IntTy::I64), FrozenValue::Scalar(Constant::Int(value))) => {
            put(tcx, allocation, offset, layout.size, Scalar::from_i64(*value))
        }
        (ty::Float(ty::FloatTy::F64), FrozenValue::Scalar(Constant::Float(value))) => {
            put(tcx, allocation, offset, layout.size, Scalar::from_u64(value.to_bits()))
        }
        (_, FrozenValue::Scalar(Constant::Numeric(value, carrier))) if native_type(tcx, carrier)? == ty => {
            let scalar = crate::values::numeric_constant_scalar(tcx, value, carrier)?;
            put(tcx, allocation, offset, layout.size, scalar)
        }
        (ty::Bool, FrozenValue::Scalar(Constant::Bool(value))) => {
            put(tcx, allocation, offset, layout.size, Scalar::from_bool(*value))
        }
        (ty::Tuple(fields), FrozenValue::Scalar(Constant::Unit)) if fields.is_empty() => Ok(()),
        (ty::Adt(definition, args), FrozenValue::Scalar(Constant::Text(value)))
            if native_type(tcx, &PlanType::FrozenStr)? == ty =>
        {
            if !definition.is_struct() || definition.non_enum_variant().fields.len() != 1 {
                return Err(invalid("frozen text wrapper layout"));
            }
            let field = definition.non_enum_variant().fields[FieldIdx::from_usize(0)]
                .ty(tcx, *args)
                .skip_normalization();
            if !matches!(field.kind(), ty::Ref(region, inner, rustc_hir::Mutability::Not) if region.is_static() && inner.is_str())
            {
                return Err(invalid("frozen text field is not static text"));
            }
            let id = tcx.allocate_bytes_dedup(value.as_bytes(), mir::interpret::CTFE_ALLOC_SALT);
            fat_pointer(
                tcx,
                allocation,
                offset + layout.fields.offset(0),
                id,
                u64::try_from(value.len()).map_err(|_| invalid("frozen text length"))?,
            )
        }
        (ty::Ref(region, inner, rustc_hir::Mutability::Not), FrozenValue::Scalar(Constant::Text(value)))
            if region.is_static() && inner.is_str() =>
        {
            let id = tcx.allocate_bytes_dedup(value.as_bytes(), mir::interpret::CTFE_ALLOC_SALT);
            fat_pointer(
                tcx,
                allocation,
                offset,
                id,
                u64::try_from(value.len()).map_err(|_| invalid("text length"))?,
            )
        }
        (ty::Adt(..), FrozenValue::Bytes(_)) if native_type(tcx, &PlanType::FrozenBytes)? == ty => {
            let (field, element) = slice_field(tcx, ty, 0)?;
            if element != tcx.types.u8 {
                return Err(invalid("frozen byte wrapper element"));
            }
            write(tcx, allocation, offset + layout.fields.offset(0), field, value)
        }
        (ty::Ref(region, inner, rustc_hir::Mutability::Not), FrozenValue::Bytes(values))
            if region.is_static() && matches!(inner.kind(), ty::Slice(element) if *element == tcx.types.u8) =>
        {
            let bytes = values
                .iter()
                .map(|value| u8::try_from(*value))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| invalid("non-byte literal"))?;
            let id = tcx.allocate_bytes_dedup(&bytes, mir::interpret::CTFE_ALLOC_SALT);
            fat_pointer(
                tcx,
                allocation,
                offset,
                id,
                u64::try_from(bytes.len()).map_err(|_| invalid("byte length"))?,
            )
        }
        (ty::Adt(..), FrozenValue::Collection(carrier, values)) if native_type(tcx, carrier)? == ty => {
            for (slot, slice) in bake_collection(tcx, ty, carrier, values)?.into_iter().enumerate() {
                fat_pointer(
                    tcx,
                    allocation,
                    offset + layout.fields.offset(slot),
                    slice.alloc_id,
                    slice.count,
                )?;
            }
            Ok(())
        }
        _ => Err(invalid("literal does not match its checked storage type")),
    }
}

/// Write the verified empty Option variant using the target layout's direct or niche tag.
fn write_empty_variant<'tcx>(
    tcx: TyCtxt<'tcx>,
    allocation: &mut Allocation,
    offset: Size,
    layout: rustc_middle::ty::layout::TyAndLayout<'tcx>,
    definition: ty::AdtDef<'tcx>,
) -> Result<(), PlanError> {
    let variant = VariantIdx::from_usize(0);
    if !definition.is_enum() || !definition.variant(variant).fields.is_empty() {
        return Err(invalid("empty option carrier"));
    }
    let Variants::Multiple {
        tag,
        ref tag_encoding,
        tag_field,
        ..
    } = layout.variants
    else {
        return match layout.variants {
            Variants::Single { index } if index == variant => Ok(()),
            _ => Err(invalid("uninhabited empty option carrier")),
        };
    };
    let value = match tag_encoding {
        TagEncoding::Direct => definition.discriminant_for_variant(tcx, variant).val,
        TagEncoding::Niche {
            niche_variants,
            niche_start,
            ..
        } if niche_variants.contains(&variant) => {
            niche_start.wrapping_add(u128::from(variant.as_u32() - niche_variants.start.as_u32()))
        }
        _ => return Err(invalid("empty option has no storage tag")),
    };
    let size = tag.size(&tcx);
    put(
        tcx,
        allocation,
        offset + layout.fields.offset(tag_field.as_usize()),
        size,
        Scalar::from_uint(size.truncate(value), size),
    )
}

/// Store the allocation pointer and element count using the target's pointer width, without erasing provenance.
fn fat_pointer(
    tcx: TyCtxt<'_>,
    allocation: &mut Allocation,
    offset: Size,
    id: AllocId,
    count: u64,
) -> Result<(), PlanError> {
    let width = tcx.data_layout.pointer_size();
    put(
        tcx,
        allocation,
        offset,
        width,
        Scalar::from_pointer(Pointer::new(id.into(), Size::ZERO), &tcx),
    )?;
    put(tcx, allocation, offset + width, width, Scalar::from_uint(count, width))
}

/// Write an already validated scalar at its target-derived offset, propagating allocation errors as named refusals.
fn put(tcx: TyCtxt<'_>, allocation: &mut Allocation, offset: Size, size: Size, value: Scalar) -> Result<(), PlanError> {
    allocation
        .write_scalar(&tcx, alloc_range(offset, size), value)
        .map_err(|error| invalid(format!("literal allocation: {error:?}")))
}
