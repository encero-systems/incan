//! FrozenList method surface vocabulary.

use crate::lang::registry::{LangItemInfo, RFC, RfcId, Since, Stability, same_spelling};

/// Stable identifier for a frozen list method.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum FrozenListMethodId {
    Len,
    IsEmpty,
}

pub type FrozenListMethodInfo = LangItemInfo<FrozenListMethodId>;

/// Registry of all frozen list methods.
pub const FROZEN_LIST_METHODS: &[FrozenListMethodInfo] = &[
    info(
        FrozenListMethodId::Len,
        "len",
        &[],
        "Return the number of elements.",
        RFC::_009,
        Since(0, 1),
    ),
    info(
        FrozenListMethodId::IsEmpty,
        "is_empty",
        &[],
        "Return true if the list is empty.",
        RFC::_009,
        Since(0, 1),
    ),
];

/// Resolve a frozen list method spelling to its stable id.
pub fn from_str(name: &str) -> Option<FrozenListMethodId> {
    super::from_str_impl(FROZEN_LIST_METHODS, name)
}

/// Return the canonical spelling for a frozen list method.
pub fn as_str(id: FrozenListMethodId) -> &'static str {
    info_for(id).canonical
}

/// Return the full metadata entry for a frozen list method.
///
/// The match is exhaustive over the closed enum and each arm reads its entry at a constant position that the
/// compiler checks against the length of [`FROZEN_LIST_METHODS`], so the lookup cannot miss. The check after this
/// function proves at compile time that every entry is the one its own id reads.
pub const fn info_for(id: FrozenListMethodId) -> &'static FrozenListMethodInfo {
    match id {
        FrozenListMethodId::Len => const { &FROZEN_LIST_METHODS[0] },
        FrozenListMethodId::IsEmpty => const { &FROZEN_LIST_METHODS[1] },
    }
}

/// Every entry of [`FROZEN_LIST_METHODS`] is the one [`info_for`] returns for its id, so no arm reads another method's
/// entry.
const _: () = {
    let mut index = 0;
    while index < FROZEN_LIST_METHODS.len() {
        let entry = &FROZEN_LIST_METHODS[index];
        assert!(
            same_spelling(info_for(entry.id).canonical, entry.canonical),
            "a frozen list method lookup arm reads another method's entry"
        );
        index += 1;
    }
};

/// Build one stable frozen list method registry entry, with no examples.
const fn info(
    id: FrozenListMethodId,
    canonical: &'static str,
    aliases: &'static [&'static str],
    description: &'static str,
    introduced_in_rfc: RfcId,
    since: Since,
) -> FrozenListMethodInfo {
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
