//! Builtin derive vocabulary.
//!
//! This registry defines the canonical set of derive names accepted by the compiler via `@derive(...)`. Callers should
//! avoid hard-coding derive strings and instead use [`DeriveId`] for identity.
//!
//! ## Notes
//! - Derives are treated as *language vocabulary* (like keywords/operators) even though they map to Rust traits/derive
//!   macros under the hood.
//! - Matching is **case-sensitive** (Rust trait names are case-sensitive).

use super::registry::{LangItemInfo, RFC, RfcId, Since, Stability};

/// Stable identifier for a builtin derive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeriveId {
    // String representation
    Debug,
    Display,

    // Comparison
    Eq,
    PartialEq,
    Ord,
    PartialOrd,
    Hash,

    // Copying / defaults
    Clone,
    Copy,
    Default,

    // Validation
    Validate,

    // Compiler-checked structural descriptions
    Descriptor,
}

/// Compiler-generated derive name that emits model/class field metadata.
pub const FIELD_INFO_DERIVE_NAME: &str = "FieldInfo";

/// Compiler-generated derive name that emits model/class class-name metadata.
pub const INCAN_CLASS_DERIVE_NAME: &str = "IncanClass";

/// Native trait identities currently queried for ownership capabilities. Clone delegates to the trait registry;
/// Copy is a Rust marker derive rather than a source-level Incan trait.
pub const fn rust_ownership_trait_paths(id: DeriveId) -> &'static [&'static str] {
    match id {
        DeriveId::Clone => super::traits::rust_paths(super::traits::TraitId::Clone),
        DeriveId::Copy => &["core::marker::Copy", "std::marker::Copy"],
        _ => &[],
    }
}

/// The implicit derives of an undecorated model, shared by both native backends.
pub fn plain_model_derives() -> [&'static str; 4] {
    [
        as_str(DeriveId::Debug),
        as_str(DeriveId::Clone),
        FIELD_INFO_DERIVE_NAME,
        INCAN_CLASS_DERIVE_NAME,
    ]
}

/// Metadata for a builtin derive.
pub type DeriveInfo = LangItemInfo<DeriveId>;

/// Registry of all builtin derives accepted by the compiler.
pub const DERIVES: &[DeriveInfo] = &[
    info(
        DeriveId::Debug,
        "Debug",
        "Derive debug formatting.",
        RFC::_000,
        Since(0, 1),
    ),
    info(
        DeriveId::Display,
        "Display",
        "Derive user-facing string formatting.",
        RFC::_000,
        Since(0, 1),
    ),
    info(
        DeriveId::Eq,
        "Eq",
        "Derive equality comparisons.",
        RFC::_000,
        Since(0, 1),
    ),
    info(
        DeriveId::PartialEq,
        "PartialEq",
        "Derive partial equality comparisons.",
        RFC::_000,
        Since(0, 1),
    ),
    info(
        DeriveId::Ord,
        "Ord",
        "Derive ordering comparisons.",
        RFC::_000,
        Since(0, 1),
    ),
    info(
        DeriveId::PartialOrd,
        "PartialOrd",
        "Derive partial ordering comparisons.",
        RFC::_000,
        Since(0, 1),
    ),
    info(
        DeriveId::Hash,
        "Hash",
        "Derive hashing support (for map/set keys).",
        RFC::_000,
        Since(0, 1),
    ),
    info(DeriveId::Clone, "Clone", "Derive deep cloning.", RFC::_000, Since(0, 1)),
    info(
        DeriveId::Copy,
        "Copy",
        "Derive copy semantics for simple value types.",
        RFC::_000,
        Since(0, 1),
    ),
    info(
        DeriveId::Default,
        "Default",
        "Derive a default value constructor.",
        RFC::_000,
        Since(0, 1),
    ),
    info(
        DeriveId::Validate,
        "Validate",
        "Enable validated construction via `TypeName.new(...)` and require a `validate(self) -> Result[Self, E]` method.",
        RFC::_000,
        Since(0, 1),
    ),
    info(
        DeriveId::Descriptor,
        "Descriptor",
        "Opt a model into compiler-checked structural registry descriptors.",
        RFC::_113,
        Since(0, 5),
    ),
];

/// Resolve a spelling to a [`DeriveId`].
///
/// ## Parameters
/// - `name`: Candidate derive name.
///
/// ## Returns
/// - `Some(DeriveId)` if `name` matches a known derive.
/// - `None` otherwise.
pub fn from_str(name: &str) -> Option<DeriveId> {
    DERIVES.iter().find(|d| d.canonical == name).map(|d| d.id)
}

/// Return the canonical spelling for a derive.
pub fn as_str(id: DeriveId) -> &'static str {
    info_for(id).canonical
}

/// Derives that bring other derives with them: `Eq` needs `PartialEq`, `Ord` needs `PartialOrd`, `Eq` and
/// `PartialEq`, and `Display` needs `Debug`, since a derived display form is the value's `Debug` structure (RFC 000).
///
/// Lowering adds the implied derives to a declaration's derive list, applying the rows in this order, and the
/// typechecker reads the same table when it asks whether a declared type implements a derive, so the two never
/// disagree about what `@derive(Ord)` provides.
pub const DERIVE_IMPLICATIONS: &[(DeriveId, &[DeriveId])] = &[
    (DeriveId::Eq, &[DeriveId::PartialEq]),
    (
        DeriveId::Ord,
        &[DeriveId::PartialOrd, DeriveId::Eq, DeriveId::PartialEq],
    ),
    (DeriveId::Display, &[DeriveId::Debug]),
];

/// Return the derives that `id` brings with it, per [`DERIVE_IMPLICATIONS`]; empty for a derive that implies nothing.
#[must_use]
pub fn implied_derives(id: DeriveId) -> &'static [DeriveId] {
    DERIVE_IMPLICATIONS
        .iter()
        .find(|(derive, _)| *derive == id)
        .map(|(_, implied)| *implied)
        .unwrap_or(&[])
}

/// Return the full metadata entry for a derive.
///
/// The lookup is exhaustive over the closed enum, so adding a derive requires updating this match at compile time.
pub fn info_for(id: DeriveId) -> DeriveInfo {
    match id {
        DeriveId::Debug => DERIVES[0],
        DeriveId::Display => DERIVES[1],
        DeriveId::Eq => DERIVES[2],
        DeriveId::PartialEq => DERIVES[3],
        DeriveId::Ord => DERIVES[4],
        DeriveId::PartialOrd => DERIVES[5],
        DeriveId::Hash => DERIVES[6],
        DeriveId::Clone => DERIVES[7],
        DeriveId::Copy => DERIVES[8],
        DeriveId::Default => DERIVES[9],
        DeriveId::Validate => DERIVES[10],
        DeriveId::Descriptor => DERIVES[11],
    }
}

const fn info(
    id: DeriveId,
    canonical: &'static str,
    description: &'static str,
    introduced_in_rfc: RfcId,
    since: Since,
) -> DeriveInfo {
    LangItemInfo {
        id,
        canonical,
        aliases: &[],
        description,
        introduced_in_rfc,
        since,
        stability: Stability::Stable,
        examples: &[],
    }
}

#[cfg(test)]
mod implication_tests {
    use super::{DeriveId, implied_derives};

    #[test]
    fn ord_implies_the_equality_and_partial_ordering_derives_and_display_implies_debug() {
        assert_eq!(
            implied_derives(DeriveId::Ord),
            &[DeriveId::PartialOrd, DeriveId::Eq, DeriveId::PartialEq]
        );
        assert_eq!(implied_derives(DeriveId::Eq), &[DeriveId::PartialEq]);
        assert_eq!(implied_derives(DeriveId::Display), &[DeriveId::Debug]);
        assert!(implied_derives(DeriveId::Hash).is_empty());
    }
}
