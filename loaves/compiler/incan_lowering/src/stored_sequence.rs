//! Typed callback slots shared by list, tuple, optional, and hashed stored operations.

use incan_lang::lang::stdlib::stored_value as slots;
use incan_lang::lang::types::collections::CollectionTypeId;
use incan_semantics_core::IncanType;

use crate::stored_model::StoredCallback;

/// The sequence tag expected by the stored codec and the arity of each element observation.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum StoredSequenceKind {
    List,
    Set,
    Dict,
    Tuple,
}

impl StoredSequenceKind {
    /// Select the stored sequence by its checked collection declaration, including baked representations.
    pub(super) fn collection(id: CollectionTypeId) -> Result<Self, String> {
        match id {
            CollectionTypeId::List | CollectionTypeId::FrozenList => Ok(Self::List),
            CollectionTypeId::Set | CollectionTypeId::FrozenSet => Ok(Self::Set),
            CollectionTypeId::Dict | CollectionTypeId::FrozenDict => Ok(Self::Dict),
            _ => Err("invalid stored sequence collection".into()),
        }
    }

    /// The standard SequenceKind alternative emitted for an ordinary begin-sequence call.
    pub(super) fn tag(self) -> &'static str {
        match self {
            Self::List => "List",
            Self::Set => "Set",
            Self::Dict => "Dict",
            Self::Tuple => "Tuple",
        }
    }

    /// Choose the format's typed opening callback before it begins consuming elements.
    pub(super) fn begin(self) -> StoredCallback<'static> {
        StoredCallback::plain(match self {
            Self::Dict => slots::BEGIN_DICT,
            _ => slots::BEGIN_SEQUENCE,
        })
    }

    /// Choose the matching closing callback, including the dictionary-specific exhaustion contract.
    pub(super) fn end(self) -> StoredCallback<'static> {
        StoredCallback::plain(match self {
            Self::Dict => slots::END_DICT,
            _ => slots::END_SEQUENCE,
        })
    }

    /// Return the typed callback for a checked live or baked collection entry.
    pub(super) fn entry(self, arguments: &[IncanType]) -> Result<StoredCallback<'_>, String> {
        let member = match (self, arguments) {
            (Self::Dict, [_, _]) => slots::ENTRY,
            (Self::List | Self::Set, [_]) => slots::ELEMENT,
            _ => return Err("stored collection entry has invalid type arity".into()),
        };
        Ok(StoredCallback { member, arguments })
    }

    /// Select the independently typed element of a tuple, which has no uniform item type.
    pub(super) fn tuple_element(ty: &IncanType) -> StoredCallback<'_> {
        StoredCallback::typed(slots::ELEMENT, ty)
    }
}

/// A checked Option traverses an absent or present layer, and reconstructs via its one typed reader.
pub(super) struct StoredOptional<'a> {
    pub(super) missing: StoredCallback<'a>,
    pub(super) present: StoredCallback<'a>,
}

impl<'a> StoredOptional<'a> {
    /// Select both slots from the same declared optional type.
    pub(super) fn select(ty: &'a IncanType) -> Result<Self, String> {
        let Some([item]) = ty.collection_arguments(CollectionTypeId::Option) else {
            return Err("stored optional type lost its checked element".into());
        };
        Ok(Self {
            missing: StoredCallback::plain(slots::NONE),
            present: StoredCallback::typed(slots::SOME, item),
        })
    }
}
