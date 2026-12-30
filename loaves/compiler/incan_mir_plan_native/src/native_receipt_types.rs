//! Exhaustive adapters between existing native layout facts and the shared declared Incan receipt enums.

use crate::native_checked_identity::{capture_native_record_identity, restore_native_record_identity};
use crate::{ListLeaf, PlanType, SizedNumeric, TupleElement};
use internal_models::{NativeReceiptListLeaf, NativeReceiptNumeric, NativeReceiptTupleElement, NativeReceiptType};

/// Borrow each native fact once to capture the complete PlanType alternative without parsing a document.
pub fn capture_native_type(value: &PlanType) -> Result<NativeReceiptType, String> {
    Ok(match value {
        PlanType::Int => NativeReceiptType::Int,
        PlanType::Float => NativeReceiptType::Float,
        PlanType::I8 => NativeReceiptType::I8,
        PlanType::I16 => NativeReceiptType::I16,
        PlanType::I32 => NativeReceiptType::I32,
        PlanType::I128 => NativeReceiptType::I128,
        PlanType::ISize => NativeReceiptType::ISize,
        PlanType::USize => NativeReceiptType::USize,
        PlanType::U8 => NativeReceiptType::U8,
        PlanType::U16 => NativeReceiptType::U16,
        PlanType::U32 => NativeReceiptType::U32,
        PlanType::U64 => NativeReceiptType::U64,
        PlanType::U128 => NativeReceiptType::U128,
        PlanType::F32 => NativeReceiptType::F32,
        PlanType::F64 => NativeReceiptType::F64,
        PlanType::Bool => NativeReceiptType::Bool,
        PlanType::Unit => NativeReceiptType::Unit,
        PlanType::CheckedNumeric(field0) => NativeReceiptType::CheckedNumeric(capture_native_numeric(field0)?),
        PlanType::Never => NativeReceiptType::Never,
        PlanType::UnitFunction => NativeReceiptType::UnitFunction,
        PlanType::EnumTag => NativeReceiptType::EnumTag,
        PlanType::CheckedInt => NativeReceiptType::CheckedInt,
        PlanType::Tuple(field0) => NativeReceiptType::Tuple(
            field0
                .iter()
                .map(capture_native_tuple_element)
                .collect::<Result<_, _>>()?,
        ),
        PlanType::String => NativeReceiptType::String,
        PlanType::TupleRef(field0) => NativeReceiptType::TupleRef(
            field0
                .iter()
                .map(capture_native_tuple_element)
                .collect::<Result<_, _>>()?,
        ),
        PlanType::TupleMutRef(field0) => NativeReceiptType::TupleMutRef(
            field0
                .iter()
                .map(capture_native_tuple_element)
                .collect::<Result<_, _>>()?,
        ),
        PlanType::StringRef => NativeReceiptType::StringRef,
        PlanType::ScalarRef(field0) => {
            NativeReceiptType::ScalarRef(field0.iter().map(capture_native_type).collect::<Result<_, _>>()?)
        }
        PlanType::ScalarMutRef(field0) => {
            NativeReceiptType::ScalarMutRef(field0.iter().map(capture_native_type).collect::<Result<_, _>>()?)
        }
        PlanType::StringMutRef => NativeReceiptType::StringMutRef,
        PlanType::Decimal => NativeReceiptType::Decimal,
        PlanType::FrozenStr => NativeReceiptType::FrozenStr,
        PlanType::FrozenBytes => NativeReceiptType::FrozenBytes,
        PlanType::FrozenCollection(field0, field1) => NativeReceiptType::FrozenCollection(
            field0.clone(),
            field1.iter().map(capture_native_type).collect::<Result<_, _>>()?,
        ),
        PlanType::FrozenCollectionRef(field0, field1) => NativeReceiptType::FrozenCollectionRef(
            field0.clone(),
            field1.iter().map(capture_native_type).collect::<Result<_, _>>()?,
        ),
        PlanType::TypeToken(field0) => {
            NativeReceiptType::TypeToken(field0.iter().map(capture_native_type).collect::<Result<_, _>>()?)
        }
        PlanType::StaticText => NativeReceiptType::StaticText,
        PlanType::StaticBytes => NativeReceiptType::StaticBytes,
        PlanType::ValidationError => NativeReceiptType::ValidationError,
        PlanType::ValidationErrorRef => NativeReceiptType::ValidationErrorRef,
        PlanType::StrRef => NativeReceiptType::StrRef,
        PlanType::StringArray(field0) => NativeReceiptType::StringArray(*field0),
        PlanType::StrArray(field0) => NativeReceiptType::StrArray(*field0),
        PlanType::StringArrayRef(field0) => NativeReceiptType::StringArrayRef(*field0),
        PlanType::StrArrayRef(field0) => NativeReceiptType::StrArrayRef(*field0),
        PlanType::Enum(field0, field1) => NativeReceiptType::Enum(*field0, field1.clone()),
        PlanType::EnumRef(field0, field1) => NativeReceiptType::EnumRef(*field0, field1.clone()),
        PlanType::EnumMutRef(field0, field1) => NativeReceiptType::EnumMutRef(*field0, field1.clone()),
        PlanType::Model(field0, field1) => NativeReceiptType::Model(*field0, field1.clone()),
        PlanType::ModelRef(field0, field1) => NativeReceiptType::ModelRef(*field0, field1.clone()),
        PlanType::ModelMutRef(field0, field1) => NativeReceiptType::ModelMutRef(*field0, field1.clone()),
        PlanType::StringSlice => NativeReceiptType::StringSlice,
        PlanType::StrSlice => NativeReceiptType::StrSlice,
        PlanType::List(field0, field1) => NativeReceiptType::List(capture_native_list_leaf(field0)?, *field1),
        PlanType::ListRef(field0, field1) => NativeReceiptType::ListRef(capture_native_list_leaf(field0)?, *field1),
        PlanType::ListMutRef(field0, field1) => {
            NativeReceiptType::ListMutRef(capture_native_list_leaf(field0)?, *field1)
        }
        PlanType::ListIntoIter(field0, field1) => {
            NativeReceiptType::ListIntoIter(capture_native_list_leaf(field0)?, *field1)
        }
        PlanType::ListIntoIterMutRef(field0, field1) => {
            NativeReceiptType::ListIntoIterMutRef(capture_native_list_leaf(field0)?, *field1)
        }
        PlanType::Set(field0) => NativeReceiptType::Set(capture_native_list_leaf(field0)?),
        PlanType::SetRef(field0) => NativeReceiptType::SetRef(capture_native_list_leaf(field0)?),
        PlanType::SetMutRef(field0) => NativeReceiptType::SetMutRef(capture_native_list_leaf(field0)?),
        PlanType::Dict(field0, field1) => {
            NativeReceiptType::Dict(capture_native_list_leaf(field0)?, capture_native_list_leaf(field1)?)
        }
        PlanType::DictRef(field0, field1) => {
            NativeReceiptType::DictRef(capture_native_list_leaf(field0)?, capture_native_list_leaf(field1)?)
        }
        PlanType::DictMutRef(field0, field1) => {
            NativeReceiptType::DictMutRef(capture_native_list_leaf(field0)?, capture_native_list_leaf(field1)?)
        }
        PlanType::RangeValue => NativeReceiptType::RangeValue,
        PlanType::ZipIterator(field0, field1) => NativeReceiptType::ZipIterator(
            capture_native_tuple_element(field0)?,
            capture_native_tuple_element(field1)?,
        ),
        PlanType::ZipIteratorRef(field0, field1) => NativeReceiptType::ZipIteratorRef(
            capture_native_tuple_element(field0)?,
            capture_native_tuple_element(field1)?,
        ),
        PlanType::ZipIteratorMutRef(field0, field1) => NativeReceiptType::ZipIteratorMutRef(
            capture_native_tuple_element(field0)?,
            capture_native_tuple_element(field1)?,
        ),
        PlanType::Generator(field0, field1) => NativeReceiptType::Generator(capture_native_list_leaf(field0)?, *field1),
        PlanType::GeneratorMutRef(field0, field1) => {
            NativeReceiptType::GeneratorMutRef(capture_native_list_leaf(field0)?, *field1)
        }
        PlanType::GeneratorYield(field0, field1) => {
            NativeReceiptType::GeneratorYield(capture_native_list_leaf(field0)?, *field1)
        }
        PlanType::GeneratorYieldRef(field0, field1) => {
            NativeReceiptType::GeneratorYieldRef(capture_native_list_leaf(field0)?, *field1)
        }
        PlanType::FunctionPointer(field0) => {
            NativeReceiptType::FunctionPointer(field0.iter().map(capture_native_type).collect::<Result<_, _>>()?)
        }
        PlanType::FunctionItem(field0, field1) => NativeReceiptType::FunctionItem(
            field0.clone(),
            field1.iter().map(capture_native_type).collect::<Result<_, _>>()?,
        ),
        PlanType::Closure(field0) => {
            NativeReceiptType::Closure(field0.iter().map(capture_native_type).collect::<Result<_, _>>()?)
        }
        PlanType::NativeClosure(field0, field1, field2) => NativeReceiptType::NativeClosure(
            field0.iter().map(capture_native_type).collect::<Result<_, _>>()?,
            *field1,
            *field2,
        ),
        PlanType::NativeTraitObject(field0, field1, field2) => {
            NativeReceiptType::NativeTraitObject(field0.clone(), *field1, *field2)
        }
        PlanType::SharedCallable(field0) => {
            NativeReceiptType::SharedCallable(field0.iter().map(capture_native_type).collect::<Result<_, _>>()?)
        }
        PlanType::ClosureOnce(field0) => {
            NativeReceiptType::ClosureOnce(field0.iter().map(capture_native_type).collect::<Result<_, _>>()?)
        }
        PlanType::ClosureRef(field0) => {
            NativeReceiptType::ClosureRef(field0.iter().map(capture_native_type).collect::<Result<_, _>>()?)
        }
        PlanType::BorrowingClosure(field0) => {
            NativeReceiptType::BorrowingClosure(field0.iter().map(capture_native_type).collect::<Result<_, _>>()?)
        }
        PlanType::BorrowingClosureRef(field0) => {
            NativeReceiptType::BorrowingClosureRef(field0.iter().map(capture_native_type).collect::<Result<_, _>>()?)
        }
        PlanType::ExclusiveClosure(field0) => {
            NativeReceiptType::ExclusiveClosure(field0.iter().map(capture_native_type).collect::<Result<_, _>>()?)
        }
        PlanType::ExclusiveClosureRef(field0) => {
            NativeReceiptType::ExclusiveClosureRef(field0.iter().map(capture_native_type).collect::<Result<_, _>>()?)
        }
        PlanType::CallableArguments(field0) => {
            NativeReceiptType::CallableArguments(field0.iter().map(capture_native_type).collect::<Result<_, _>>()?)
        }
        PlanType::Future(field0) => {
            NativeReceiptType::Future(field0.iter().map(capture_native_type).collect::<Result<_, _>>()?)
        }
        PlanType::NativeStr => NativeReceiptType::NativeStr,
        PlanType::NativeSlice(field0) => {
            NativeReceiptType::NativeSlice(field0.iter().map(capture_native_type).collect::<Result<_, _>>()?)
        }
        PlanType::SliceRef(field0) => {
            NativeReceiptType::SliceRef(field0.iter().map(capture_native_type).collect::<Result<_, _>>()?)
        }
        PlanType::SliceMutRef(field0) => {
            NativeReceiptType::SliceMutRef(field0.iter().map(capture_native_type).collect::<Result<_, _>>()?)
        }
        PlanType::NativeArray(field0, field1) => NativeReceiptType::NativeArray(
            field0.iter().map(capture_native_type).collect::<Result<_, _>>()?,
            *field1,
        ),
        PlanType::NativeArrayRef(field0, field1) => NativeReceiptType::NativeArrayRef(
            field0.iter().map(capture_native_type).collect::<Result<_, _>>()?,
            *field1,
        ),
        PlanType::NativeArrayMutRef(field0, field1) => NativeReceiptType::NativeArrayMutRef(
            field0.iter().map(capture_native_type).collect::<Result<_, _>>()?,
            *field1,
        ),
        PlanType::CChar => NativeReceiptType::CChar,
        PlanType::RawPointer(field0, field1) => NativeReceiptType::RawPointer(
            *field0,
            field1.iter().map(capture_native_type).collect::<Result<_, _>>()?,
        ),
        PlanType::Boxed(field0) => {
            NativeReceiptType::Boxed(field0.iter().map(capture_native_type).collect::<Result<_, _>>()?)
        }
        PlanType::Trait(field0) => NativeReceiptType::Trait(capture_native_record_identity(field0)?),
        PlanType::HashedIterator(field0) => {
            NativeReceiptType::HashedIterator(field0.iter().map(capture_native_type).collect::<Result<_, _>>()?)
        }
        PlanType::LendingClosure(field0) => {
            NativeReceiptType::LendingClosure(field0.iter().map(capture_native_type).collect::<Result<_, _>>()?)
        }
        PlanType::LendingClosureRef(field0) => {
            NativeReceiptType::LendingClosureRef(field0.iter().map(capture_native_type).collect::<Result<_, _>>()?)
        }
        PlanType::Parameter(field0, field1) => NativeReceiptType::Parameter(*field0, field1.clone()),
        PlanType::Applied(field0, field1) => NativeReceiptType::Applied(
            field0.clone(),
            field1.iter().map(capture_native_type).collect::<Result<_, _>>()?,
        ),
        PlanType::BorrowingClosureOnce(field0) => {
            NativeReceiptType::BorrowingClosureOnce(field0.iter().map(capture_native_type).collect::<Result<_, _>>()?)
        }
        PlanType::NativeClosureOnce(field0, field1, field2) => NativeReceiptType::NativeClosureOnce(
            field0.iter().map(capture_native_type).collect::<Result<_, _>>()?,
            *field1,
            *field2,
        ),
    })
}

/// Consume each stored fact to restore the complete PlanType alternative without parsing a document.
pub fn restore_native_type(value: NativeReceiptType) -> Result<PlanType, String> {
    Ok(match value {
        NativeReceiptType::Int => PlanType::Int,
        NativeReceiptType::Float => PlanType::Float,
        NativeReceiptType::I8 => PlanType::I8,
        NativeReceiptType::I16 => PlanType::I16,
        NativeReceiptType::I32 => PlanType::I32,
        NativeReceiptType::I128 => PlanType::I128,
        NativeReceiptType::ISize => PlanType::ISize,
        NativeReceiptType::USize => PlanType::USize,
        NativeReceiptType::U8 => PlanType::U8,
        NativeReceiptType::U16 => PlanType::U16,
        NativeReceiptType::U32 => PlanType::U32,
        NativeReceiptType::U64 => PlanType::U64,
        NativeReceiptType::U128 => PlanType::U128,
        NativeReceiptType::F32 => PlanType::F32,
        NativeReceiptType::F64 => PlanType::F64,
        NativeReceiptType::Bool => PlanType::Bool,
        NativeReceiptType::Unit => PlanType::Unit,
        NativeReceiptType::CheckedNumeric(field0) => PlanType::CheckedNumeric(restore_native_numeric(field0)?),
        NativeReceiptType::Never => PlanType::Never,
        NativeReceiptType::UnitFunction => PlanType::UnitFunction,
        NativeReceiptType::EnumTag => PlanType::EnumTag,
        NativeReceiptType::CheckedInt => PlanType::CheckedInt,
        NativeReceiptType::Tuple(field0) => PlanType::Tuple(
            field0
                .into_iter()
                .map(restore_native_tuple_element)
                .collect::<Result<_, _>>()?,
        ),
        NativeReceiptType::String => PlanType::String,
        NativeReceiptType::TupleRef(field0) => PlanType::TupleRef(
            field0
                .into_iter()
                .map(restore_native_tuple_element)
                .collect::<Result<_, _>>()?,
        ),
        NativeReceiptType::TupleMutRef(field0) => PlanType::TupleMutRef(
            field0
                .into_iter()
                .map(restore_native_tuple_element)
                .collect::<Result<_, _>>()?,
        ),
        NativeReceiptType::StringRef => PlanType::StringRef,
        NativeReceiptType::ScalarRef(field0) => {
            PlanType::ScalarRef(field0.into_iter().map(restore_native_type).collect::<Result<_, _>>()?)
        }
        NativeReceiptType::ScalarMutRef(field0) => {
            PlanType::ScalarMutRef(field0.into_iter().map(restore_native_type).collect::<Result<_, _>>()?)
        }
        NativeReceiptType::StringMutRef => PlanType::StringMutRef,
        NativeReceiptType::Decimal => PlanType::Decimal,
        NativeReceiptType::FrozenStr => PlanType::FrozenStr,
        NativeReceiptType::FrozenBytes => PlanType::FrozenBytes,
        NativeReceiptType::FrozenCollection(field0, field1) => PlanType::FrozenCollection(
            field0,
            field1.into_iter().map(restore_native_type).collect::<Result<_, _>>()?,
        ),
        NativeReceiptType::FrozenCollectionRef(field0, field1) => PlanType::FrozenCollectionRef(
            field0,
            field1.into_iter().map(restore_native_type).collect::<Result<_, _>>()?,
        ),
        NativeReceiptType::TypeToken(field0) => {
            PlanType::TypeToken(field0.into_iter().map(restore_native_type).collect::<Result<_, _>>()?)
        }
        NativeReceiptType::StaticText => PlanType::StaticText,
        NativeReceiptType::StaticBytes => PlanType::StaticBytes,
        NativeReceiptType::ValidationError => PlanType::ValidationError,
        NativeReceiptType::ValidationErrorRef => PlanType::ValidationErrorRef,
        NativeReceiptType::StrRef => PlanType::StrRef,
        NativeReceiptType::StringArray(field0) => PlanType::StringArray(field0),
        NativeReceiptType::StrArray(field0) => PlanType::StrArray(field0),
        NativeReceiptType::StringArrayRef(field0) => PlanType::StringArrayRef(field0),
        NativeReceiptType::StrArrayRef(field0) => PlanType::StrArrayRef(field0),
        NativeReceiptType::Enum(field0, field1) => PlanType::Enum(field0, field1),
        NativeReceiptType::EnumRef(field0, field1) => PlanType::EnumRef(field0, field1),
        NativeReceiptType::EnumMutRef(field0, field1) => PlanType::EnumMutRef(field0, field1),
        NativeReceiptType::Model(field0, field1) => PlanType::Model(field0, field1),
        NativeReceiptType::ModelRef(field0, field1) => PlanType::ModelRef(field0, field1),
        NativeReceiptType::ModelMutRef(field0, field1) => PlanType::ModelMutRef(field0, field1),
        NativeReceiptType::StringSlice => PlanType::StringSlice,
        NativeReceiptType::StrSlice => PlanType::StrSlice,
        NativeReceiptType::List(field0, field1) => PlanType::List(restore_native_list_leaf(field0)?, field1),
        NativeReceiptType::ListRef(field0, field1) => PlanType::ListRef(restore_native_list_leaf(field0)?, field1),
        NativeReceiptType::ListMutRef(field0, field1) => {
            PlanType::ListMutRef(restore_native_list_leaf(field0)?, field1)
        }
        NativeReceiptType::ListIntoIter(field0, field1) => {
            PlanType::ListIntoIter(restore_native_list_leaf(field0)?, field1)
        }
        NativeReceiptType::ListIntoIterMutRef(field0, field1) => {
            PlanType::ListIntoIterMutRef(restore_native_list_leaf(field0)?, field1)
        }
        NativeReceiptType::Set(field0) => PlanType::Set(restore_native_list_leaf(field0)?),
        NativeReceiptType::SetRef(field0) => PlanType::SetRef(restore_native_list_leaf(field0)?),
        NativeReceiptType::SetMutRef(field0) => PlanType::SetMutRef(restore_native_list_leaf(field0)?),
        NativeReceiptType::Dict(field0, field1) => {
            PlanType::Dict(restore_native_list_leaf(field0)?, restore_native_list_leaf(field1)?)
        }
        NativeReceiptType::DictRef(field0, field1) => {
            PlanType::DictRef(restore_native_list_leaf(field0)?, restore_native_list_leaf(field1)?)
        }
        NativeReceiptType::DictMutRef(field0, field1) => {
            PlanType::DictMutRef(restore_native_list_leaf(field0)?, restore_native_list_leaf(field1)?)
        }
        NativeReceiptType::RangeValue => PlanType::RangeValue,
        NativeReceiptType::ZipIterator(field0, field1) => PlanType::ZipIterator(
            restore_native_tuple_element(field0)?.into(),
            restore_native_tuple_element(field1)?.into(),
        ),
        NativeReceiptType::ZipIteratorRef(field0, field1) => PlanType::ZipIteratorRef(
            restore_native_tuple_element(field0)?.into(),
            restore_native_tuple_element(field1)?.into(),
        ),
        NativeReceiptType::ZipIteratorMutRef(field0, field1) => PlanType::ZipIteratorMutRef(
            restore_native_tuple_element(field0)?.into(),
            restore_native_tuple_element(field1)?.into(),
        ),
        NativeReceiptType::Generator(field0, field1) => PlanType::Generator(restore_native_list_leaf(field0)?, field1),
        NativeReceiptType::GeneratorMutRef(field0, field1) => {
            PlanType::GeneratorMutRef(restore_native_list_leaf(field0)?, field1)
        }
        NativeReceiptType::GeneratorYield(field0, field1) => {
            PlanType::GeneratorYield(restore_native_list_leaf(field0)?, field1)
        }
        NativeReceiptType::GeneratorYieldRef(field0, field1) => {
            PlanType::GeneratorYieldRef(restore_native_list_leaf(field0)?, field1)
        }
        NativeReceiptType::FunctionPointer(field0) => {
            PlanType::FunctionPointer(field0.into_iter().map(restore_native_type).collect::<Result<_, _>>()?)
        }
        NativeReceiptType::FunctionItem(field0, field1) => PlanType::FunctionItem(
            field0,
            field1.into_iter().map(restore_native_type).collect::<Result<_, _>>()?,
        ),
        NativeReceiptType::Closure(field0) => {
            PlanType::Closure(field0.into_iter().map(restore_native_type).collect::<Result<_, _>>()?)
        }
        NativeReceiptType::NativeClosure(field0, field1, field2) => PlanType::NativeClosure(
            field0.into_iter().map(restore_native_type).collect::<Result<_, _>>()?,
            field1,
            field2,
        ),
        NativeReceiptType::NativeTraitObject(field0, field1, field2) => {
            PlanType::NativeTraitObject(field0, field1, field2)
        }
        NativeReceiptType::SharedCallable(field0) => {
            PlanType::SharedCallable(field0.into_iter().map(restore_native_type).collect::<Result<_, _>>()?)
        }
        NativeReceiptType::ClosureOnce(field0) => {
            PlanType::ClosureOnce(field0.into_iter().map(restore_native_type).collect::<Result<_, _>>()?)
        }
        NativeReceiptType::ClosureRef(field0) => {
            PlanType::ClosureRef(field0.into_iter().map(restore_native_type).collect::<Result<_, _>>()?)
        }
        NativeReceiptType::BorrowingClosure(field0) => {
            PlanType::BorrowingClosure(field0.into_iter().map(restore_native_type).collect::<Result<_, _>>()?)
        }
        NativeReceiptType::BorrowingClosureRef(field0) => {
            PlanType::BorrowingClosureRef(field0.into_iter().map(restore_native_type).collect::<Result<_, _>>()?)
        }
        NativeReceiptType::ExclusiveClosure(field0) => {
            PlanType::ExclusiveClosure(field0.into_iter().map(restore_native_type).collect::<Result<_, _>>()?)
        }
        NativeReceiptType::ExclusiveClosureRef(field0) => {
            PlanType::ExclusiveClosureRef(field0.into_iter().map(restore_native_type).collect::<Result<_, _>>()?)
        }
        NativeReceiptType::CallableArguments(field0) => {
            PlanType::CallableArguments(field0.into_iter().map(restore_native_type).collect::<Result<_, _>>()?)
        }
        NativeReceiptType::Future(field0) => {
            PlanType::Future(field0.into_iter().map(restore_native_type).collect::<Result<_, _>>()?)
        }
        NativeReceiptType::NativeStr => PlanType::NativeStr,
        NativeReceiptType::NativeSlice(field0) => {
            PlanType::NativeSlice(field0.into_iter().map(restore_native_type).collect::<Result<_, _>>()?)
        }
        NativeReceiptType::SliceRef(field0) => {
            PlanType::SliceRef(field0.into_iter().map(restore_native_type).collect::<Result<_, _>>()?)
        }
        NativeReceiptType::SliceMutRef(field0) => {
            PlanType::SliceMutRef(field0.into_iter().map(restore_native_type).collect::<Result<_, _>>()?)
        }
        NativeReceiptType::NativeArray(field0, field1) => PlanType::NativeArray(
            field0.into_iter().map(restore_native_type).collect::<Result<_, _>>()?,
            field1,
        ),
        NativeReceiptType::NativeArrayRef(field0, field1) => PlanType::NativeArrayRef(
            field0.into_iter().map(restore_native_type).collect::<Result<_, _>>()?,
            field1,
        ),
        NativeReceiptType::NativeArrayMutRef(field0, field1) => PlanType::NativeArrayMutRef(
            field0.into_iter().map(restore_native_type).collect::<Result<_, _>>()?,
            field1,
        ),
        NativeReceiptType::CChar => PlanType::CChar,
        NativeReceiptType::RawPointer(field0, field1) => PlanType::RawPointer(
            field0,
            field1.into_iter().map(restore_native_type).collect::<Result<_, _>>()?,
        ),
        NativeReceiptType::Boxed(field0) => {
            PlanType::Boxed(field0.into_iter().map(restore_native_type).collect::<Result<_, _>>()?)
        }
        NativeReceiptType::Trait(field0) => PlanType::Trait(restore_native_record_identity(field0)?.into()),
        NativeReceiptType::HashedIterator(field0) => {
            PlanType::HashedIterator(field0.into_iter().map(restore_native_type).collect::<Result<_, _>>()?)
        }
        NativeReceiptType::LendingClosure(field0) => {
            PlanType::LendingClosure(field0.into_iter().map(restore_native_type).collect::<Result<_, _>>()?)
        }
        NativeReceiptType::LendingClosureRef(field0) => {
            PlanType::LendingClosureRef(field0.into_iter().map(restore_native_type).collect::<Result<_, _>>()?)
        }
        NativeReceiptType::Parameter(field0, field1) => PlanType::Parameter(field0, field1),
        NativeReceiptType::Applied(field0, field1) => PlanType::Applied(
            field0,
            field1.into_iter().map(restore_native_type).collect::<Result<_, _>>()?,
        ),
        NativeReceiptType::BorrowingClosureOnce(field0) => {
            PlanType::BorrowingClosureOnce(field0.into_iter().map(restore_native_type).collect::<Result<_, _>>()?)
        }
        NativeReceiptType::NativeClosureOnce(field0, field1, field2) => PlanType::NativeClosureOnce(
            field0.into_iter().map(restore_native_type).collect::<Result<_, _>>()?,
            field1,
            field2,
        ),
    })
}

/// Borrow each native fact once to capture the complete ListLeaf alternative without parsing a document.
pub fn capture_native_list_leaf(value: &ListLeaf) -> Result<NativeReceiptListLeaf, String> {
    Ok(match value {
        ListLeaf::Int => NativeReceiptListLeaf::Int,
        ListLeaf::Float => NativeReceiptListLeaf::Float,
        ListLeaf::Bool => NativeReceiptListLeaf::Bool,
        ListLeaf::Str => NativeReceiptListLeaf::Str,
        ListLeaf::Tuple(field0) => NativeReceiptListLeaf::Tuple(
            field0
                .iter()
                .map(capture_native_tuple_element)
                .collect::<Result<_, _>>()?,
        ),
        ListLeaf::Model(field0, field1) => NativeReceiptListLeaf::Model(*field0, field1.clone()),
        ListLeaf::Enum(field0, field1) => NativeReceiptListLeaf::Enum(*field0, field1.clone()),
        ListLeaf::U8 => NativeReceiptListLeaf::U8,
        ListLeaf::Unit => NativeReceiptListLeaf::Unit,
        ListLeaf::Decimal => NativeReceiptListLeaf::Decimal,
        ListLeaf::FrozenStr => NativeReceiptListLeaf::FrozenStr,
        ListLeaf::FrozenBytes => NativeReceiptListLeaf::FrozenBytes,
        ListLeaf::FrozenCollection(field0, field1) => NativeReceiptListLeaf::FrozenCollection(
            field0.clone(),
            field1.iter().map(capture_native_type).collect::<Result<_, _>>()?,
        ),
        ListLeaf::FunctionPointer(field0) => {
            NativeReceiptListLeaf::FunctionPointer(field0.iter().map(capture_native_type).collect::<Result<_, _>>()?)
        }
        ListLeaf::TypeToken(field0) => {
            NativeReceiptListLeaf::TypeToken(field0.iter().map(capture_native_type).collect::<Result<_, _>>()?)
        }
        ListLeaf::List(field0, field1) => NativeReceiptListLeaf::List(
            field0.iter().map(capture_native_list_leaf).collect::<Result<_, _>>()?,
            *field1,
        ),
        ListLeaf::Dict(field0) => {
            NativeReceiptListLeaf::Dict(field0.iter().map(capture_native_list_leaf).collect::<Result<_, _>>()?)
        }
        ListLeaf::Set(field0) => {
            NativeReceiptListLeaf::Set(field0.iter().map(capture_native_list_leaf).collect::<Result<_, _>>()?)
        }
        ListLeaf::USize => NativeReceiptListLeaf::USize,
        ListLeaf::Numeric(field0) => NativeReceiptListLeaf::Numeric(capture_native_numeric(field0)?),
        ListLeaf::Reference(field0) => {
            NativeReceiptListLeaf::Reference(field0.iter().map(capture_native_type).collect::<Result<_, _>>()?)
        }
        ListLeaf::Never => NativeReceiptListLeaf::Never,
        ListLeaf::Closure(field0) => {
            NativeReceiptListLeaf::Closure(field0.iter().map(capture_native_type).collect::<Result<_, _>>()?)
        }
        ListLeaf::ExclusiveClosure(field0) => {
            NativeReceiptListLeaf::ExclusiveClosure(field0.iter().map(capture_native_type).collect::<Result<_, _>>()?)
        }
        ListLeaf::Parameter(field0, field1) => NativeReceiptListLeaf::Parameter(*field0, field1.clone()),
        ListLeaf::Applied(field0, field1) => NativeReceiptListLeaf::Applied(
            field0.clone(),
            field1.iter().map(capture_native_type).collect::<Result<_, _>>()?,
        ),
    })
}

/// Consume each stored fact to restore the complete ListLeaf alternative without parsing a document.
pub fn restore_native_list_leaf(value: NativeReceiptListLeaf) -> Result<ListLeaf, String> {
    Ok(match value {
        NativeReceiptListLeaf::Int => ListLeaf::Int,
        NativeReceiptListLeaf::Float => ListLeaf::Float,
        NativeReceiptListLeaf::Bool => ListLeaf::Bool,
        NativeReceiptListLeaf::Str => ListLeaf::Str,
        NativeReceiptListLeaf::Tuple(field0) => ListLeaf::Tuple(
            field0
                .into_iter()
                .map(restore_native_tuple_element)
                .collect::<Result<_, _>>()?,
        ),
        NativeReceiptListLeaf::Model(field0, field1) => ListLeaf::Model(field0, field1),
        NativeReceiptListLeaf::Enum(field0, field1) => ListLeaf::Enum(field0, field1),
        NativeReceiptListLeaf::U8 => ListLeaf::U8,
        NativeReceiptListLeaf::Unit => ListLeaf::Unit,
        NativeReceiptListLeaf::Decimal => ListLeaf::Decimal,
        NativeReceiptListLeaf::FrozenStr => ListLeaf::FrozenStr,
        NativeReceiptListLeaf::FrozenBytes => ListLeaf::FrozenBytes,
        NativeReceiptListLeaf::FrozenCollection(field0, field1) => ListLeaf::FrozenCollection(
            field0,
            field1.into_iter().map(restore_native_type).collect::<Result<_, _>>()?,
        ),
        NativeReceiptListLeaf::FunctionPointer(field0) => {
            ListLeaf::FunctionPointer(field0.into_iter().map(restore_native_type).collect::<Result<_, _>>()?)
        }
        NativeReceiptListLeaf::TypeToken(field0) => {
            ListLeaf::TypeToken(field0.into_iter().map(restore_native_type).collect::<Result<_, _>>()?)
        }
        NativeReceiptListLeaf::List(field0, field1) => ListLeaf::List(
            field0
                .into_iter()
                .map(restore_native_list_leaf)
                .collect::<Result<_, _>>()?,
            field1,
        ),
        NativeReceiptListLeaf::Dict(field0) => ListLeaf::Dict(
            field0
                .into_iter()
                .map(restore_native_list_leaf)
                .collect::<Result<_, _>>()?,
        ),
        NativeReceiptListLeaf::Set(field0) => ListLeaf::Set(
            field0
                .into_iter()
                .map(restore_native_list_leaf)
                .collect::<Result<_, _>>()?,
        ),
        NativeReceiptListLeaf::USize => ListLeaf::USize,
        NativeReceiptListLeaf::Numeric(field0) => ListLeaf::Numeric(restore_native_numeric(field0)?),
        NativeReceiptListLeaf::Reference(field0) => {
            ListLeaf::Reference(field0.into_iter().map(restore_native_type).collect::<Result<_, _>>()?)
        }
        NativeReceiptListLeaf::Never => ListLeaf::Never,
        NativeReceiptListLeaf::Closure(field0) => {
            ListLeaf::Closure(field0.into_iter().map(restore_native_type).collect::<Result<_, _>>()?)
        }
        NativeReceiptListLeaf::ExclusiveClosure(field0) => {
            ListLeaf::ExclusiveClosure(field0.into_iter().map(restore_native_type).collect::<Result<_, _>>()?)
        }
        NativeReceiptListLeaf::Parameter(field0, field1) => ListLeaf::Parameter(field0, field1),
        NativeReceiptListLeaf::Applied(field0, field1) => ListLeaf::Applied(
            field0,
            field1.into_iter().map(restore_native_type).collect::<Result<_, _>>()?,
        ),
    })
}

/// Borrow each native fact once to capture the complete TupleElement alternative without parsing a document.
pub fn capture_native_tuple_element(value: &TupleElement) -> Result<NativeReceiptTupleElement, String> {
    Ok(match value {
        TupleElement::Int => NativeReceiptTupleElement::Int,
        TupleElement::Float => NativeReceiptTupleElement::Float,
        TupleElement::Numeric(field0) => NativeReceiptTupleElement::Numeric(capture_native_numeric(field0)?),
        TupleElement::Bool => NativeReceiptTupleElement::Bool,
        TupleElement::Unit => NativeReceiptTupleElement::Unit,
        TupleElement::String => NativeReceiptTupleElement::String,
        TupleElement::List(field0, field1) => {
            NativeReceiptTupleElement::List(capture_native_list_leaf(field0)?, *field1)
        }
        TupleElement::Dict(field0, field1) => {
            NativeReceiptTupleElement::Dict(capture_native_list_leaf(field0)?, capture_native_list_leaf(field1)?)
        }
        TupleElement::Set(field0) => NativeReceiptTupleElement::Set(capture_native_list_leaf(field0)?),
        TupleElement::Model(field0, field1) => NativeReceiptTupleElement::Model(*field0, field1.clone()),
        TupleElement::Enum(field0, field1) => NativeReceiptTupleElement::Enum(*field0, field1.clone()),
        TupleElement::Tuple(field0) => NativeReceiptTupleElement::Tuple(
            field0
                .iter()
                .map(capture_native_tuple_element)
                .collect::<Result<_, _>>()?,
        ),
        TupleElement::FunctionPointer(field0) => NativeReceiptTupleElement::FunctionPointer(
            field0.iter().map(capture_native_type).collect::<Result<_, _>>()?,
        ),
        TupleElement::Reference(field0, field1) => NativeReceiptTupleElement::Reference(
            *field0,
            field1.iter().map(capture_native_type).collect::<Result<_, _>>()?,
        ),
        TupleElement::ModelRef(field0, field1) => NativeReceiptTupleElement::ModelRef(*field0, field1.clone()),
        TupleElement::ModelMutRef(field0, field1) => NativeReceiptTupleElement::ModelMutRef(*field0, field1.clone()),
        TupleElement::SliceRef(field0) => {
            NativeReceiptTupleElement::SliceRef(field0.iter().map(capture_native_type).collect::<Result<_, _>>()?)
        }
        TupleElement::SliceMutRef(field0) => {
            NativeReceiptTupleElement::SliceMutRef(field0.iter().map(capture_native_type).collect::<Result<_, _>>()?)
        }
        TupleElement::FrozenStr => NativeReceiptTupleElement::FrozenStr,
        TupleElement::StaticText => NativeReceiptTupleElement::StaticText,
        TupleElement::StaticBytes => NativeReceiptTupleElement::StaticBytes,
        TupleElement::FrozenBytes => NativeReceiptTupleElement::FrozenBytes,
        TupleElement::FrozenCollection(field0, field1) => NativeReceiptTupleElement::FrozenCollection(
            field0.clone(),
            field1.iter().map(capture_native_type).collect::<Result<_, _>>()?,
        ),
        TupleElement::Never => NativeReceiptTupleElement::Never,
        TupleElement::Closure(field0) => {
            NativeReceiptTupleElement::Closure(field0.iter().map(capture_native_type).collect::<Result<_, _>>()?)
        }
        TupleElement::ExclusiveClosure(field0) => NativeReceiptTupleElement::ExclusiveClosure(
            field0.iter().map(capture_native_type).collect::<Result<_, _>>()?,
        ),
        TupleElement::Parameter(field0, field1) => NativeReceiptTupleElement::Parameter(*field0, field1.clone()),
        TupleElement::Applied(field0, field1) => NativeReceiptTupleElement::Applied(
            field0.clone(),
            field1.iter().map(capture_native_type).collect::<Result<_, _>>()?,
        ),
    })
}

/// Consume each stored fact to restore the complete TupleElement alternative without parsing a document.
pub fn restore_native_tuple_element(value: NativeReceiptTupleElement) -> Result<TupleElement, String> {
    Ok(match value {
        NativeReceiptTupleElement::Int => TupleElement::Int,
        NativeReceiptTupleElement::Float => TupleElement::Float,
        NativeReceiptTupleElement::Numeric(field0) => TupleElement::Numeric(restore_native_numeric(field0)?),
        NativeReceiptTupleElement::Bool => TupleElement::Bool,
        NativeReceiptTupleElement::Unit => TupleElement::Unit,
        NativeReceiptTupleElement::String => TupleElement::String,
        NativeReceiptTupleElement::List(field0, field1) => {
            TupleElement::List(restore_native_list_leaf(field0)?, field1)
        }
        NativeReceiptTupleElement::Dict(field0, field1) => {
            TupleElement::Dict(restore_native_list_leaf(field0)?, restore_native_list_leaf(field1)?)
        }
        NativeReceiptTupleElement::Set(field0) => TupleElement::Set(restore_native_list_leaf(field0)?),
        NativeReceiptTupleElement::Model(field0, field1) => TupleElement::Model(field0, field1),
        NativeReceiptTupleElement::Enum(field0, field1) => TupleElement::Enum(field0, field1),
        NativeReceiptTupleElement::Tuple(field0) => TupleElement::Tuple(
            field0
                .into_iter()
                .map(restore_native_tuple_element)
                .collect::<Result<_, _>>()?,
        ),
        NativeReceiptTupleElement::FunctionPointer(field0) => {
            TupleElement::FunctionPointer(field0.into_iter().map(restore_native_type).collect::<Result<_, _>>()?)
        }
        NativeReceiptTupleElement::Reference(field0, field1) => TupleElement::Reference(
            field0,
            field1.into_iter().map(restore_native_type).collect::<Result<_, _>>()?,
        ),
        NativeReceiptTupleElement::ModelRef(field0, field1) => TupleElement::ModelRef(field0, field1),
        NativeReceiptTupleElement::ModelMutRef(field0, field1) => TupleElement::ModelMutRef(field0, field1),
        NativeReceiptTupleElement::SliceRef(field0) => {
            TupleElement::SliceRef(field0.into_iter().map(restore_native_type).collect::<Result<_, _>>()?)
        }
        NativeReceiptTupleElement::SliceMutRef(field0) => {
            TupleElement::SliceMutRef(field0.into_iter().map(restore_native_type).collect::<Result<_, _>>()?)
        }
        NativeReceiptTupleElement::FrozenStr => TupleElement::FrozenStr,
        NativeReceiptTupleElement::StaticText => TupleElement::StaticText,
        NativeReceiptTupleElement::StaticBytes => TupleElement::StaticBytes,
        NativeReceiptTupleElement::FrozenBytes => TupleElement::FrozenBytes,
        NativeReceiptTupleElement::FrozenCollection(field0, field1) => TupleElement::FrozenCollection(
            field0,
            field1.into_iter().map(restore_native_type).collect::<Result<_, _>>()?,
        ),
        NativeReceiptTupleElement::Never => TupleElement::Never,
        NativeReceiptTupleElement::Closure(field0) => {
            TupleElement::Closure(field0.into_iter().map(restore_native_type).collect::<Result<_, _>>()?)
        }
        NativeReceiptTupleElement::ExclusiveClosure(field0) => {
            TupleElement::ExclusiveClosure(field0.into_iter().map(restore_native_type).collect::<Result<_, _>>()?)
        }
        NativeReceiptTupleElement::Parameter(field0, field1) => TupleElement::Parameter(field0, field1),
        NativeReceiptTupleElement::Applied(field0, field1) => TupleElement::Applied(
            field0,
            field1.into_iter().map(restore_native_type).collect::<Result<_, _>>()?,
        ),
    })
}

/// Borrow each native fact once to capture the complete SizedNumeric alternative without parsing a document.
pub fn capture_native_numeric(value: &SizedNumeric) -> Result<NativeReceiptNumeric, String> {
    Ok(match value {
        SizedNumeric::I8 => NativeReceiptNumeric::I8,
        SizedNumeric::I16 => NativeReceiptNumeric::I16,
        SizedNumeric::I32 => NativeReceiptNumeric::I32,
        SizedNumeric::I128 => NativeReceiptNumeric::I128,
        SizedNumeric::U8 => NativeReceiptNumeric::U8,
        SizedNumeric::U16 => NativeReceiptNumeric::U16,
        SizedNumeric::U32 => NativeReceiptNumeric::U32,
        SizedNumeric::U64 => NativeReceiptNumeric::U64,
        SizedNumeric::U128 => NativeReceiptNumeric::U128,
        SizedNumeric::F32 => NativeReceiptNumeric::F32,
        SizedNumeric::F64 => NativeReceiptNumeric::F64,
        SizedNumeric::ISize => NativeReceiptNumeric::ISize,
        SizedNumeric::USize => NativeReceiptNumeric::USize,
    })
}

/// Consume each stored fact to restore the complete SizedNumeric alternative without parsing a document.
pub fn restore_native_numeric(value: NativeReceiptNumeric) -> Result<SizedNumeric, String> {
    Ok(match value {
        NativeReceiptNumeric::I8 => SizedNumeric::I8,
        NativeReceiptNumeric::I16 => SizedNumeric::I16,
        NativeReceiptNumeric::I32 => SizedNumeric::I32,
        NativeReceiptNumeric::I128 => SizedNumeric::I128,
        NativeReceiptNumeric::U8 => SizedNumeric::U8,
        NativeReceiptNumeric::U16 => SizedNumeric::U16,
        NativeReceiptNumeric::U32 => SizedNumeric::U32,
        NativeReceiptNumeric::U64 => SizedNumeric::U64,
        NativeReceiptNumeric::U128 => SizedNumeric::U128,
        NativeReceiptNumeric::F32 => SizedNumeric::F32,
        NativeReceiptNumeric::F64 => SizedNumeric::F64,
        NativeReceiptNumeric::ISize => SizedNumeric::ISize,
        NativeReceiptNumeric::USize => SizedNumeric::USize,
    })
}
