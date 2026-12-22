//! Mutation-owned revisions for the checker's nominal inventories.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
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
    base: Arc<HashMap<String, T>>,
    removed: HashSet<String>,
    revision: InventoryRevision,
    changes: ChangedNames,
}

impl<T> Default for NominalInventory<T> {
    /// Start an empty independently versioned inventory without requiring a default value type.
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            base: Arc::default(),
            removed: HashSet::new(),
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
    fn change(&mut self, name: &str) {
        self.revision = InventoryRevision::default();
        self.changes.record(name);
    }

    /// Adopt an immutable dependency layer, retaining module-owned overrides. All followers must read again.
    pub(crate) fn install_base(&mut self, base: Arc<HashMap<String, T>>) {
        self.base = base;
        self.revision = InventoryRevision::default();
        self.changes.record_unknown();
    }

    /// Read a local override or its immutable dependency value unless the local layer removed it.
    pub fn get(&self, name: &str) -> Option<&T> {
        self.get_key_value(name).map(|(_, value)| value)
    }

    /// Read a name and value from the same layer.
    pub fn get_key_value(&self, name: &str) -> Option<(&String, &T)> {
        self.entries.get_key_value(name).or_else(|| {
            (!self.removed.contains(name))
                .then(|| self.base.get_key_value(name))
                .flatten()
        })
    }

    /// Whether either visible layer binds the name.
    pub fn contains_key(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    /// Iterate each visible binding exactly once, with local values taking precedence.
    pub fn iter(&self) -> InventoryIter<'_, T> {
        InventoryIter {
            local: self.entries.iter(),
            base: self.base.iter(),
            entries: &self.entries,
            removed: &self.removed,
        }
    }

    /// Iterate visible names without copying their values.
    pub fn keys(&self) -> impl Iterator<Item = &String> {
        self.iter().map(|(name, _)| name)
    }

    /// Iterate visible values without copying them.
    pub fn values(&self) -> impl Iterator<Item = &T> {
        self.iter().map(|(_, value)| value)
    }

    /// Count visible bindings. Local changes do not require a separate merged table.
    pub fn len(&self) -> usize {
        self.iter().count()
    }

    /// Whether neither layer has a visible binding.
    pub fn is_empty(&self) -> bool {
        self.iter().next().is_none()
    }

    /// Remove every name.
    pub fn clear(&mut self) {
        self.revision = InventoryRevision::default();
        self.changes.record_unknown();
        self.entries.clear();
        self.base = Arc::default();
        self.removed.clear();
    }
}

impl<T: Clone> NominalInventory<T> {
    /// Copy only the dependency entry being changed, preserving ordinary map entry semantics.
    fn localize(&mut self, name: &str) {
        self.change(name);
        if !self.entries.contains_key(name)
            && !self.removed.contains(name)
            && let Some(value) = self.base.get(name)
        {
            self.entries.insert(name.to_owned(), value.clone());
        }
    }

    /// Bind a local value, returning the previous value if present.
    pub fn insert(&mut self, name: String, value: T) -> Option<T> {
        self.change(&name);
        let previous = self.entries.insert(name.clone(), value);
        let hidden = self.removed.remove(&name);
        previous.or_else(|| (!hidden).then(|| self.base.get(&name).cloned()).flatten())
    }

    /// Remove a binding and hide its dependency value until explicitly rebound.
    pub fn remove(&mut self, name: &str) -> Option<T> {
        self.change(name);
        let previous = self.entries.remove(name).or_else(|| {
            (!self.removed.contains(name))
                .then(|| self.base.get(name).cloned())
                .flatten()
        });
        if self.base.contains_key(name) {
            self.removed.insert(name.to_owned());
        }
        previous
    }

    /// Borrow one value for mutation, copying at most that value out of the dependency base.
    pub fn get_mut(&mut self, name: &str) -> Option<&mut T> {
        self.localize(name);
        self.entries.get_mut(name)
    }

    /// Borrow a local entry, copying its dependency value only when that name exists there.
    pub fn entry(&mut self, name: String) -> Entry<'_, String, T> {
        self.localize(&name);
        self.entries.entry(name)
    }

    /// Consume the inventory into one map. Builders without a shared base move all values directly.
    pub(crate) fn into_entries(self) -> HashMap<String, T> {
        let mut entries = Arc::try_unwrap(self.base).unwrap_or_else(|base| (*base).clone());
        for name in self.removed {
            entries.remove(&name);
        }
        entries.extend(self.entries);
        entries
    }
}

impl<T: Clone> Extend<(String, T)> for NominalInventory<T> {
    /// Bind each incoming value as a local override.
    fn extend<I: IntoIterator<Item = (String, T)>>(&mut self, values: I) {
        for (name, value) in values {
            self.insert(name, value);
        }
    }
}

impl<T: Clone> FromIterator<(String, T)> for NominalInventory<T> {
    /// Create an independently owned local inventory from incoming bindings.
    fn from_iter<I: IntoIterator<Item = (String, T)>>(values: I) -> Self {
        let mut inventory = Self::default();
        inventory.extend(values);
        inventory
    }
}

/// A borrowed merged traversal; only dependency names shadowed or removed locally are skipped.
pub struct InventoryIter<'a, T> {
    local: std::collections::hash_map::Iter<'a, String, T>,
    base: std::collections::hash_map::Iter<'a, String, T>,
    entries: &'a HashMap<String, T>,
    removed: &'a HashSet<String>,
}

impl<'a, T> Iterator for InventoryIter<'a, T> {
    type Item = (&'a String, &'a T);

    /// Visit the local layer once, then the unshadowed dependency rows once.
    fn next(&mut self) -> Option<Self::Item> {
        self.local.next().or_else(|| {
            self.base
                .find(|(name, _)| !self.entries.contains_key(*name) && !self.removed.contains(*name))
        })
    }
}

impl<'a, T> IntoIterator for &'a NominalInventory<T> {
    type Item = (&'a String, &'a T);
    type IntoIter = InventoryIter<'a, T>;

    /// Iterate the current entries without transferring their ownership.
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::{InventoryRevision, NominalInventory};
    use std::collections::HashMap;
    use std::sync::Arc;

    /// Two consumers share untouched rows; writes, removals, iteration and invalidation stay local to each one.
    #[test]
    fn shared_base_preserves_local_map_semantics() -> Result<(), Box<dyn std::error::Error>> {
        let base = Arc::new(HashMap::from([
            ("a".to_owned(), vec![1]),
            ("b".to_owned(), vec![2]),
            ("c".to_owned(), vec![3]),
        ]));
        let mut first = NominalInventory::default();
        let mut seen = InventoryRevision::default();
        assert!(first.follow(&mut seen).is_none());
        first.install_base(Arc::clone(&base));
        let mut second = first.clone();
        assert!(first.follow(&mut seen).is_none());
        assert!(std::ptr::eq(first.get("a").ok_or("a")?, base.get("a").ok_or("base a")?));
        first.entry("a".to_owned()).or_default().push(4);
        first.remove("b");
        assert!(first.get_mut("b").is_none());
        assert!(!first.contains_key("b"));
        drop(first.entry("b".to_owned()));
        assert!(!first.contains_key("b"));
        first.insert("d".to_owned(), vec![5]);
        assert_eq!(first.get("a"), Some(&vec![1, 4]));
        assert!(!first.contains_key("b"));
        assert_eq!(first.len(), 3);
        assert_eq!(first.iter().collect::<HashMap<_, _>>().len(), 3);
        assert_eq!(first.follow(&mut seen).ok_or("known changes")?.len(), 3);
        first.install_base(Arc::clone(&base));
        assert!(
            !first.contains_key("b"),
            "reinstalling dependencies preserves local removals"
        );
        assert_eq!(second.get("a"), Some(&vec![1]));
        assert_eq!(second.get("b"), Some(&vec![2]));
        assert!(std::ptr::eq(
            first.get("c").ok_or("c")?,
            second.get("c").ok_or("second c")?
        ));
        first.entry("b".to_owned()).or_default().push(6);
        assert_eq!(first.get("b"), Some(&vec![6]));
        second.clear();
        assert!(second.is_empty());
        assert_eq!(base.len(), 3);
        Ok(())
    }
}
