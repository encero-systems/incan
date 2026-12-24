//! Rust-lowered capability bound registry (RFC 041).

/// Compiler-recognized Rust capability bounds writable in Incan `with` clauses.
pub const RUST_CAPABILITY_BOUNDS: &[&str] = &[
    "Send",
    "Sync",
    "Static",
    "Fn",
    "FnMut",
    "FnOnce",
    "RuntimeFuture",
    "RuntimeFnOnce",
    "RuntimeRaceCallback",
];

/// The standard module whose trait declarations are the capability bounds `CAPABILITY_TRAIT_BOUNDS` (RFC 168).
///
/// `from std.rust import Send` names the same declaration as `from std.primitives.async import Send`: one capability
/// with one definition, whichever path imports it.
pub const CAPABILITY_TRAIT_MODULE: &[&str] = &["std", "primitives", "async"];

/// The capability bounds `CAPABILITY_TRAIT_MODULE` declares as traits.
pub const CAPABILITY_TRAIT_BOUNDS: &[&str] = &["Send", "Sync", "Static", "Fn", "FnMut", "FnOnce"];

/// The capability markers that describe a callable: `Fn[Args...]`, `FnMut[Args...]` and `FnOnce[Args...]`.
///
/// Their type arguments are the callable's parameter list; the return type is whatever the value passed at the call
/// site returns. Rust spells this requirement in its parenthesized form (`Fn(A) -> R`).
pub const RUST_CALLABLE_CAPABILITY_BOUNDS: &[&str] = &["Fn", "FnMut", "FnOnce"];

/// Receiver access that a callable marker permits at each invocation.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum CallableReceiver {
    /// The callable can be invoked repeatedly through shared access.
    Shared,
    /// The callable may mutate its receiver and can be invoked repeatedly.
    Mutable,
    /// The callable must be relinquished at invocation.
    Consuming,
}

/// Read the receiver contract of a source callable marker.
#[must_use]
pub fn callable_receiver(marker: &str) -> Option<CallableReceiver> {
    match marker {
        "Fn" => Some(CallableReceiver::Shared),
        "FnMut" => Some(CallableReceiver::Mutable),
        "FnOnce" => Some(CallableReceiver::Consuming),
        _ => None,
    }
}

impl CallableReceiver {
    /// Return the internal bound key without adding a source spelling for inferred receiver access.
    pub fn requirement(self) -> &'static str {
        match self {
            Self::Shared => "<callable-shared>",
            Self::Mutable => "<callable-mutable>",
            Self::Consuming => "<callable-consuming>",
        }
    }

    /// Read an access-only bound retained from a checked generic body.
    pub fn from_requirement(requirement: &str) -> Option<Self> {
        [Self::Shared, Self::Mutable, Self::Consuming]
            .into_iter()
            .find(|receiver| receiver.requirement() == requirement)
    }
}

/// The capability markers that require a future: a value the async runtime polls to completion.
///
/// `RuntimeFuture[T]` is satisfied by what an `async def` call returns (`work()`), by a task handle, and by any other
/// awaitable value. A function value is none of those, whatever it returns: `spawn(work)` passes the function where
/// the task belongs. The typechecker refuses a function value against these bounds instead of admitting it as it
/// admits every other type at a capability marker (#1772).
pub const RUST_FUTURE_CAPABILITY_BOUNDS: &[&str] = &["RuntimeFuture"];

/// Return `true` when `name` is a Rust-lowered capability marker.
#[must_use]
pub fn is_rust_capability_bound(name: &str) -> bool {
    RUST_CAPABILITY_BOUNDS.contains(&name)
}

/// Return the module that declares the capability bound `name` as a trait, when the standard library declares it.
#[must_use]
pub fn capability_trait_module(name: &str) -> Option<&'static [&'static str]> {
    CAPABILITY_TRAIT_BOUNDS
        .contains(&name)
        .then_some(CAPABILITY_TRAIT_MODULE)
}

/// Return `true` when `name` is a capability marker that requires a future (`RuntimeFuture`).
#[must_use]
pub fn is_rust_future_capability_bound(name: &str) -> bool {
    RUST_FUTURE_CAPABILITY_BOUNDS.contains(&name)
}

/// Return `true` when `name` is one of the callable capability markers (`Fn`, `FnMut`, `FnOnce`).
#[must_use]
pub fn is_rust_callable_capability_bound(name: &str) -> bool {
    RUST_CALLABLE_CAPABILITY_BOUNDS.contains(&name)
}

/// The auto traits a native callback's storage contract carries.
const RUST_AUTO_TRAITS: &[&str] = &["Send", "Sync"];

/// Return the callable trait (`Fn`, `FnMut` or `FnOnce`) a Rust trait path names.
///
/// Only the standard `std::ops` and `core::ops` paths qualify: a crate's own trait that is also called `Fn` is an
/// ordinary trait, not a callable bound.
#[must_use]
pub fn rust_callable_trait(path: &str) -> Option<&'static str> {
    let name = path
        .strip_prefix("std::ops::")
        .or_else(|| path.strip_prefix("core::ops::"))?;
    RUST_CALLABLE_CAPABILITY_BOUNDS
        .iter()
        .copied()
        .find(|marker| *marker == name)
}

/// Return the auto trait (`Send` or `Sync`) a Rust trait path names.
///
/// Only the standard `std::marker` and `core::marker` paths qualify: a crate's own `Send` is an ordinary trait.
#[must_use]
pub fn rust_auto_trait(path: &str) -> Option<&'static str> {
    let name = path
        .strip_prefix("std::marker::")
        .or_else(|| path.strip_prefix("core::marker::"))?;
    RUST_AUTO_TRAITS.iter().copied().find(|marker| *marker == name)
}

/// Rust's compiler-provided layout obligations, paired with their standard ABI names.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RustSizeTrait {
    /// The carrier has a compile-time size.
    Sized,
    /// The carrier is sized or has metadata that describes its dynamically sized storage.
    MetaSized,
    /// The carrier can be named as a pointee, including extern types without layout metadata.
    PointeeSized,
}

impl RustSizeTrait {
    /// The defining Rust path used when a layout requirement recurses into its constituent.
    pub fn path(self) -> &'static str {
        match self {
            Self::Sized => "core::marker::Sized",
            Self::MetaSized => "core::marker::MetaSized",
            Self::PointeeSized => "core::marker::PointeeSized",
        }
    }
}

/// Return the compiler-owned size obligation named by a standard Rust trait path.
pub fn rust_size_trait(path: &str) -> Option<RustSizeTrait> {
    let name = path
        .strip_prefix("core::marker::")
        .or_else(|| path.strip_prefix("std::marker::"))?;
    match name {
        "Sized" => Some(RustSizeTrait::Sized),
        "MetaSized" => Some(RustSizeTrait::MetaSized),
        "PointeeSized" => Some(RustSizeTrait::PointeeSized),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        RUST_CALLABLE_CAPABILITY_BOUNDS, RUST_FUTURE_CAPABILITY_BOUNDS, is_rust_callable_capability_bound,
        is_rust_capability_bound, is_rust_future_capability_bound, rust_auto_trait, rust_callable_trait,
    };

    #[test]
    fn callable_markers_are_capability_bounds() {
        for name in RUST_CALLABLE_CAPABILITY_BOUNDS {
            assert!(is_rust_capability_bound(name), "{name} must stay a capability marker");
            assert!(is_rust_callable_capability_bound(name));
        }
        assert!(!is_rust_callable_capability_bound("Send"));
        assert!(!is_rust_callable_capability_bound("RuntimeFnOnce"));
    }

    #[test]
    fn only_standard_paths_name_callable_and_auto_traits() {
        assert_eq!(rust_callable_trait("std::ops::FnMut"), Some("FnMut"));
        assert_eq!(rust_callable_trait("core::ops::Fn"), Some("Fn"));
        assert_eq!(rust_callable_trait("my_crate::Fn"), None);
        assert_eq!(rust_auto_trait("std::marker::Send"), Some("Send"));
        assert_eq!(rust_auto_trait("core::marker::Sync"), Some("Sync"));
        assert_eq!(rust_auto_trait("my_crate::marker::Send"), None);
    }

    #[test]
    fn declared_capability_traits_are_capability_bounds() {
        for name in super::CAPABILITY_TRAIT_BOUNDS {
            assert!(is_rust_capability_bound(name), "{name} must stay a capability marker");
            assert_eq!(
                super::capability_trait_module(name),
                Some(super::CAPABILITY_TRAIT_MODULE)
            );
        }
        assert_eq!(super::capability_trait_module("RuntimeFuture"), None);
    }

    #[test]
    fn future_markers_are_capability_bounds() {
        for name in RUST_FUTURE_CAPABILITY_BOUNDS {
            assert!(is_rust_capability_bound(name), "{name} must stay a capability marker");
            assert!(is_rust_future_capability_bound(name));
        }
        assert!(!is_rust_future_capability_bound("RuntimeFnOnce"));
        assert!(!is_rust_future_capability_bound("Send"));
    }
}
