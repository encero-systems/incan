//! Compact immutable expression component identities shared by checked body and module views.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use incan_semantics_core::CanonicalSymbolId;
use serde::ser::SerializeMap;

/// The mutable record builder is consumed once before its checked view is published.
#[derive(Clone)]
enum IdentityEntries {
    Building(BTreeMap<Vec<usize>, CanonicalSymbolId>),
    Compact(Vec<(Vec<usize>, CanonicalSymbolId)>),
}

impl Default for IdentityEntries {
    /// A fresh record restores components with logarithmic insertion, independently of their encoded order.
    fn default() -> Self {
        Self::Building(BTreeMap::new())
    }
}

impl IdentityEntries {
    /// Move an ordered producer's components into explicitly sized storage without cloning paths or identities.
    fn compacted(value: BTreeMap<Vec<usize>, CanonicalSymbolId>) -> Self {
        let mut entries = Vec::with_capacity(value.len());
        entries.extend(value);
        Self::Compact(entries)
    }

    /// The number of components, independent of whether their producer has finished.
    fn len(&self) -> usize {
        match self {
            Self::Building(entries) => entries.len(),
            Self::Compact(entries) => entries.len(),
        }
    }
}

/// Canonical nominal leaves indexed by structural type-component paths. Completed views share compact sorted entries
/// within the checked revision, avoiding mostly empty B-tree nodes. Record restoration owns a mutable builder until
/// publication; this is neither an interning table nor a cross-revision cache.
#[derive(Clone, Default)]
pub struct ExpressionTypeIdentities(Arc<IdentityEntries>);

impl ExpressionTypeIdentities {
    /// Find a component without copying its path or canonical identity.
    pub fn get(&self, path: &[usize]) -> Option<&CanonicalSymbolId> {
        match self.0.as_ref() {
            IdentityEntries::Building(entries) => entries.get(path),
            IdentityEntries::Compact(entries) => entries
                .binary_search_by(|(indices, _)| indices.as_slice().cmp(path))
                .ok()
                .map(|index| &entries[index].1),
        }
    }

    /// Whether a checked nominal leaf exists at this component path.
    pub fn contains_key(&self, path: &[usize]) -> bool {
        self.get(path).is_some()
    }

    /// Whether this expression has any nominal components.
    pub fn is_empty(&self) -> bool {
        self.0.len() == 0
    }

    /// Borrow components in canonical path order, without allocating an iterator or copying the payload.
    pub fn iter(&self) -> impl Iterator<Item = (&Vec<usize>, &CanonicalSymbolId)> {
        let (building, compact) = match self.0.as_ref() {
            IdentityEntries::Building(entries) => (Some(entries), None),
            IdentityEntries::Compact(entries) => (None, Some(entries)),
        };
        building.into_iter().flat_map(BTreeMap::iter).chain(
            compact
                .into_iter()
                .flat_map(|entries| entries.iter().map(|(path, identity)| (path, identity))),
        )
    }

    /// Borrow canonical identities without copying their component paths.
    pub fn values(&self) -> impl Iterator<Item = &CanonicalSymbolId> {
        self.iter().map(|(_, identity)| identity)
    }

    /// Materialize the existing owned Body IR value contract. Ordinary checker and record readers borrow this payload
    /// instead.
    pub fn to_map(&self) -> BTreeMap<Vec<usize>, CanonicalSymbolId> {
        self.iter()
            .map(|(path, identity)| (path.clone(), identity.clone()))
            .collect()
    }

    /// Restore one component with logarithmic insertion, returning an existing value so the record adapter can refuse
    /// duplicates. Production replay owns a fresh builder; copy-on-write preserves a prior shared snapshot if a caller
    /// holds one.
    pub(crate) fn insert(&mut self, path: Vec<usize>, identity: CanonicalSymbolId) -> Option<CanonicalSymbolId> {
        let entries = Arc::make_mut(&mut self.0);
        let mut builder = match std::mem::take(entries) {
            IdentityEntries::Building(builder) => builder,
            IdentityEntries::Compact(values) => values.into_iter().collect(),
        };
        let previous = builder.insert(path, identity);
        *entries = IdentityEntries::Building(builder);
        previous
    }

    /// Consume the restored builder once before publishing its checked owner. Already completed source facts need no
    /// conversion.
    pub(crate) fn compact(&mut self) {
        if matches!(self.0.as_ref(), IdentityEntries::Compact(_)) {
            return;
        }
        let entries = Arc::make_mut(&mut self.0);
        *entries = match std::mem::take(entries) {
            IdentityEntries::Building(builder) => IdentityEntries::compacted(builder),
            IdentityEntries::Compact(values) => IdentityEntries::Compact(values),
        };
    }
}

impl From<BTreeMap<Vec<usize>, CanonicalSymbolId>> for ExpressionTypeIdentities {
    /// Consume the producer's ordered map once without cloning its path or identity payloads.
    fn from(value: BTreeMap<Vec<usize>, CanonicalSymbolId>) -> Self {
        Self(Arc::new(IdentityEntries::compacted(value)))
    }
}

impl PartialEq for ExpressionTypeIdentities {
    /// Compare semantic components independently of their producer phase, sharing the pointer fast path.
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.iter().eq(other.iter())
    }
}

impl Eq for ExpressionTypeIdentities {}

impl fmt::Debug for ExpressionTypeIdentities {
    /// Preserve the existing map representation used by semantic baseline comparisons.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_map().entries(self.iter()).finish()
    }
}

impl serde::Serialize for ExpressionTypeIdentities {
    /// Hash the same ordered map contract as before compaction. Stored checker facts still use their typed record
    /// projection.
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (path, identity) in self.iter() {
            map.serialize_entry(path, identity)?;
        }
        map.end()
    }
}
