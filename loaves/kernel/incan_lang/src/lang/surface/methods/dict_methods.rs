//! Dict method surface vocabulary.

use crate::lang::registry::{LangItemInfo, RFC, RfcId, Since, Stability, same_spelling};

/// Stable identifier for a dict method.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum DictMethodId {
    Keys,
    Values,
    Get,
    Insert,
    /// `d.contains_key(key)` answers membership like `FrozenDict.contains_key` (#1668).
    ContainsKey,
    /// Remove all elements from the receiver in place.
    Clear,
    /// `d.pop(key)` removes the entry and returns its value as an `Option`; `d.pop(key, default)` returns the value or
    /// `default`. The stored value moves out.
    Pop,
    /// `d.setdefault(key, default)` inserts `default` when the key is absent and returns a writable view of the stored
    /// value. The default is evaluated before the call.
    SetDefault,
    /// `d.items()` gives every entry as a key and value pair; a loop that names both reads each entry where it is
    /// stored, and writes the stored value when its body changes the value.
    Items,
}

pub type DictMethodInfo = LangItemInfo<DictMethodId>;

/// Registry of all dict methods.
pub const DICT_METHODS: &[DictMethodInfo] = &[
    info(
        DictMethodId::Keys,
        "keys",
        &[],
        "Return an iterable/list of keys.",
        RFC::_009,
        Since(0, 1),
    ),
    info(
        DictMethodId::Values,
        "values",
        &[],
        "Return an iterable/list of values.",
        RFC::_009,
        Since(0, 1),
    ),
    info(
        DictMethodId::Get,
        "get",
        &[],
        "`get(key)` returns `Some(value)` when the key is present and `None` otherwise; `get(key, default)` returns the value, or `default` when the key is absent. A kept lookup holds its own copy of the stored value, and one whose value type cannot be copied is refused with `INCAN-T0118`; see [Kept and in-place dict lookups](#kept-and-in-place-dict-lookups).",
        RFC::_009,
        Since(0, 1),
    ),
    info(
        DictMethodId::Insert,
        "insert",
        &[],
        "Insert or overwrite a key/value pair.",
        RFC::_009,
        Since(0, 1),
    ),
    info(
        DictMethodId::ContainsKey,
        "contains_key",
        &[],
        "Return true if the dict contains a key.",
        RFC::_009,
        Since(0, 6),
    ),
    info(
        DictMethodId::Clear,
        super::CLEAR,
        &[],
        "Remove all elements from the dict in place.",
        RFC::_129,
        Since(0, 6),
    ),
    info(
        DictMethodId::Pop,
        "pop",
        &[],
        "`pop(key)` removes the entry for `key` and returns `Some(value)`, or `None` when the key is absent; `pop(key, default)` returns the removed value, or `default` when the key is absent. The stored value moves out of the dict; nothing is copied.",
        RFC::_009,
        Since(0, 6),
    ),
    info(
        DictMethodId::SetDefault,
        "setdefault",
        &[],
        "`setdefault(key, default)` inserts `default` for `key` when the key is absent, and returns the value stored for `key`. The result is a writable view of the stored value: `counts.setdefault(word, []).append(line)` changes the list in the dict. The default is evaluated before the call, whether or not it is inserted, and the key is copied only when it is inserted. While the view lives it is the only access to the dict; another access to the dict in that time is refused with `INCAN-T0126`. Bound to a new local, the result stays that view while the local lives: after `mut count = counts.setdefault(word, 0)`, `count += 1` changes the stored count.",
        RFC::_009,
        Since(0, 6),
    ),
    info(
        DictMethodId::Items,
        "items",
        &[],
        "Return the key and value of every entry as pairs, in the dict's iteration order, as `keys()` and `values()` give them. A `for key, value in table.items():` loop reads each entry where it is stored, without copying the key or the value, and a body that changes `value` changes the value stored in the dict, as a loop over `values()` does. Any other use of the result is a list of copied pairs.",
        RFC::_009,
        Since(0, 6),
    ),
];

/// Resolve a dict method spelling to its stable id.
pub fn from_str(name: &str) -> Option<DictMethodId> {
    super::from_str_impl(DICT_METHODS, name)
}

/// Return the canonical spelling for a dict method.
pub fn as_str(id: DictMethodId) -> &'static str {
    info_for(id).canonical
}

/// Return the full metadata entry for a dict method.
///
/// The match is exhaustive over the closed enum and each arm reads its entry at a constant position that the
/// compiler checks against the length of [`DICT_METHODS`], so the lookup cannot miss. The check after this function
/// proves at compile time that every entry is the one its own id reads.
pub const fn info_for(id: DictMethodId) -> &'static DictMethodInfo {
    match id {
        DictMethodId::Keys => const { &DICT_METHODS[0] },
        DictMethodId::Values => const { &DICT_METHODS[1] },
        DictMethodId::Get => const { &DICT_METHODS[2] },
        DictMethodId::Insert => const { &DICT_METHODS[3] },
        DictMethodId::ContainsKey => const { &DICT_METHODS[4] },
        DictMethodId::Clear => const { &DICT_METHODS[5] },
        DictMethodId::Pop => const { &DICT_METHODS[6] },
        DictMethodId::SetDefault => const { &DICT_METHODS[7] },
        DictMethodId::Items => const { &DICT_METHODS[8] },
    }
}

/// Every entry of [`DICT_METHODS`] is the one [`info_for`] returns for its id, so no arm reads another method's entry.
const _: () = {
    let mut index = 0;
    while index < DICT_METHODS.len() {
        let entry = &DICT_METHODS[index];
        assert!(
            same_spelling(info_for(entry.id).canonical, entry.canonical),
            "a dict method lookup arm reads another method's entry"
        );
        index += 1;
    }
};

/// Whether calling the method changes the dict it is called on: `insert`, `clear`, `pop` and `setdefault` do; `keys`,
/// `values`, `items`, `get` and `contains_key` only read it.
///
/// The checker reads this one fact wherever it asks whether a call changes its receiver. The match is exhaustive,
/// so a new method states its effect.
pub const fn changes_receiver(id: DictMethodId) -> bool {
    match id {
        DictMethodId::Insert | DictMethodId::Clear | DictMethodId::Pop | DictMethodId::SetDefault => true,
        DictMethodId::Keys
        | DictMethodId::Values
        | DictMethodId::Items
        | DictMethodId::Get
        | DictMethodId::ContainsKey => false,
    }
}

/// Build one stable dict method registry entry, with no examples.
const fn info(
    id: DictMethodId,
    canonical: &'static str,
    aliases: &'static [&'static str],
    description: &'static str,
    introduced_in_rfc: RfcId,
    since: Since,
) -> DictMethodInfo {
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
