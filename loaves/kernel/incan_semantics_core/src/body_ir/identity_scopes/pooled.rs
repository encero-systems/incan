//! One immutable payload for each complete checked name/identity binding in a compilation unit.

use std::borrow::Borrow;
use std::collections::{BTreeMap, BTreeSet, btree_set};
use std::sync::{Arc, Mutex, PoisonError};

use super::{Bindings, CanonicalSymbolId};

/// A checked binding's payload, shared by scope directories and both borrowed interner keys.
#[derive(Debug)]
struct Binding {
    name: String,
    identity: CanonicalSymbolId,
}

/// A scope key compares only names; the identity is the value selected by that name.
#[derive(Clone, Debug)]
struct ByName(Arc<Binding>);

impl Borrow<str> for ByName {
    /// Probe a directory with a borrowed spelling rather than allocating a key.
    fn borrow(&self) -> &str {
        &self.0.name
    }
}

impl PartialEq for ByName {
    /// Scope keys identify spellings independently of the value they select.
    fn eq(&self, other: &Self) -> bool {
        self.0.name == other.0.name
    }
}
impl Eq for ByName {}
impl PartialOrd for ByName {
    /// Use the same name order as the original B-tree map.
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for ByName {
    /// Order scope entries and pool name buckets by their borrowed spelling.
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.name.cmp(&other.0.name)
    }
}

/// Within one name bucket, a key borrows every canonical field from the payload rather than copying the identity.
#[derive(Clone, Debug)]
struct ByIdentity(Arc<Binding>);

impl Borrow<CanonicalSymbolId> for ByIdentity {
    /// Probe an exact canonical value through its typed borrowed key.
    fn borrow(&self) -> &CanonicalSymbolId {
        &self.0.identity
    }
}
impl PartialEq for ByIdentity {
    /// Equal complete identities select the same immutable payload within this name bucket.
    fn eq(&self, other: &Self) -> bool {
        self.0.identity == other.0.identity
    }
}
impl Eq for ByIdentity {}
impl PartialOrd for ByIdentity {
    /// Preserve the structural order of every canonical identity field.
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for ByIdentity {
    /// Compare complete identities without formatting or retaining a second key payload.
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.identity.cmp(&other.0.identity)
    }
}

/// Equal checked bindings of one compilation unit share their payload, including across dependency sets.
/// The existing unit owner releases the directory at its end; live scopes retain their own payload handles.
#[derive(Clone, Debug, Default)]
pub struct NominalBindingPool(Arc<Mutex<BTreeMap<ByName, BTreeSet<ByIdentity>>>>);

impl NominalBindingPool {
    /// Borrow each requested complete binding once and retain only sorted shared handles for this scope.
    pub fn collect<'a>(&self, bindings: impl Iterator<Item = (&'a str, &'a CanonicalSymbolId)>) -> PooledBindings {
        // ---- Unit owner: one directory lock for this snapshot ----
        let mut pool = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let mut selected = BTreeSet::new();

        // ---- Complete keys: share every payload already admitted by this unit ----
        for (name, identity) in bindings {
            let held = pool.get(name).and_then(|bucket| bucket.get(identity));
            let row = if let Some(held) = held {
                Arc::clone(&held.0)
            } else {
                let row = Arc::new(Binding {
                    name: name.to_owned(),
                    identity: identity.clone(),
                });
                match pool.get_mut(name) {
                    Some(bucket) => {
                        bucket.insert(ByIdentity(Arc::clone(&row)));
                    }
                    None => {
                        pool.insert(ByName(Arc::clone(&row)), BTreeSet::from([ByIdentity(Arc::clone(&row))]));
                    }
                }
                row
            };
            selected.replace(ByName(row));
        }
        PooledBindings(selected)
    }
}

/// A scope's name-ordered directory of immutable binding handles. Cloning copies handles, never name/identity data.
#[derive(Clone, Debug, Default)]
pub struct PooledBindings(BTreeSet<ByName>);

impl From<Bindings> for PooledBindings {
    /// Move an independently owned builder's entries into immutable rows without copying their payloads.
    fn from(bindings: Bindings) -> Self {
        Self(
            bindings
                .into_iter()
                .map(|(name, identity)| ByName(Arc::new(Binding { name, identity })))
                .collect(),
        )
    }
}

impl PooledBindings {
    /// Borrow a complete binding selected by its exact spelling.
    pub fn get(&self, name: &str) -> Option<&CanonicalSymbolId> {
        self.0.get(name).map(|row| &row.0.identity)
    }

    /// Read the number of sorted handles without visiting their payloads.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether this directory has no visible names.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Borrow each row in the same name order as a flat B-tree map.
    pub(super) fn iter(&self) -> PooledBindingIter<'_> {
        PooledBindingIter(self.0.iter())
    }

    /// Borrow every visible spelling in its original sorted map order.
    pub fn keys(&self) -> impl Iterator<Item = &String> {
        self.iter().map(|(name, _)| name)
    }

    /// Keep a genuine new binding local, moving its payload into its row. No unused previous payload is copied.
    pub(super) fn bind(&mut self, name: String, identity: CanonicalSymbolId) {
        self.0.replace(ByName(Arc::new(Binding { name, identity })));
    }

    /// Drop this directory's handle for a spelling without changing any other scope.
    pub(super) fn remove(&mut self, name: &str) -> bool {
        self.0.take(name).is_some()
    }
}

/// A borrowing traversal of a pooled scope; constructing a reader allocates nothing.
pub(super) struct PooledBindingIter<'a>(btree_set::Iter<'a, ByName>);

impl<'a> Iterator for PooledBindingIter<'a> {
    type Item = (&'a String, &'a CanonicalSymbolId);

    /// Return references to the original shared payload, with no adapter or reconstructed map.
    fn next(&mut self) -> Option<Self::Item> {
        self.0.next().map(|row| (&row.0.name, &row.0.identity))
    }
}
