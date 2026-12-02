//! Decorator vocabulary registry.
//!
//! This module centralizes recognized decorator spellings so downstream code doesn't need stringly-typed comparisons.
//!
//! ## Namespaces
//!
//! Decorators are organized into namespaces separated by `.`:
//!
//! - `rust.*` — Rust interop decorators (`@rust.derive` and future compiler-owned forms)
//! - `std.*` — Standard library decorators
//! - `c.*` — C ABI binding decorators
//! - Top-level — `@derive`, `@requires`
//!
//! Known namespace prefixes are registered in [`DECORATOR_NAMESPACES`] so that the validator can distinguish "unknown
//! decorator in the `rust` namespace" from "completely unknown decorator".
use crate::lang::registry::{LangItemInfo, RFC, RfcId, Since, Stability, same_spelling};

/// Stable identifier for supported decorators.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DecoratorId {
    Derive,
    RustDerive,
    Marker,
    CBinding,
    NoImplicitCoercion,
    StaticMethod,
    ClassMethod,
    Requires,
    Describe,
    ProviderOperation,
    MadePrivate,
}

// ---- Decorator namespace constants ----

/// The `rust` decorator namespace — covers all `@rust.*` decorators.
///
/// Current member: `@rust.derive`. Future compiler-owned Rust decorators also live here.
pub const RUST_NAMESPACE: &str = "rust";

/// The `std` decorator namespace — covers all `@std.*` decorators.
pub const STD_NAMESPACE: &str = "std";

/// The `c` decorator namespace — checked C ABI binding declarations.
pub const C_NAMESPACE: &str = "c";

/// Known decorator namespace prefixes.
///
/// The validator uses this list to give targeted errors when a user writes e.g. `@rust.blah` instead of "unknown
/// decorator `rust.blah`", it says "unknown decorator `blah` in namespace `rust`".
///
/// Each entry is a top-level namespace root; nested namespaces like `std.web` are handled by matching `std`.
pub const DECORATOR_NAMESPACES: &[&str] = &[RUST_NAMESPACE, STD_NAMESPACE, C_NAMESPACE];

/// Check whether a leading segment is a known decorator namespace prefix.
pub fn is_known_decorator_namespace(prefix: &str) -> bool {
    DECORATOR_NAMESPACES.contains(&prefix)
}

/// Return all known decorators under a given namespace prefix.
///
/// For example, `decorators_in_namespace("rust")` returns `["rust.derive"]`.
pub fn decorators_in_namespace(prefix: &str) -> Vec<&'static str> {
    let prefix_dot = format!("{}.", prefix);
    DECORATORS
        .iter()
        .filter(|d| d.canonical.starts_with(&prefix_dot))
        .map(|d| d.canonical)
        .collect()
}

/// Metadata entry for a decorator.
pub type DecoratorInfo = LangItemInfo<DecoratorId>;

/// Registry of supported decorators.
pub const DECORATORS: &[DecoratorInfo] = &[
    info(
        DecoratorId::Derive,
        "derive",
        &[],
        "Derive common trait implementations.",
        RFC::_000,
        Since(0, 1),
    ),
    info(
        DecoratorId::RustDerive,
        "rust.derive",
        &[],
        "Declare a Rust derive path required by a derivable Incan trait.",
        RFC::_024,
        Since(0, 3),
    ),
    info(
        DecoratorId::Marker,
        "marker",
        &[],
        "Declare checked runner semantics for a std.testing marker.",
        RFC::_171,
        Since(0, 6),
    ),
    info(
        DecoratorId::CBinding,
        "c.binding",
        &["std.interop.c.binding"],
        "Declare a checked C ABI binding class.",
        RFC::_116,
        Since(0, 5),
    ),
    info(
        DecoratorId::NoImplicitCoercion,
        "no_implicit_coercion",
        &[],
        "Disable RFC 017 implicit newtype coercion for this type.",
        RFC::_017,
        Since(0, 3),
    ),
    info(
        DecoratorId::StaticMethod,
        "staticmethod",
        &[],
        "Mark a method as static (no self receiver).",
        RFC::_000,
        Since(0, 1),
    ),
    info(
        DecoratorId::ClassMethod,
        "classmethod",
        &[],
        "Mark a method as a class method (no implicit self receiver).",
        RFC::_000,
        Since(0, 2),
    ),
    info(
        DecoratorId::Requires,
        "requires",
        &[],
        "Declare required fields for trait default methods.",
        RFC::_000,
        Since(0, 1),
    ),
    info(
        DecoratorId::Describe,
        "std.registry.describe",
        &[],
        "Attach a compiler-checked typed registry descriptor to a declaration.",
        RFC::_113,
        Since(0, 5),
    ),
    info(
        DecoratorId::ProviderOperation,
        "provider_operation",
        &[],
        "Attach one checked RFC 104 capability requirement to a provider function.",
        RFC::_104,
        Since(0, 6),
    ),
    info(
        DecoratorId::MadePrivate,
        "made_private",
        &[],
        "Describe the supported replacement for a declaration that used to be public.",
        RFC::_150,
        Since(0, 6),
    ),
];

/// Resolve a decorator path to its stable id.
pub fn from_str(name: &str) -> Option<DecoratorId> {
    if let Some(info) = DECORATORS.iter().find(|d| d.canonical == name) {
        return Some(info.id);
    }
    DECORATORS
        .iter()
        .find(|d| {
            let aliases: &[&str] = d.aliases;
            aliases.contains(&name)
        })
        .map(|d| d.id)
}

/// Resolve a decorator path segments to its stable id.
pub fn from_segments(segments: &[String]) -> Option<DecoratorId> {
    let path = segments.join(".");
    from_str(path.as_str())
}

/// Return the canonical spelling for a decorator.
pub fn as_str(id: DecoratorId) -> &'static str {
    info_for(id).canonical
}

/// Return the metadata entry for a decorator.
///
/// The match is exhaustive over the closed enum and each arm reads its entry at a constant position that the
/// compiler checks against the length of [`DECORATORS`], so the lookup cannot miss. The check after this function
/// proves at compile time that every entry is the one its own id reads.
pub const fn info_for(id: DecoratorId) -> &'static DecoratorInfo {
    match id {
        DecoratorId::Derive => const { &DECORATORS[0] },
        DecoratorId::RustDerive => const { &DECORATORS[1] },
        DecoratorId::Marker => const { &DECORATORS[2] },
        DecoratorId::CBinding => const { &DECORATORS[3] },
        DecoratorId::NoImplicitCoercion => const { &DECORATORS[4] },
        DecoratorId::StaticMethod => const { &DECORATORS[5] },
        DecoratorId::ClassMethod => const { &DECORATORS[6] },
        DecoratorId::Requires => const { &DECORATORS[7] },
        DecoratorId::Describe => const { &DECORATORS[8] },
        DecoratorId::ProviderOperation => const { &DECORATORS[9] },
        DecoratorId::MadePrivate => const { &DECORATORS[10] },
    }
}

/// Every entry of [`DECORATORS`] is the one [`info_for`] returns for its id, so no arm reads another decorator's entry.
const _: () = {
    let mut index = 0;
    while index < DECORATORS.len() {
        let entry = &DECORATORS[index];
        assert!(
            same_spelling(info_for(entry.id).canonical, entry.canonical),
            "a decorator lookup arm reads another decorator's entry"
        );
        index += 1;
    }
};

const fn info(
    id: DecoratorId,
    canonical: &'static str,
    aliases: &'static [&'static str],
    description: &'static str,
    introduced_in_rfc: RfcId,
    since: Since,
) -> DecoratorInfo {
    LangItemInfo {
        id,
        canonical,
        aliases,
        description,
        introduced_in_rfc,
        since,
        stability: Stability::Stable,
        examples: &[],
    }
}
