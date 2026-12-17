//! Physical names derived from admitted source trait identities and native adoption layouts.

use crate::plan::GenericLayoutType;
use crate::types::PlanType;

const OBJECT_PREFIX: &str = "__incan_trait_object_";
const STORAGE_PREFIX: &str = "__incan_stored_trait_";

/// Name the Rust trait that describes the dynamic slots of one Incan trait.
pub fn object_name(trait_key: &str) -> String {
    format!("{OBJECT_PREFIX}{trait_key}")
}

/// Name the native layout alias independently of the object trait's Rust item.
pub fn carrier_name(trait_key: &str) -> String {
    format!("{STORAGE_PREFIX}{trait_key}")
}

/// Test whether an external call belongs to the stored trait adapter's native namespace.
pub fn is_object_call(path: &str) -> bool {
    path.strip_prefix("crate::")
        .is_some_and(|item| item.starts_with(OBJECT_PREFIX))
}

/// Whether a native applied layout refers to a compiler-owned stored-trait alias.
pub fn is_carrier(path: &str) -> bool {
    path.strip_prefix("crate::")
        .is_some_and(|item| item.starts_with(STORAGE_PREFIX))
}

/// Read the object symbol of a physical stored-trait carrier retained by the plan.
pub fn carrier_object(path: &str) -> Option<String> {
    path.strip_prefix("crate::")?
        .strip_prefix(STORAGE_PREFIX)
        .map(object_name)
}

/// Name the owned boxed representation associated with an emitted dynamic trait.
pub fn storage_name(object: &str) -> Option<String> {
    object
        .strip_prefix(OBJECT_PREFIX)
        .map(|key| format!("{STORAGE_PREFIX}{key}"))
}

/// Resolve the exact owner name used by the native declaration rather than a local numeric plan position.
fn owner_name(owner: &PlanType) -> Option<&str> {
    match owner {
        PlanType::Model(_, name) | PlanType::Enum(_, name) | PlanType::Applied(name, _) => Some(name),
        _ => None,
    }
}

/// Name the typed constructor for one concrete adoption.
pub fn constructor_name(object: &str, owner: &GenericLayoutType) -> Option<String> {
    let GenericLayoutType::Concrete(owner) = owner else {
        return None;
    };
    let mut name = format!("{object}_box_");
    for byte in owner_name(owner)?.bytes() {
        use std::fmt::Write as _;
        write!(name, "{byte:02x}").ok()?;
    }
    Some(name)
}

/// Name the function that forwards an owned storage slot's method call through its vtable.
pub fn dispatch_name(object: &str, slot: &str) -> String {
    format!("{object}_call_{slot}")
}
