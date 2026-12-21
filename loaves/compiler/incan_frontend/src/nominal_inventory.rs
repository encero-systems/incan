//! Mutation-owned revisions for the checker's nominal inventories.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

/// An identity token that changes on mutation and cannot collide with a live earlier snapshot.
#[derive(Clone, Debug, Default)]
pub(crate) struct InventoryRevision(Arc<()>);

impl PartialEq for InventoryRevision {
    /// Compare revision identities rather than the empty values they own.
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for InventoryRevision {}

/// The names whose bindings changed since a reader last followed their owner. Nothing is recorded until a reader
/// follows, so an owner without one pays nothing.
#[derive(Clone, Debug, Default)]
pub(crate) struct ChangedNames {
    /// The state that the names are relative to. A clone keeps it, so a reader can tell a restored copy apart.
    since: InventoryRevision,
    /// `None` when the owner can't name what changed.
    names: Option<HashSet<String>>,
}

impl ChangedNames {
    /// Record one name whose binding may have changed.
    pub(crate) fn record(&mut self, name: &str) {
        if let Some(names) = &mut self.names
            && !names.contains(name)
        {
            names.insert(name.to_owned());
        }
    }

    /// Give up on naming the changes, as for raw mutable access. The next reader reads the whole owner again.
    fn record_unknown(&mut self) {
        self.names = None;
    }

    /// Take the names changed since the state `seen`, and move `seen` to the current state. `None` tells the reader to
    /// read the whole owner: this is its first read, the owner was replaced, or its changes have no names.
    pub(crate) fn follow(&mut self, seen: &mut InventoryRevision) -> Option<HashSet<String>> {
        let known = self.since == *seen;
        self.since = InventoryRevision::default();
        *seen = self.since.clone();
        self.names.replace(HashSet::new()).filter(|_| known)
    }
}

/// A nominal inventory whose mutation authority also invalidates its derived lookup facts.
/// Clones preserve a revision only while neither copy changes; mutable access replaces the token first.
#[derive(Clone, Debug)]
pub struct NominalInventory<T> {
    entries: HashMap<String, T>,
    revision: InventoryRevision,
    changes: ChangedNames,
}

impl<T> Default for NominalInventory<T> {
    /// Start an empty independently versioned inventory without requiring a default value type.
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            revision: InventoryRevision::default(),
            changes: ChangedNames::default(),
        }
    }
}

impl<T> NominalInventory<T> {
    /// Retain a constant-size witness for the current inventory, including in-place target mutations.
    pub(crate) fn revision(&self) -> InventoryRevision {
        self.revision.clone()
    }

    /// Take the names changed since `seen`; see [`ChangedNames::follow`].
    pub(crate) fn follow(&mut self, seen: &mut InventoryRevision) -> Option<HashSet<String>> {
        self.changes.follow(seen)
    }

    /// Invalidate the derived facts of one name before its entry changes.
    fn change(&mut self, name: &str) -> &mut HashMap<String, T> {
        self.revision = InventoryRevision::default();
        self.changes.record(name);
        &mut self.entries
    }

    /// Bind one name, returning the value it held.
    pub fn insert(&mut self, name: String, value: T) -> Option<T> {
        self.change(&name).insert(name, value)
    }

    /// Remove one name, returning the value it held.
    pub fn remove(&mut self, name: &str) -> Option<T> {
        self.change(name).remove(name)
    }

    /// Borrow one name's value for an in-place change.
    pub fn get_mut(&mut self, name: &str) -> Option<&mut T> {
        self.change(name).get_mut(name)
    }

    /// Borrow one name's slot for an insertion or an in-place change.
    pub fn entry(&mut self, name: String) -> Entry<'_, String, T> {
        self.change(&name).entry(name)
    }

    /// Remove every name.
    pub fn clear(&mut self) {
        self.revision = InventoryRevision::default();
        for name in self.entries.keys() {
            self.changes.record(name);
        }
        self.entries.clear();
    }
}

impl<T> Extend<(String, T)> for NominalInventory<T> {
    /// Bind each name, replacing the value it held.
    fn extend<I: IntoIterator<Item = (String, T)>>(&mut self, bindings: I) {
        for (name, value) in bindings {
            self.insert(name, value);
        }
    }
}

impl<T> Deref for NominalInventory<T> {
    type Target = HashMap<String, T>;

    /// Borrow entries without invalidating any derived facts.
    fn deref(&self) -> &Self::Target {
        &self.entries
    }
}

impl<T> DerefMut for NominalInventory<T> {
    /// Invalidate before granting any mutable access, including entries retained under an unchanged binding ID.
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.revision = InventoryRevision::default();
        self.changes.record_unknown();
        &mut self.entries
    }
}

impl<'a, T> IntoIterator for &'a NominalInventory<T> {
    type Item = (&'a String, &'a T);
    type IntoIter = std::collections::hash_map::Iter<'a, String, T>;

    /// Iterate the current entries without transferring their ownership.
    fn into_iter(self) -> Self::IntoIter {
        self.entries.iter()
    }
}
