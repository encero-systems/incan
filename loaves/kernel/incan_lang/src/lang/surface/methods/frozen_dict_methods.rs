//! FrozenDict method surface vocabulary.

use crate::lang::registry::{LangItemInfo, RFC, RfcId, Since, Stability, same_spelling};

/// Stable identifier for a frozen dict method.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum FrozenDictMethodId {
    Len,
    IsEmpty,
    ContainsKey,
}

pub type FrozenDictMethodInfo = LangItemInfo<FrozenDictMethodId>;

/// Registry of all frozen dict methods.
pub const FROZEN_DICT_METHODS: &[FrozenDictMethodInfo] = &[
    info(
        FrozenDictMethodId::Len,
        "len",
        &[],
        "Return the number of entries.",
        RFC::_009,
        Since(0, 1),
    ),
    info(
        FrozenDictMethodId::IsEmpty,
        "is_empty",
        &[],
        "Return true if the dict is empty.",
        RFC::_009,
        Since(0, 1),
    ),
    info(
        FrozenDictMethodId::ContainsKey,
        "contains_key",
        &[],
        "Return true if the dict contains a key.",
        RFC::_009,
        Since(0, 1),
    ),
];

/// Resolve a frozen dict method spelling to its stable id.
pub fn from_str(name: &str) -> Option<FrozenDictMethodId> {
    super::from_str_impl(FROZEN_DICT_METHODS, name)
}

/// Return the canonical spelling for a frozen dict method.
pub fn as_str(id: FrozenDictMethodId) -> &'static str {
    info_for(id).canonical
}

/// Return the full metadata entry for a frozen dict method.
///
/// The match is exhaustive over the closed enum and each arm reads its entry at a constant position that the
/// compiler checks against the length of [`FROZEN_DICT_METHODS`], so the lookup cannot miss. The check after this
/// function proves at compile time that every entry is the one its own id reads.
pub const fn info_for(id: FrozenDictMethodId) -> &'static FrozenDictMethodInfo {
    match id {
        FrozenDictMethodId::Len => const { &FROZEN_DICT_METHODS[0] },
        FrozenDictMethodId::IsEmpty => const { &FROZEN_DICT_METHODS[1] },
        FrozenDictMethodId::ContainsKey => const { &FROZEN_DICT_METHODS[2] },
    }
}

/// Every entry of [`FROZEN_DICT_METHODS`] is the one [`info_for`] returns for its id, so no arm reads another method's
/// entry.
const _: () = {
    let mut index = 0;
    while index < FROZEN_DICT_METHODS.len() {
        let entry = &FROZEN_DICT_METHODS[index];
        assert!(
            same_spelling(info_for(entry.id).canonical, entry.canonical),
            "a frozen dict method lookup arm reads another method's entry"
        );
        index += 1;
    }
};

/// Build one stable frozen dict method registry entry, with no examples.
const fn info(
    id: FrozenDictMethodId,
    canonical: &'static str,
    aliases: &'static [&'static str],
    description: &'static str,
    introduced_in_rfc: RfcId,
    since: Since,
) -> FrozenDictMethodInfo {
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
