//! Static literal storage for dependency-owned frozen collection carriers.

use crate::error::PlanError;
use crate::plan::{Constant, FrozenValue, PlanType};
use crate::types::native_type;
use incan_frozen_index::{Fingerprint, FrozenKey, bake_buckets};
use incan_lang::lang::types::collections::{self, CollectionTypeId};
use incan_mir_plan_native::{frozen_keys::key_is_indexed, tuple_element_type};
use rustc_abi::{FieldIdx, Size, TagEncoding, VariantIdx, Variants};
use rustc_index::IndexVec;
use rustc_middle::mir::{
    self,
    interpret::{AllocId, AllocInit, Allocation, Pointer, Scalar, alloc_range},
};
use rustc_middle::ty::{self, Ty, TyCtxt};

#[cfg(test)]
#[path = "frozen_values_tests.rs"]
mod tests;

/// Name unsupported static layouts before they can produce invalid MIR or uninitialized pointer data.
fn invalid(reason: impl Into<String>) -> PlanError {
    PlanError::Invalid {
        function: "frozen collection".into(),
        reason: format!("unsupported frozen collection {}", reason.into()),
    }
}

/// The linked frozen-text carrier's const fields, including its optional deferred source.
pub(crate) struct TextStorage<'tcx> {
    /// The dependency-owned carrier constructed by a text literal.
    pub(crate) definition: ty::AdtDef<'tcx>,
    /// Generic arguments retained from the linked carrier.
    pub(crate) args: ty::GenericArgsRef<'tcx>,
    /// Its eager program-lifetime string slice.
    pub(crate) text: Ty<'tcx>,
    /// Its optional shared program-lifetime lazy cell, when the linked provider declares one.
    pub(crate) deferred: Option<Ty<'tcx>>,
}

/// Share linked frozen-text field validation between MIR aggregates and nested constant allocations.
/// A seed's single eager field and a provider with an additional deferred cell share the same literal contract.
pub(crate) fn text_storage<'tcx>(tcx: TyCtxt<'tcx>, carrier: Ty<'tcx>) -> Result<TextStorage<'tcx>, PlanError> {
    let ty::Adt(definition, args) = carrier.kind() else {
        return Err(invalid("text carrier is not an ADT"));
    };
    if !definition.is_struct() {
        return Err(invalid("text carrier is not a struct"));
    }
    let fields = &definition.non_enum_variant().fields;
    if !matches!(fields.len(), 1 | 2) {
        return Err(invalid("text carrier field arity"));
    }
    let text = fields[FieldIdx::from_usize(0)].ty(tcx, *args).skip_normalization();
    if !matches!(text.kind(), ty::Ref(region, inner, rustc_hir::Mutability::Not) if region.is_static() && inner.is_str())
    {
        return Err(invalid("text field is not static text"));
    }
    let deferred = if fields.len() == 2 {
        let field = fields[FieldIdx::from_usize(1)].ty(tcx, *args).skip_normalization();
        let ty::Adt(option, arguments) = field.kind() else {
            return Err(invalid("deferred text field is not an option"));
        };
        if Some(option.did()) != tcx.lang_items().option_type()
            || !matches!(arguments.type_at(0).kind(), ty::Ref(region, _, rustc_hir::Mutability::Not) if region.is_static())
        {
            return Err(invalid(
                "deferred text field is not an optional static shared reference",
            ));
        }
        Some(field)
    } else {
        None
    };
    Ok(TextStorage {
        definition: *definition,
        args: *args,
        text,
        deferred,
    })
}

/// Form `None` for a linked Option field through its target-derived allocation layout, never a guessed niche.
pub(crate) fn empty_option_operand<'tcx>(tcx: TyCtxt<'tcx>, field: Ty<'tcx>) -> Result<mir::Operand<'tcx>, PlanError> {
    let ty::Adt(definition, _) = field.kind() else {
        return Err(invalid("empty option is not an ADT"));
    };
    if Some(definition.did()) != tcx.lang_items().option_type() {
        return Err(invalid("empty option has a different owner"));
    }
    let layout = tcx
        .layout_of(ty::TypingEnv::fully_monomorphized().as_query_input(field))
        .map_err(|error| invalid(format!("empty option layout: {error:?}")))?;
    let mut allocation = Allocation::new(layout.size, layout.align.abi, AllocInit::Uninit, ());
    write_empty_variant(tcx, &mut allocation, Size::ZERO, layout, *definition)?;
    allocation.mutability = rustc_hir::Mutability::Not;
    let alloc_id = tcx.reserve_and_set_memory_dedup(tcx.mk_const_alloc(allocation), mir::interpret::CTFE_ALLOC_SALT);
    Ok(mir::Operand::Constant(Box::new(mir::ConstOperand {
        span: rustc_span::DUMMY_SP,
        user_ty: None,
        const_: mir::Const::Val(
            mir::ConstValue::Indirect {
                alloc_id,
                offset: Size::ZERO,
            },
            field,
        ),
    })))
}

/// Build the dependency-owned wrapper over its immutable data and any index field declared by the linked carrier.
pub fn construct<'tcx>(
    tcx: TyCtxt<'tcx>,
    ty: &PlanType,
    values: &[FrozenValue],
) -> Result<mir::Rvalue<'tcx>, PlanError> {
    let carrier = native_type(tcx, ty)?;
    let storage = storage(tcx, carrier, ty)?;
    let width = collection_width(ty)?;
    let (id, count) = allocate(tcx, storage.element, width, values)?;
    let mut operands = vec![literal_slice(id, count, storage.data)];
    if let Some(index) = storage.index {
        let (id, count) = allocate_index(tcx, ty, width, values)?;
        operands.push(literal_slice(id, count, index));
    }
    Ok(mir::Rvalue::Aggregate(
        Box::new(mir::AggregateKind::Adt(
            storage.definition.did(),
            VariantIdx::from_usize(0),
            storage.args,
            None,
            None,
        )),
        IndexVec::from_raw(operands),
    ))
}

/// Form a MIR operand using the linked field type and the allocation's element count.
fn literal_slice(id: AllocId, count: u64, field: Ty<'_>) -> mir::Operand<'_> {
    mir::Operand::Constant(Box::new(mir::ConstOperand {
        span: rustc_span::DUMMY_SP,
        user_ty: None,
        const_: mir::Const::Val(
            mir::ConstValue::Slice {
                alloc_id: id,
                meta: count,
            },
            field,
        ),
    }))
}

/// The linked ADT and its validated slice fields, in declaration order.
struct Storage<'tcx> {
    definition: ty::AdtDef<'tcx>,
    args: ty::GenericArgsRef<'tcx>,
    data: Ty<'tcx>,
    element: Ty<'tcx>,
    index: Option<Ty<'tcx>>,
}

/// Validate the linked data slice and admit a second field only for the indexed set and dictionary layouts.
fn storage<'tcx>(tcx: TyCtxt<'tcx>, carrier: Ty<'tcx>, plan: &PlanType) -> Result<Storage<'tcx>, PlanError> {
    let ty::Adt(definition, args) = carrier.kind() else {
        return Err(invalid("carrier is not an ADT"));
    };
    if !definition.is_struct() {
        return Err(invalid("carrier is not a struct"));
    }
    let fields = &definition.non_enum_variant().fields;
    let [data, remaining @ ..] = fields.raw.as_slice() else {
        return Err(invalid("carrier has no data field"));
    };
    let data_type = data.ty(tcx, *args).skip_normalization();
    let element = slice_element(data_type).ok_or_else(|| invalid("data field is not a shared static slice"))?;
    let index = match remaining {
        [] => None,
        [index] if indexed_data_matches(plan, element, args) && data.name.as_str() == "data" => {
            let index_type = index.ty(tcx, *args).skip_normalization();
            if index.name.as_str() != "index" || slice_element(index_type) != Some(tcx.types.usize) {
                return Err(invalid("second field must be `index: &'static [usize]`"));
            }
            Some(index_type)
        }
        [_] => return Err(invalid("two fields require the indexed set or dictionary data layout")),
        _ => return Err(invalid("carrier has more than two storage fields")),
    };
    Ok(Storage {
        definition: *definition,
        args: *args,
        data: data_type,
        element,
        index,
    })
}

/// The indexed carrier's data rows must retain the linked set element or linked dictionary key and value types.
fn indexed_data_matches<'tcx>(plan: &PlanType, element: Ty<'tcx>, args: ty::GenericArgsRef<'tcx>) -> bool {
    let PlanType::FrozenCollection(name, _) = plan else {
        return false;
    };
    match collections::from_str(name) {
        Some(CollectionTypeId::FrozenSet) => args.types().eq([element]),
        Some(CollectionTypeId::FrozenDict) => {
            matches!(element.kind(), ty::Tuple(fields) if args.types().eq(fields.iter()))
        }
        _ => false,
    }
}

/// Read the element type only from a shared, program-lifetime slice.
fn slice_element(field: Ty<'_>) -> Option<Ty<'_>> {
    let ty::Ref(region, pointee, rustc_hir::Mutability::Not) = field.kind() else {
        return None;
    };
    match pointee.kind() {
        ty::Slice(element) if region.is_static() => Some(*element),
        _ => None,
    }
}

/// A dictionary row has two logical storage arguments. A list item or set item is one value, even if it is a pair.
fn collection_width(ty: &PlanType) -> Result<usize, PlanError> {
    match ty {
        PlanType::FrozenCollection(_, elements) if matches!(elements.len(), 1 | 2) => Ok(elements.len()),
        _ => Err(invalid("unexpected collection arity")),
    }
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

/// Hash each admitted key once, then emit the bucket offsets and row ordinals with target width and alignment.
fn allocate_index(
    tcx: TyCtxt<'_>,
    ty: &PlanType,
    width: usize,
    values: &[FrozenValue],
) -> Result<(AllocId, u64), PlanError> {
    let mut hashes = Vec::new();
    if let PlanType::FrozenCollection(_, fields) = ty
        && let Some(key) = fields.first()
        && key_is_indexed(key)
    {
        hashes.reserve(values.len() / width);
        for row in values.chunks_exact(width) {
            let mut state = Fingerprint::new();
            fingerprint(key, &row[0], &mut state)?;
            hashes.push(state.finish());
        }
    }
    let index = bake_buckets(&hashes);
    let count = u64::try_from(index.len()).map_err(|_| invalid("bucket table length"))?;
    let layout = tcx
        .layout_of(ty::TypingEnv::fully_monomorphized().as_query_input(tcx.types.usize))
        .map_err(|error| invalid(format!("bucket ordinal layout: {error:?}")))?;
    let word = layout.size;
    let size = word
        .checked_mul(count, &tcx.data_layout)
        .ok_or_else(|| invalid("bucket table exceeds target limits"))?;
    let mut allocation = Allocation::new(size, layout.align.abi, AllocInit::Uninit, ());
    let mut offset = Size::ZERO;
    for ordinal in index {
        put(
            tcx,
            &mut allocation,
            offset,
            word,
            Scalar::from_uint(ordinal as u128, word),
        )?;
        offset += word;
    }
    allocation.mutability = rustc_hir::Mutability::Not;
    let id = tcx.reserve_and_set_memory_dedup(tcx.mk_const_alloc(allocation), mir::interpret::CTFE_ALLOC_SALT);
    Ok((id, count))
}

/// Hash a native literal through the same component encoding used by its runtime probe.
fn fingerprint(key: &PlanType, value: &FrozenValue, state: &mut Fingerprint) -> Result<(), PlanError> {
    match (key, value) {
        (_, FrozenValue::Scalar(Constant::Int(value))) => value.fingerprint_into(state),
        (_, FrozenValue::Scalar(Constant::Bool(value))) => value.fingerprint_into(state),
        (_, FrozenValue::Scalar(Constant::Float(value))) => value.fingerprint_into(state),
        (_, FrozenValue::Scalar(Constant::Text(value))) => value.fingerprint_into(state),
        (_, FrozenValue::Scalar(Constant::Numeric(value, ty))) => fingerprint_numeric(ty, value, state)?,
        (_, FrozenValue::Bytes(values)) => {
            state.word(values.len() as u128);
            for &value in values {
                let byte = u8::try_from(value).map_err(|_| invalid("non-byte hash input"))?;
                state.push_byte(byte);
            }
        }
        (PlanType::Tuple(fields), FrozenValue::Collection(_, values)) if fields.len() == values.len() => {
            for (field, value) in fields.iter().zip(values) {
                fingerprint(&tuple_element_type(field), value, state)?;
            }
        }
        _ => return Err(invalid("key fingerprint layout")),
    }
    Ok(())
}

/// Interpret checked exact-width literal payloads, including floating-point bit payloads.
fn fingerprint_numeric(ty: &PlanType, value: &str, state: &mut Fingerprint) -> Result<(), PlanError> {
    let invalid_value = |_: std::num::ParseIntError| invalid("numeric hash input");
    match ty {
        PlanType::F32 => f32::from_bits(value.parse().map_err(invalid_value)?).fingerprint_into(state),
        PlanType::F64 => f64::from_bits(value.parse().map_err(invalid_value)?).fingerprint_into(state),
        PlanType::Int | PlanType::I8 | PlanType::I16 | PlanType::I32 | PlanType::I128 | PlanType::ISize => {
            value.parse::<i128>().map_err(invalid_value)?.fingerprint_into(state);
        }
        _ => value.parse::<u128>().map_err(invalid_value)?.fingerprint_into(state),
    }
    Ok(())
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
        (ty::Adt(..), FrozenValue::Scalar(Constant::Text(value))) if native_type(tcx, &PlanType::FrozenStr)? == ty => {
            let storage = text_storage(tcx, ty)?;
            if let Some(deferred) = storage.deferred {
                let deferred_layout = tcx
                    .layout_of(ty::TypingEnv::fully_monomorphized().as_query_input(deferred))
                    .map_err(|error| invalid(format!("deferred text layout: {error:?}")))?;
                let ty::Adt(definition, _) = deferred.kind() else {
                    return Err(invalid("deferred text field is not an option"));
                };
                write_empty_variant(
                    tcx,
                    allocation,
                    offset + layout.fields.offset(1),
                    deferred_layout,
                    *definition,
                )?;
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
            let storage = storage(tcx, ty, &PlanType::FrozenBytes)?;
            if storage.element != tcx.types.u8 {
                return Err(invalid("frozen byte wrapper element"));
            }
            write(tcx, allocation, offset + layout.fields.offset(0), storage.data, value)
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
            let storage = storage(tcx, ty, carrier)?;
            let width = collection_width(carrier)?;
            let (id, count) = allocate(tcx, storage.element, width, values)?;
            fat_pointer(tcx, allocation, offset + layout.fields.offset(0), id, count)?;
            if storage.index.is_some() {
                let (id, count) = allocate_index(tcx, carrier, width, values)?;
                fat_pointer(tcx, allocation, offset + layout.fields.offset(1), id, count)?;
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
