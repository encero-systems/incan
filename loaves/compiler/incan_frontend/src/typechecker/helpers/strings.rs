//! String-related helpers for the typechecker (predicates, method returns).
use crate::symbols::ResolvedType;

use super::{list_ty, stringlike_type_id};
use incan_lang::lang::surface::string_methods::{self, StringMethodId};
use incan_lang::lang::types::stringlike::StringLikeId;

/// Check whether a resolved type should be treated as string-like.
///
/// This returns `true` for:
/// - `str` (runtime string)
/// - `FrozenStr` (const-eval / frozen string)
/// - shared native `&String` and `&str` views, without changing their checked storage
pub fn is_str_like(ty: &ResolvedType) -> bool {
    matches!(ty, ResolvedType::Str | ResolvedType::FrozenStr)
        || matches!(ty, ResolvedType::Named(name) if stringlike_type_id(name.as_str()) == Some(StringLikeId::FrozenStr))
        || matches!(ty, ResolvedType::Ref(inner)
            if matches!(inner.as_ref(), ResolvedType::Str)
                || matches!(inner.as_ref(), ResolvedType::RustPath(path) if path == "str"))
}

/// Check whether a resolved type is `FrozenStr`.
pub fn is_frozen_str(ty: &ResolvedType) -> bool {
    matches!(ty, ResolvedType::FrozenStr)
        || matches!(ty, ResolvedType::Named(name) if stringlike_type_id(name.as_str()) == Some(StringLikeId::FrozenStr))
}

/// Construct the resolved type `FrozenStr`.
pub fn frozen_str_ty() -> ResolvedType {
    ResolvedType::FrozenStr
}

/// Check whether a resolved type is `FrozenBytes`.
pub fn is_frozen_bytes(ty: &ResolvedType) -> bool {
    matches!(ty, ResolvedType::FrozenBytes)
        || matches!(ty, ResolvedType::Named(name) if stringlike_type_id(name.as_str()) == Some(StringLikeId::FrozenBytes))
}

/// Check whether a resolved type should be treated as bytes, the byte counterpart of [`is_str_like`].
///
/// This returns `true` for `bytes`, for `FrozenBytes` in either resolved spelling, and for a shared view of `bytes`,
/// so `+` accepts exactly the owned and frozen combinations that it accepts for text.
pub fn is_bytes_like(ty: &ResolvedType) -> bool {
    matches!(ty, ResolvedType::Bytes)
        || is_frozen_bytes(ty)
        || matches!(ty, ResolvedType::Ref(inner) if matches!(inner.as_ref(), ResolvedType::Bytes))
}

/// Construct the resolved type `FrozenBytes`.
pub fn frozen_bytes_ty() -> ResolvedType {
    ResolvedType::FrozenBytes
}

/// Return one canonical string-method identity and its resolved result type, if the receiver admits it.
///
/// Returning the identity beside the type lets a later compiler stage retain the typechecker's selected operation
/// without resolving the source spelling a second time.
pub fn string_method_identity_and_return(method: &str, include_len: bool) -> Option<(StringMethodId, ResolvedType)> {
    let id = string_methods::from_str(method)?;
    let result = string_method_return_for_id(id, include_len)?;
    Some((id, result))
}

/// Return one canonical method identity for a runtime `str` receiver.
///
/// Runtime strings admit the shared Unicode-scalar `len` operation, but not the separate `is_empty` surface that
/// `FrozenStr` currently exposes. Keeping this distinction explicit avoids broadening one method while selecting
/// the other for direct execution.
pub fn runtime_string_method_identity_and_return(method: &str) -> Option<(StringMethodId, ResolvedType)> {
    let id = string_methods::from_str(method)?;
    let result = if id == StringMethodId::Len {
        ResolvedType::Int
    } else {
        string_method_return_for_id(id, false)?
    };
    Some((id, result))
}

/// Return the resolved type associated with one already-resolved string-method identity.
fn string_method_return_for_id(id: StringMethodId, include_len: bool) -> Option<ResolvedType> {
    match id {
        StringMethodId::Upper
        | StringMethodId::Lower
        | StringMethodId::Strip
        | StringMethodId::Replace
        | StringMethodId::Join
        | StringMethodId::ToString => Some(ResolvedType::Str),
        StringMethodId::SplitWhitespace | StringMethodId::Split => Some(list_ty(ResolvedType::Str)),
        StringMethodId::Contains | StringMethodId::StartsWith | StringMethodId::EndsWith => Some(ResolvedType::Bool),
        StringMethodId::Encode => Some(ResolvedType::Bytes),
        StringMethodId::Len if include_len => Some(ResolvedType::Int),
        StringMethodId::IsEmpty if include_len => Some(ResolvedType::Bool),
        _ => None,
    }
}
