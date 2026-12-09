//! Canonical fixed-arity callable trait vocabulary.
//!
//! `std.traits.callable` owns the source contracts. This registry lets semantic checking and backend lowering agree on
//! which generic bound describes a closure-compatible callable without scattering trait-name or arity checks.

/// Stable identifier for a source callable trait.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CallableTraitId {
    /// The callable capability over one ordinary function type.
    Callable,
    Callable0,
    Callable1,
    Callable2,
}

/// Canonical metadata for one fixed-arity callable trait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallableTraitInfo {
    /// Stable identifier for the callable trait.
    pub id: CallableTraitId,
    /// Canonical source declaration name.
    pub name: &'static str,
    /// Number of input parameters before the final return-type argument.
    pub arity: Option<usize>,
}

/// The source declaration shared by all packages.
pub const NAME: &str = "Callable";

const CALLABLE_TRAITS: &[CallableTraitInfo] = &[
    CallableTraitInfo {
        id: CallableTraitId::Callable0,
        name: "Callable0",
        arity: Some(0),
    },
    CallableTraitInfo {
        id: CallableTraitId::Callable1,
        name: "Callable1",
        arity: Some(1),
    },
    CallableTraitInfo {
        id: CallableTraitId::Callable2,
        name: "Callable2",
        arity: Some(2),
    },
    CallableTraitInfo {
        id: CallableTraitId::Callable,
        name: NAME,
        arity: None,
    },
];

/// Canonical method set implemented by every fixed-arity callable trait.
pub const METHOD_NAMES: &[&str] = &["__call__"];

/// Canonical module path that owns the fixed-arity callable traits.
pub const MODULE_PATH: &[&str] = &["std", "traits", "callable"];

/// Resolve a canonical source spelling to its callable trait identifier.
pub fn from_str(name: &str) -> Option<CallableTraitId> {
    CALLABLE_TRAITS
        .iter()
        .find(|info| info.name == name)
        .map(|info| info.id)
}

/// Return the canonical metadata for a callable trait.
pub fn info_for(id: CallableTraitId) -> &'static CallableTraitInfo {
    match id {
        CallableTraitId::Callable0 => &CALLABLE_TRAITS[0],
        CallableTraitId::Callable1 => &CALLABLE_TRAITS[1],
        CallableTraitId::Callable2 => &CALLABLE_TRAITS[2],
        CallableTraitId::Callable => &CALLABLE_TRAITS[3],
    }
}

/// Return the callable trait that takes exactly `arity` input parameters, when the vocabulary has one.
///
/// The RFC 041 `Fn`-family capability markers name a parameter list and nothing else; this is how lowering finds
/// the nominal trait carrying that arity (#1716). An arity the vocabulary does not cover answers `None`; the
/// checker refuses such a marker before lowering sees it, see [`max_arity`].
#[must_use]
pub fn for_arity(arity: usize) -> Option<CallableTraitId> {
    CALLABLE_TRAITS
        .iter()
        .find(|info| info.arity == Some(arity))
        .map(|info| info.id)
}

/// Return the largest parameter count the callable vocabulary spells.
///
/// An `Fn`-family capability marker with more type arguments than this has no nominal trait to lower to, so the
/// checker refuses it at its declaration with this number in the message (#1716).
#[must_use]
pub fn max_arity() -> usize {
    CALLABLE_TRAITS.iter().filter_map(|info| info.arity).max().unwrap_or(0)
}

/// Return the generated-provider module that owns the callable traits, relative to the compiler's stdlib namespace.
///
/// `std.traits.callable` is compiled below the `__incan_std` mount, so native code reaches the traits at
/// `crate::__incan_std::traits::callable::CallableN`; this is the `traits::callable` part of that path.
#[must_use]
pub fn generated_module() -> String {
    MODULE_PATH[1..].join("::")
}

/// Return whether a segmented source module path is `std.traits.callable`.
pub fn module_path_matches(module_path: &[String]) -> bool {
    module_path.len() == MODULE_PATH.len()
        && module_path
            .iter()
            .map(String::as_str)
            .zip(MODULE_PATH.iter().copied())
            .all(|(actual, expected)| actual == expected)
}

#[cfg(test)]
mod tests {
    use super::{CallableTraitId, METHOD_NAMES, for_arity, from_str, generated_module, info_for, max_arity};

    #[test]
    fn registry_preserves_callable_arity() {
        assert_eq!(info_for(CallableTraitId::Callable0).arity, Some(0));
        assert_eq!(info_for(CallableTraitId::Callable1).arity, Some(1));
        assert_eq!(info_for(CallableTraitId::Callable2).arity, Some(2));
        assert_eq!(from_str("Callable1"), Some(CallableTraitId::Callable1));
        assert_eq!(from_str("Callable3"), None);
        assert_eq!(METHOD_NAMES, ["__call__"]);
    }

    #[test]
    fn arity_lookup_mirrors_the_registry() {
        assert_eq!(for_arity(0), Some(CallableTraitId::Callable0));
        assert_eq!(for_arity(1), Some(CallableTraitId::Callable1));
        assert_eq!(for_arity(2), Some(CallableTraitId::Callable2));
        assert_eq!(for_arity(3), None);
        assert_eq!(max_arity(), 2);
        assert_eq!(for_arity(max_arity() + 1), None);
        assert_eq!(generated_module(), "traits::callable");
    }
}
