//! Exhaustive checked semantic type adapters; record identities retain their exact package, file and span facts.
//!
//! Recursive sequence arities remain representable here, as in CheckedType; the owning checked-type admission
//! applies its ordinary semantic validation where required. These adapters do not convert a type into a spelling.

use crate::record_types::{
    CheckedCallableParam, CheckedCallableParamKind, CheckedInputAccess, CheckedNumericType, CheckedPrimitiveType,
    CheckedRuntimeBuiltin, CheckedType,
};

/// Borrow complete CheckedNumericType facts into their declared model without a serialized type spelling.
pub fn capture_native_checked_numeric_type(
    value: &CheckedNumericType,
) -> Result<internal_models::NativeCheckedNumericType, String> {
    Ok(match value {
        CheckedNumericType::I8 => internal_models::NativeCheckedNumericType::I8,
        CheckedNumericType::I16 => internal_models::NativeCheckedNumericType::I16,
        CheckedNumericType::I32 => internal_models::NativeCheckedNumericType::I32,
        CheckedNumericType::I64 => internal_models::NativeCheckedNumericType::I64,
        CheckedNumericType::I128 => internal_models::NativeCheckedNumericType::I128,
        CheckedNumericType::U8 => internal_models::NativeCheckedNumericType::U8,
        CheckedNumericType::U16 => internal_models::NativeCheckedNumericType::U16,
        CheckedNumericType::U32 => internal_models::NativeCheckedNumericType::U32,
        CheckedNumericType::U64 => internal_models::NativeCheckedNumericType::U64,
        CheckedNumericType::U128 => internal_models::NativeCheckedNumericType::U128,
        CheckedNumericType::F32 => internal_models::NativeCheckedNumericType::F32,
        CheckedNumericType::F64 => internal_models::NativeCheckedNumericType::F64,
        CheckedNumericType::ISize => internal_models::NativeCheckedNumericType::ISize,
        CheckedNumericType::USize => internal_models::NativeCheckedNumericType::USize,
        CheckedNumericType::Bool => internal_models::NativeCheckedNumericType::Bool,
    })
}

/// Move admitted CheckedNumericType fields into the native declaration vocabulary without parsing another record.
pub fn restore_native_checked_numeric_type(
    value: internal_models::NativeCheckedNumericType,
) -> Result<CheckedNumericType, String> {
    Ok(match value {
        internal_models::NativeCheckedNumericType::I8 => CheckedNumericType::I8,
        internal_models::NativeCheckedNumericType::I16 => CheckedNumericType::I16,
        internal_models::NativeCheckedNumericType::I32 => CheckedNumericType::I32,
        internal_models::NativeCheckedNumericType::I64 => CheckedNumericType::I64,
        internal_models::NativeCheckedNumericType::I128 => CheckedNumericType::I128,
        internal_models::NativeCheckedNumericType::U8 => CheckedNumericType::U8,
        internal_models::NativeCheckedNumericType::U16 => CheckedNumericType::U16,
        internal_models::NativeCheckedNumericType::U32 => CheckedNumericType::U32,
        internal_models::NativeCheckedNumericType::U64 => CheckedNumericType::U64,
        internal_models::NativeCheckedNumericType::U128 => CheckedNumericType::U128,
        internal_models::NativeCheckedNumericType::F32 => CheckedNumericType::F32,
        internal_models::NativeCheckedNumericType::F64 => CheckedNumericType::F64,
        internal_models::NativeCheckedNumericType::ISize => CheckedNumericType::ISize,
        internal_models::NativeCheckedNumericType::USize => CheckedNumericType::USize,
        internal_models::NativeCheckedNumericType::Bool => CheckedNumericType::Bool,
    })
}

/// Borrow complete CheckedPrimitiveType facts into their declared model without a serialized type spelling.
pub fn capture_native_checked_primitive_type(
    value: &CheckedPrimitiveType,
) -> Result<internal_models::NativeCheckedPrimitiveType, String> {
    Ok(match value {
        CheckedPrimitiveType::Int => internal_models::NativeCheckedPrimitiveType::Int,
        CheckedPrimitiveType::Float => internal_models::NativeCheckedPrimitiveType::Float,
        CheckedPrimitiveType::Numeric(field0) => {
            internal_models::NativeCheckedPrimitiveType::Numeric(capture_native_checked_numeric_type(field0)?)
        }
        CheckedPrimitiveType::Bool => internal_models::NativeCheckedPrimitiveType::Bool,
        CheckedPrimitiveType::Str => internal_models::NativeCheckedPrimitiveType::Str,
        CheckedPrimitiveType::Bytes => internal_models::NativeCheckedPrimitiveType::Bytes,
        CheckedPrimitiveType::FrozenStr => internal_models::NativeCheckedPrimitiveType::FrozenStr,
        CheckedPrimitiveType::FrozenBytes => internal_models::NativeCheckedPrimitiveType::FrozenBytes,
        CheckedPrimitiveType::Unit => internal_models::NativeCheckedPrimitiveType::Unit,
    })
}

/// Move admitted CheckedPrimitiveType fields into the native declaration vocabulary without parsing another record.
pub fn restore_native_checked_primitive_type(
    value: internal_models::NativeCheckedPrimitiveType,
) -> Result<CheckedPrimitiveType, String> {
    Ok(match value {
        internal_models::NativeCheckedPrimitiveType::Int => CheckedPrimitiveType::Int,
        internal_models::NativeCheckedPrimitiveType::Float => CheckedPrimitiveType::Float,
        internal_models::NativeCheckedPrimitiveType::Numeric(field0) => {
            CheckedPrimitiveType::Numeric(restore_native_checked_numeric_type(field0)?)
        }
        internal_models::NativeCheckedPrimitiveType::Bool => CheckedPrimitiveType::Bool,
        internal_models::NativeCheckedPrimitiveType::Str => CheckedPrimitiveType::Str,
        internal_models::NativeCheckedPrimitiveType::Bytes => CheckedPrimitiveType::Bytes,
        internal_models::NativeCheckedPrimitiveType::FrozenStr => CheckedPrimitiveType::FrozenStr,
        internal_models::NativeCheckedPrimitiveType::FrozenBytes => CheckedPrimitiveType::FrozenBytes,
        internal_models::NativeCheckedPrimitiveType::Unit => CheckedPrimitiveType::Unit,
    })
}

/// Borrow complete CheckedInputAccess facts into their declared model without a serialized type spelling.
pub fn capture_native_checked_input_access(
    value: &CheckedInputAccess,
) -> Result<internal_models::NativeCheckedInputAccess, String> {
    Ok(match value {
        CheckedInputAccess::Inferred => internal_models::NativeCheckedInputAccess::Inferred,
        CheckedInputAccess::Shared => internal_models::NativeCheckedInputAccess::Shared,
        CheckedInputAccess::Exclusive => internal_models::NativeCheckedInputAccess::Exclusive,
        CheckedInputAccess::Owned => internal_models::NativeCheckedInputAccess::Owned,
        CheckedInputAccess::InferredShared => internal_models::NativeCheckedInputAccess::InferredShared,
    })
}

/// Move admitted CheckedInputAccess fields into the native declaration vocabulary without parsing another record.
pub fn restore_native_checked_input_access(
    value: internal_models::NativeCheckedInputAccess,
) -> Result<CheckedInputAccess, String> {
    Ok(match value {
        internal_models::NativeCheckedInputAccess::Inferred => CheckedInputAccess::Inferred,
        internal_models::NativeCheckedInputAccess::Shared => CheckedInputAccess::Shared,
        internal_models::NativeCheckedInputAccess::Exclusive => CheckedInputAccess::Exclusive,
        internal_models::NativeCheckedInputAccess::Owned => CheckedInputAccess::Owned,
        internal_models::NativeCheckedInputAccess::InferredShared => CheckedInputAccess::InferredShared,
    })
}

/// Borrow complete CheckedCallableParamKind facts into their declared model without a serialized type spelling.
pub fn capture_native_checked_callable_param_kind(
    value: &CheckedCallableParamKind,
) -> Result<internal_models::NativeCheckedCallableParamKind, String> {
    Ok(match value {
        CheckedCallableParamKind::Normal => internal_models::NativeCheckedCallableParamKind::Normal,
        CheckedCallableParamKind::RestPositional => internal_models::NativeCheckedCallableParamKind::RestPositional,
        CheckedCallableParamKind::RestKeyword => internal_models::NativeCheckedCallableParamKind::RestKeyword,
    })
}

/// Move admitted CheckedCallableParamKind fields into the native declaration vocabulary without parsing another record.
pub fn restore_native_checked_callable_param_kind(
    value: internal_models::NativeCheckedCallableParamKind,
) -> Result<CheckedCallableParamKind, String> {
    Ok(match value {
        internal_models::NativeCheckedCallableParamKind::Normal => CheckedCallableParamKind::Normal,
        internal_models::NativeCheckedCallableParamKind::RestPositional => CheckedCallableParamKind::RestPositional,
        internal_models::NativeCheckedCallableParamKind::RestKeyword => CheckedCallableParamKind::RestKeyword,
    })
}

/// Borrow complete CheckedRuntimeBuiltin facts into their declared model without a serialized type spelling.
pub fn capture_native_checked_runtime_builtin(
    value: &CheckedRuntimeBuiltin,
) -> Result<internal_models::NativeCheckedRuntimeBuiltin, String> {
    Ok(match value {
        CheckedRuntimeBuiltin::ValidationError => internal_models::NativeCheckedRuntimeBuiltin::ValidationError,
    })
}

/// Move admitted CheckedRuntimeBuiltin fields into the native declaration vocabulary without parsing another record.
pub fn restore_native_checked_runtime_builtin(
    value: internal_models::NativeCheckedRuntimeBuiltin,
) -> Result<CheckedRuntimeBuiltin, String> {
    Ok(match value {
        internal_models::NativeCheckedRuntimeBuiltin::ValidationError => CheckedRuntimeBuiltin::ValidationError,
    })
}

/// Borrow complete CheckedCallableParam facts into their declared model without a serialized type spelling.
pub fn capture_native_checked_callable_param(
    value: &CheckedCallableParam,
) -> Result<internal_models::NativeCheckedCallableParam, String> {
    let CheckedCallableParam {
        name,
        ty,
        kind,
        has_default,
        is_partial_preset,
        is_mut,
        native_owned,
        input_access,
    } = value;
    Ok(internal_models::NativeCheckedCallableParam {
        name: name.clone(),
        ty: capture_native_checked_type(ty)?,
        kind: capture_native_checked_callable_param_kind(kind)?,
        has_default: *has_default,
        is_partial_preset: *is_partial_preset,
        is_mut: *is_mut,
        native_owned: *native_owned,
        input_access: capture_native_checked_input_access(input_access)?,
    })
}

/// Move admitted CheckedCallableParam fields into the native declaration vocabulary without parsing another record.
pub fn restore_native_checked_callable_param(
    value: internal_models::NativeCheckedCallableParam,
) -> Result<CheckedCallableParam, String> {
    Ok(CheckedCallableParam {
        name: value.name,
        ty: restore_native_checked_type(value.ty)?,
        kind: restore_native_checked_callable_param_kind(value.kind)?,
        has_default: value.has_default,
        is_partial_preset: value.is_partial_preset,
        is_mut: value.is_mut,
        native_owned: value.native_owned,
        input_access: restore_native_checked_input_access(value.input_access)?,
    })
}

/// Borrow complete CheckedType facts into their declared model without a serialized type spelling.
pub fn capture_native_checked_type(value: &CheckedType) -> Result<internal_models::NativeCheckedType, String> {
    Ok(match value {
        CheckedType::Never => internal_models::NativeCheckedType::Never,
        CheckedType::Primitive(field0) => {
            internal_models::NativeCheckedType::Primitive(capture_native_checked_primitive_type(field0)?)
        }
        CheckedType::Named(field0) => internal_models::NativeCheckedType::Named(field0.clone()),
        CheckedType::Generic(field0, field1) => internal_models::NativeCheckedType::Generic(
            field0.clone(),
            field1
                .iter()
                .map(capture_native_checked_type)
                .collect::<Result<_, String>>()?,
        ),
        CheckedType::Decimal(field0, field1) => internal_models::NativeCheckedType::Decimal(*field0, *field1),
        CheckedType::Function(field0, field1) => internal_models::NativeCheckedType::Function(
            field0
                .iter()
                .map(capture_native_checked_callable_param)
                .collect::<Result<_, String>>()?,
            field1
                .iter()
                .map(capture_native_checked_type)
                .collect::<Result<_, String>>()?,
        ),
        CheckedType::TypeToken(field0) => internal_models::NativeCheckedType::TypeToken(
            field0
                .iter()
                .map(capture_native_checked_type)
                .collect::<Result<_, String>>()?,
        ),
        CheckedType::Tuple(field0) => internal_models::NativeCheckedType::Tuple(
            field0
                .iter()
                .map(capture_native_checked_type)
                .collect::<Result<_, String>>()?,
        ),
        CheckedType::TypeVar(field0) => internal_models::NativeCheckedType::TypeVar(field0.clone()),
        CheckedType::SelfType => internal_models::NativeCheckedType::SelfType,
        CheckedType::Ref(field0) => internal_models::NativeCheckedType::Ref(
            field0
                .iter()
                .map(capture_native_checked_type)
                .collect::<Result<_, String>>()?,
        ),
        CheckedType::RefMut(field0) => internal_models::NativeCheckedType::RefMut(
            field0
                .iter()
                .map(capture_native_checked_type)
                .collect::<Result<_, String>>()?,
        ),
        CheckedType::RustInteropPath(field0) => internal_models::NativeCheckedType::RustInteropPath(field0.clone()),
        CheckedType::NativeBuiltin(field0) => {
            internal_models::NativeCheckedType::NativeBuiltin(capture_native_checked_runtime_builtin(field0)?)
        }
        CheckedType::Unsupported(field0) => internal_models::NativeCheckedType::Unsupported(field0.clone()),
        CheckedType::Infer => internal_models::NativeCheckedType::Infer,
        CheckedType::Unknown => internal_models::NativeCheckedType::Unknown,
        CheckedType::NativeArray(field0, field1) => internal_models::NativeCheckedType::NativeArray(
            field0
                .iter()
                .map(capture_native_checked_type)
                .collect::<Result<_, String>>()?,
            *field1,
        ),
        CheckedType::NativeTraitObject(field0, field1, field2) => {
            internal_models::NativeCheckedType::NativeTraitObject(field0.clone(), *field1, *field2)
        }
        CheckedType::NativePointer(field0, field1) => internal_models::NativeCheckedType::NativePointer(
            *field0,
            field1
                .iter()
                .map(capture_native_checked_type)
                .collect::<Result<_, String>>()?,
        ),
        CheckedType::NativeCChar => internal_models::NativeCheckedType::NativeCChar,
        CheckedType::Trait(field0) => internal_models::NativeCheckedType::Trait(
            crate::native_checked_identity::capture_native_record_identity(field0)?,
        ),
    })
}

/// Move admitted CheckedType fields into the native declaration vocabulary without parsing another record.
pub fn restore_native_checked_type(value: internal_models::NativeCheckedType) -> Result<CheckedType, String> {
    Ok(match value {
        internal_models::NativeCheckedType::Never => CheckedType::Never,
        internal_models::NativeCheckedType::Primitive(field0) => {
            CheckedType::Primitive(restore_native_checked_primitive_type(field0)?)
        }
        internal_models::NativeCheckedType::Named(field0) => CheckedType::Named(field0),
        internal_models::NativeCheckedType::Generic(field0, field1) => CheckedType::Generic(
            field0,
            field1
                .into_iter()
                .map(restore_native_checked_type)
                .collect::<Result<_, String>>()?,
        ),
        internal_models::NativeCheckedType::Decimal(field0, field1) => CheckedType::Decimal(field0, field1),
        internal_models::NativeCheckedType::Function(field0, field1) => CheckedType::Function(
            field0
                .into_iter()
                .map(restore_native_checked_callable_param)
                .collect::<Result<_, String>>()?,
            field1
                .into_iter()
                .map(restore_native_checked_type)
                .collect::<Result<_, String>>()?,
        ),
        internal_models::NativeCheckedType::TypeToken(field0) => CheckedType::TypeToken(
            field0
                .into_iter()
                .map(restore_native_checked_type)
                .collect::<Result<_, String>>()?,
        ),
        internal_models::NativeCheckedType::Tuple(field0) => CheckedType::Tuple(
            field0
                .into_iter()
                .map(restore_native_checked_type)
                .collect::<Result<_, String>>()?,
        ),
        internal_models::NativeCheckedType::TypeVar(field0) => CheckedType::TypeVar(field0),
        internal_models::NativeCheckedType::SelfType => CheckedType::SelfType,
        internal_models::NativeCheckedType::Ref(field0) => CheckedType::Ref(
            field0
                .into_iter()
                .map(restore_native_checked_type)
                .collect::<Result<_, String>>()?,
        ),
        internal_models::NativeCheckedType::RefMut(field0) => CheckedType::RefMut(
            field0
                .into_iter()
                .map(restore_native_checked_type)
                .collect::<Result<_, String>>()?,
        ),
        internal_models::NativeCheckedType::RustInteropPath(field0) => CheckedType::RustInteropPath(field0),
        internal_models::NativeCheckedType::NativeBuiltin(field0) => {
            CheckedType::NativeBuiltin(restore_native_checked_runtime_builtin(field0)?)
        }
        internal_models::NativeCheckedType::Unsupported(field0) => CheckedType::Unsupported(field0),
        internal_models::NativeCheckedType::Infer => CheckedType::Infer,
        internal_models::NativeCheckedType::Unknown => CheckedType::Unknown,
        internal_models::NativeCheckedType::NativeArray(field0, field1) => CheckedType::NativeArray(
            field0
                .into_iter()
                .map(restore_native_checked_type)
                .collect::<Result<_, String>>()?,
            field1,
        ),
        internal_models::NativeCheckedType::NativeTraitObject(field0, field1, field2) => {
            CheckedType::NativeTraitObject(field0, field1, field2)
        }
        internal_models::NativeCheckedType::NativePointer(field0, field1) => CheckedType::NativePointer(
            field0,
            field1
                .into_iter()
                .map(restore_native_checked_type)
                .collect::<Result<_, String>>()?,
        ),
        internal_models::NativeCheckedType::NativeCChar => CheckedType::NativeCChar,
        internal_models::NativeCheckedType::Trait(field0) => {
            CheckedType::Trait(crate::native_checked_identity::restore_native_record_identity(field0)?)
        }
    })
}
