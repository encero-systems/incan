use super::LangItemInfo;
use crate::lang::registry::{RFC, RfcId, Since, Stability, same_spelling};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum OptionMethodId {
    /// Borrow the payload mutably without consuming the option.
    AsMut,
    Copied,
    UnwrapOr,
    Unwrap,
    /// Report whether the option carries a payload.
    IsSome,
    /// Report whether the option is empty.
    IsNone,
    /// Clone the option and its present payload through its compiler-owned contract.
    Clone,
}

pub type OptionMethodInfo = LangItemInfo<OptionMethodId>;

pub const OPTION_METHODS: &[OptionMethodInfo] = &[
    info(
        OptionMethodId::AsMut,
        "as_mut",
        &[],
        "Borrow the contained value mutably without consuming the option.",
        RFC::_000,
        Since(0, 6),
    ),
    info(
        OptionMethodId::Copied,
        "copied",
        &[],
        "Copy from Option[&T] to Option[T] when T: Copy.",
        RFC::_000,
        Since(0, 1),
    ),
    info(
        OptionMethodId::UnwrapOr,
        "unwrap_or",
        &[],
        "Return the contained value or a default.",
        RFC::_000,
        Since(0, 1),
    ),
    info(
        OptionMethodId::Unwrap,
        "unwrap",
        &[],
        "Return the contained value or panic.",
        RFC::_000,
        Since(0, 1),
    ),
    info(
        OptionMethodId::IsSome,
        "is_some",
        &[],
        "Return whether the option contains a payload.",
        RFC::_000,
        Since(0, 1),
    ),
    info(
        OptionMethodId::IsNone,
        "is_none",
        &[],
        "Return whether the option contains no payload.",
        RFC::_000,
        Since(0, 1),
    ),
    info(
        OptionMethodId::Clone,
        "clone",
        &[],
        "Clone the option and its present payload.",
        RFC::_000,
        Since(0, 1),
    ),
];

/// Resolve an option method spelling, canonical first and then alias, to its stable id.
pub fn from_str(name: &str) -> Option<OptionMethodId> {
    super::from_str_impl(OPTION_METHODS, name)
}

/// Return the canonical spelling for an option method.
pub fn as_str(id: OptionMethodId) -> &'static str {
    info_for(id).canonical
}

/// Return the full metadata entry for an option method.
///
/// The match is exhaustive over the closed enum and each arm reads its entry at a constant position that the
/// compiler checks against the length of [`OPTION_METHODS`], so the lookup cannot miss. The check after this function
/// proves at compile time that every entry is the one its own id reads.
pub const fn info_for(id: OptionMethodId) -> &'static OptionMethodInfo {
    match id {
        OptionMethodId::AsMut => const { &OPTION_METHODS[0] },
        OptionMethodId::Copied => const { &OPTION_METHODS[1] },
        OptionMethodId::UnwrapOr => const { &OPTION_METHODS[2] },
        OptionMethodId::Unwrap => const { &OPTION_METHODS[3] },
        OptionMethodId::IsSome => const { &OPTION_METHODS[4] },
        OptionMethodId::IsNone => const { &OPTION_METHODS[5] },
        OptionMethodId::Clone => const { &OPTION_METHODS[6] },
    }
}

/// Every entry of [`OPTION_METHODS`] is the one [`info_for`] returns for its id, so no arm reads another method's
/// entry.
const _: () = {
    let mut index = 0;
    while index < OPTION_METHODS.len() {
        let entry = &OPTION_METHODS[index];
        assert!(
            same_spelling(info_for(entry.id).canonical, entry.canonical),
            "an option method lookup arm reads another method's entry"
        );
        index += 1;
    }
};

/// Build one stable option method registry entry, with no examples.
const fn info(
    id: OptionMethodId,
    canonical: &'static str,
    aliases: &'static [&'static str],
    description: &'static str,
    introduced_in_rfc: RfcId,
    since: Since,
) -> OptionMethodInfo {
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
