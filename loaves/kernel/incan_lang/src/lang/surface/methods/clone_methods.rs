//! Compiler-owned Clone method surface vocabulary.

use super::LangItemInfo;
use crate::lang::registry::{RFC, Since, Stability, same_spelling};

/// Stable identifier for the compiler-owned Clone trait method.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum CloneMethodId {
    /// Clone one value through its selected compiler-owned Clone contract.
    Clone,
}

/// Metadata for one compiler-owned Clone method.
pub type CloneMethodInfo = LangItemInfo<CloneMethodId>;

/// Registry of compiler-owned Clone methods.
pub const CLONE_METHODS: &[CloneMethodInfo] = &[LangItemInfo {
    id: CloneMethodId::Clone,
    canonical: "clone",
    aliases: &[],
    description: "Clone one value through its compiler-owned Clone contract.",
    introduced_in_rfc: RFC::_000,
    since: Since(0, 1),
    stability: Stability::Stable,
    examples: &[],
}];

/// Resolve a Clone method spelling to its stable identity.
pub fn from_str(name: &str) -> Option<CloneMethodId> {
    super::from_str_impl(CLONE_METHODS, name)
}

/// Return the canonical spelling for a Clone method.
pub fn as_str(id: CloneMethodId) -> &'static str {
    info_for(id).canonical
}

/// Return the full metadata entry for a Clone method.
///
/// The match is exhaustive over the closed enum and each arm reads its entry at a constant position that the
/// compiler checks against the length of [`CLONE_METHODS`], so the lookup cannot miss. The check after this function
/// proves at compile time that every entry is the one its own id reads.
pub const fn info_for(id: CloneMethodId) -> &'static CloneMethodInfo {
    match id {
        CloneMethodId::Clone => const { &CLONE_METHODS[0] },
    }
}

/// Every entry of [`CLONE_METHODS`] is the one [`info_for`] returns for its id, so no arm reads another method's entry.
const _: () = {
    let mut index = 0;
    while index < CLONE_METHODS.len() {
        let entry = &CLONE_METHODS[index];
        assert!(
            same_spelling(info_for(entry.id).canonical, entry.canonical),
            "a Clone method lookup arm reads another method's entry"
        );
        index += 1;
    }
};
