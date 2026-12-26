//! Set method surface vocabulary.

use crate::lang::registry::{LangItemInfo, RFC, RfcId, Since, Stability, same_spelling};

/// Stable identifier for a set method.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum SetMethodId {
    Add,
    Contains,
    /// Remove all elements from the receiver in place.
    Clear,
}

pub type SetMethodInfo = LangItemInfo<SetMethodId>;

/// Registry of all set methods.
pub const SET_METHODS: &[SetMethodInfo] = &[
    info(
        SetMethodId::Add,
        "add",
        &[],
        "Add a value to the set, and return `true` when it was not there before.",
        RFC::_009,
        Since(0, 1),
    ),
    info(
        SetMethodId::Contains,
        "contains",
        &[],
        "Return true if the set contains a value.",
        RFC::_009,
        Since(0, 1),
    ),
    info(
        SetMethodId::Clear,
        super::CLEAR,
        &[],
        "Remove all elements from the set in place.",
        RFC::_129,
        Since(0, 6),
    ),
];

/// Resolve a set method spelling to its stable id.
pub fn from_str(name: &str) -> Option<SetMethodId> {
    super::from_str_impl(SET_METHODS, name)
}

/// Return the canonical spelling for a set method.
pub fn as_str(id: SetMethodId) -> &'static str {
    info_for(id).canonical
}

/// Return the full metadata entry for a set method.
///
/// The match is exhaustive over the closed enum and each arm reads its entry at a constant position that the
/// compiler checks against the length of [`SET_METHODS`], so the lookup cannot miss. The check after this function
/// proves at compile time that every entry is the one its own id reads.
pub const fn info_for(id: SetMethodId) -> &'static SetMethodInfo {
    match id {
        SetMethodId::Add => const { &SET_METHODS[0] },
        SetMethodId::Contains => const { &SET_METHODS[1] },
        SetMethodId::Clear => const { &SET_METHODS[2] },
    }
}

/// Every entry of [`SET_METHODS`] is the one [`info_for`] returns for its id, so no arm reads another method's entry.
const _: () = {
    let mut index = 0;
    while index < SET_METHODS.len() {
        let entry = &SET_METHODS[index];
        assert!(
            same_spelling(info_for(entry.id).canonical, entry.canonical),
            "a set method lookup arm reads another method's entry"
        );
        index += 1;
    }
};

/// Whether calling the method changes the set it is called on: `add` and `clear` change it, while `contains` only reads
/// it.
///
/// The checker reads this one fact wherever it asks whether a call changes its receiver. The match is exhaustive,
/// so a new method states its effect.
pub const fn changes_receiver(id: SetMethodId) -> bool {
    match id {
        SetMethodId::Add | SetMethodId::Clear => true,
        SetMethodId::Contains => false,
    }
}

/// Build one stable set method registry entry, with no examples.
const fn info(
    id: SetMethodId,
    canonical: &'static str,
    aliases: &'static [&'static str],
    description: &'static str,
    introduced_in_rfc: RfcId,
    since: Since,
) -> SetMethodInfo {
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
