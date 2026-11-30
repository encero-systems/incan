//! FrozenSet method surface vocabulary.

use crate::lang::registry::{LangItemInfo, RFC, RfcId, Since, Stability, same_spelling};

/// Stable identifier for a frozen set method.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum FrozenSetMethodId {
    Len,
    IsEmpty,
    Contains,
}

pub type FrozenSetMethodInfo = LangItemInfo<FrozenSetMethodId>;

/// Registry of all frozen set methods.
pub const FROZEN_SET_METHODS: &[FrozenSetMethodInfo] = &[
    info(
        FrozenSetMethodId::Len,
        "len",
        &[],
        "Return the number of elements.",
        RFC::_009,
        Since(0, 1),
    ),
    info(
        FrozenSetMethodId::IsEmpty,
        "is_empty",
        &[],
        "Return true if the set is empty.",
        RFC::_009,
        Since(0, 1),
    ),
    info(
        FrozenSetMethodId::Contains,
        "contains",
        &[],
        "Return true if the set contains a value.",
        RFC::_009,
        Since(0, 1),
    ),
];

/// Resolve a frozen set method spelling to its stable id.
pub fn from_str(name: &str) -> Option<FrozenSetMethodId> {
    super::from_str_impl(FROZEN_SET_METHODS, name)
}

/// Return the canonical spelling for a frozen set method.
pub fn as_str(id: FrozenSetMethodId) -> &'static str {
    info_for(id).canonical
}

/// Return the full metadata entry for a frozen set method.
///
/// The match is exhaustive over the closed enum and each arm reads its entry at a constant position that the
/// compiler checks against the length of [`FROZEN_SET_METHODS`], so the lookup cannot miss. The check after this
/// function proves at compile time that every entry is the one its own id reads.
pub const fn info_for(id: FrozenSetMethodId) -> &'static FrozenSetMethodInfo {
    match id {
        FrozenSetMethodId::Len => const { &FROZEN_SET_METHODS[0] },
        FrozenSetMethodId::IsEmpty => const { &FROZEN_SET_METHODS[1] },
        FrozenSetMethodId::Contains => const { &FROZEN_SET_METHODS[2] },
    }
}

/// Every entry of [`FROZEN_SET_METHODS`] is the one [`info_for`] returns for its id, so no arm reads another method's
/// entry.
const _: () = {
    let mut index = 0;
    while index < FROZEN_SET_METHODS.len() {
        let entry = &FROZEN_SET_METHODS[index];
        assert!(
            same_spelling(info_for(entry.id).canonical, entry.canonical),
            "a frozen set method lookup arm reads another method's entry"
        );
        index += 1;
    }
};

/// Build one stable frozen set method registry entry, with no examples.
const fn info(
    id: FrozenSetMethodId,
    canonical: &'static str,
    aliases: &'static [&'static str],
    description: &'static str,
    introduced_in_rfc: RfcId,
    since: Since,
) -> FrozenSetMethodInfo {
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
