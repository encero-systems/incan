//! List layout and iteration admission from canonical checked Body IR.

use incan_mir_plan_native::{ListLeaf, PlanType};
use incan_semantics_core::body_ir::IterProtocol;

use crate::collections::{collection_reference, leaf_type};
use crate::layout_types::collection_leaf;

/// An owned or borrowed list's admitted leaf and nesting depth.
pub fn list_shape(ty: &PlanType) -> Option<(ListLeaf, i64)> {
    match ty {
        PlanType::List(leaf, depth) | PlanType::ListRef(leaf, depth) | PlanType::ListMutRef(leaf, depth) => {
            Some((leaf.clone(), *depth))
        }
        _ => None,
    }
}

/// A proven list layout or the caller's construct-specific refusal.
pub fn require_list_shape(ty: &PlanType, refusal: &str) -> Result<(ListLeaf, i64), String> {
    list_shape(ty).ok_or_else(|| refusal.to_owned())
}

/// The exact immediate element representation without flattening nested lists.
pub fn list_element(leaf: &ListLeaf, depth: i64) -> PlanType {
    if depth > 1 {
        return PlanType::List(leaf.clone(), depth - 1);
    }
    leaf_type(leaf)
}

/// Move an immediate element leaf into its canonical list layout, adding a level to existing lists.
pub fn list_type_for_leaf(element: ListLeaf) -> Result<PlanType, String> {
    if let ListLeaf::List(leaves, depth) = element {
        let [leaf] = <[ListLeaf; 1]>::try_from(leaves)
            .map_err(|_| "invalid Body IR element list without one leaf".to_owned())?;
        return Ok(PlanType::List(leaf, depth + 1));
    }
    Ok(PlanType::List(element, 1))
}

/// Build the canonical owned list of an exact element carrier, the inverse of `list_element`.
pub fn list_type_for_element(element: &PlanType) -> Result<PlanType, String> {
    let list = list_type_for_leaf(collection_leaf(element)?)?;
    if let PlanType::List(leaf, depth) = &list
        && list_element(leaf, *depth) == *element
    {
        return Ok(list);
    }
    Err(format!("unsupported Body IR element without a list layout {element:?}"))
}

/// Whether a plan type is a list held by value or through a shared or mutable reference.
pub fn is_list(ty: &PlanType) -> bool {
    list_shape(ty).is_some()
}

/// Only vectors own contents; references must never enter the drop ledger.
pub fn is_owned_list(ty: &PlanType) -> bool {
    matches!(ty, PlanType::List(..))
}

/// Whether an iteration polls a builtin collection or range directly, without a user-defined `__next__` dispatch.
pub fn is_builtin_iteration(protocol: &IterProtocol) -> bool {
    matches!(protocol, IterProtocol::Builtin)
}

/// Map supported collection parameters and iterable storage to caller-owned references.
pub fn list_parameter_type(ty: &PlanType, mutable: bool) -> PlanType {
    if let PlanType::Generator(leaf, depth) = ty {
        if mutable {
            return PlanType::GeneratorMutRef(leaf.clone(), *depth);
        }
        return ty.clone();
    }
    match list_shape(ty) {
        Some((leaf, depth)) => {
            if mutable {
                PlanType::ListMutRef(leaf, depth)
            } else {
                PlanType::ListRef(leaf, depth)
            }
        }
        None => collection_reference(ty, mutable),
    }
}

/// A source parameter's frame storage: inferred int, float and bool keep their by-value contract, while other
/// caller-visible mutable bindings lend their exact scalar, tuple, nominal, callable or collection storage. The
/// interop boundary selects foreign owned inputs independently before reaching this rule.
pub fn parameter_storage_type(ty: &PlanType, mutable: bool) -> PlanType {
    if is_exclusive_borrow(ty) {
        return ty.clone();
    }
    if mutable {
        match ty {
            PlanType::String => return PlanType::StringMutRef,
            PlanType::Model(owner, name) => return PlanType::ModelMutRef(*owner, name.clone()),
            PlanType::Enum(owner, name) => return PlanType::EnumMutRef(*owner, name.clone()),
            PlanType::Tuple(elements) => return PlanType::TupleMutRef(elements.clone()),
            PlanType::Closure(_)
            | PlanType::ExclusiveClosure(_)
            | PlanType::FunctionPointer(_)
            | PlanType::FrozenStr
            | PlanType::FrozenBytes
            | PlanType::FrozenCollection(..)
            | PlanType::Decimal
            | PlanType::TypeToken(_)
            | PlanType::Unit => return PlanType::ScalarMutRef(vec![ty.clone()]),
            value if crate::numerics::numeric_carrier(value) && !matches!(value, PlanType::Int | PlanType::Float) => {
                return PlanType::ScalarMutRef(vec![ty.clone()]);
            }
            _ => {}
        }
    }
    list_parameter_type(ty, mutable)
}

/// The exclusive reference that changes a value of this type where it lives.
pub fn exclusive_reference(ty: &PlanType) -> Option<PlanType> {
    if matches!(ty, PlanType::Generator(..)) {
        return None;
    }
    let exclusive = parameter_storage_type(ty, true);
    if exclusive == *ty || exclusive == list_parameter_type(ty, false) {
        return None;
    }
    Some(exclusive)
}

/// Whether a plan type is a mutable reference to a list, set or dictionary.
pub fn is_mutable_list_reference(ty: &PlanType) -> bool {
    matches!(
        ty,
        PlanType::SetMutRef(_) | PlanType::DictMutRef(..) | PlanType::ListMutRef(..)
    )
}

/// Whether a value is the exclusive borrow a `mut` parameter receives, which moves rather than copies.
pub fn is_exclusive_borrow(ty: &PlanType) -> bool {
    if is_mutable_list_reference(ty) {
        return true;
    }
    matches!(
        ty,
        PlanType::GeneratorMutRef(..)
            | PlanType::StringMutRef
            | PlanType::ModelMutRef(..)
            | PlanType::EnumMutRef(..)
            | PlanType::TupleMutRef(_)
            | PlanType::NativeArrayMutRef(..)
            | PlanType::ScalarMutRef(_)
    )
}
