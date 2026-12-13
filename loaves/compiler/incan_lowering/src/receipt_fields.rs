//! Borrow shared checked values when writing a native handoff receipt.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::sync::Arc;

/// Encode the shared value directly without cloning its contents.
pub(crate) fn serialize<T: Serialize + ?Sized, S: Serializer>(
    value: &Arc<T>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    value.as_ref().serialize(serializer)
}

/// Bind the decoded value to the receiving request's shared owner.
pub(crate) fn deserialize<'de, T: ?Sized, D: Deserializer<'de>>(deserializer: D) -> Result<Arc<T>, D::Error>
where
    Box<T>: Deserialize<'de>,
{
    Box::<T>::deserialize(deserializer).map(Arc::from)
}

pub(crate) mod maybe_shared {
    use super::{Arc, Deserialize, Deserializer, Serialize, Serializer};

    /// Encode an optional shared value by reference.
    pub(crate) fn serialize<T: Serialize + ?Sized, S: Serializer>(
        value: &Option<Arc<T>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        value.as_deref().serialize(serializer)
    }

    /// Bind an optional value to the receiving request's shared owner.
    pub(crate) fn deserialize<'de, T: ?Sized, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Arc<T>>, D::Error>
    where
        Box<T>: Deserialize<'de>,
    {
        Option::<Box<T>>::deserialize(deserializer).map(|value| value.map(Arc::from))
    }
}
