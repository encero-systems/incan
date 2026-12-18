//! Checked nominal scopes share immutable source bindings and their request-native extensions.

use std::collections::{BTreeMap, btree_map};
use std::hash::{Hash, Hasher};
use std::iter::Peekable;
use std::sync::Arc;

use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::CanonicalSymbolId;

type Bindings = BTreeMap<String, CanonicalSymbolId>;

/// Name lookup for a checked nominal environment, whether flat or extended during runtime preparation.
pub trait NominalLookup {
    /// Borrow the binding chosen for this exact source spelling.
    fn binding(&self, name: &str) -> Option<&CanonicalSymbolId>;

    /// Borrow each visible name and binding in its original sorted map order.
    fn entries(&self) -> IdentityBindings<'_>;
}

impl NominalLookup for Bindings {
    /// Borrow a checker-owned name directly from its ordered bindings.
    fn binding(&self, name: &str) -> Option<&CanonicalSymbolId> {
        self.get(name)
    }

    /// Borrow the flat map's entries without collecting them.
    fn entries(&self) -> IdentityBindings<'_> {
        IdentityBindings::new(self, None)
    }
}

/// Checked nominal bindings shared by executable bodies and declaration layouts.
pub type SharedIdentities = Arc<IdentityScope>;

/// A checked scope with the same ordered names and values whether or not it shares a native table.
#[derive(Clone, Debug)]
pub struct IdentityScope(ScopeStorage);

/// Native storage points to an unextended checked scope and one native table shared across distinct scopes.
#[derive(Clone, Debug)]
enum ScopeStorage {
    Checked(Bindings),
    WithNative {
        checked: SharedIdentities,
        native: Arc<Bindings>,
        len: usize,
    },
}

impl Default for IdentityScope {
    /// Start with an unextended, empty checked scope.
    fn default() -> Self {
        Self(ScopeStorage::Checked(Bindings::new()))
    }
}

impl From<Bindings> for IdentityScope {
    /// Move the checked bindings into a flat scope without copying their entries.
    fn from(checked: Bindings) -> Self {
        Self(ScopeStorage::Checked(checked))
    }
}

impl IdentityScope {
    /// Give an existing flat checked table its shared handle without copying any entries.
    pub fn share(checked: Bindings) -> SharedIdentities {
        Arc::new(Self::from(checked))
    }

    /// Keep a native table chosen for this scope without copying its checked entries or rebinding checked names.
    pub fn with_native(scope: &SharedIdentities, native: Arc<Bindings>) -> SharedIdentities {
        let checked = match &scope.0 {
            ScopeStorage::Checked(_) => Arc::clone(scope),
            ScopeStorage::WithNative { checked, .. } => Arc::clone(checked),
        };
        let local = checked.checked_bindings();
        let added = native.keys().filter(|name| !local.contains_key(*name)).count();
        let len = local.len() + added;
        Arc::new(Self(ScopeStorage::WithNative { checked, native, len }))
    }

    /// Borrow the original map of source-selected bindings without visiting any native bindings.
    fn checked_bindings(&self) -> &Bindings {
        match &self.0 {
            ScopeStorage::Checked(checked) => checked,
            ScopeStorage::WithNative { checked, .. } => checked.checked_bindings(),
        }
    }

    /// Borrow the native table selected by this scope, even when some checked bindings shadow its entries.
    pub fn native_bindings(&self) -> Option<&Arc<Bindings>> {
        match &self.0 {
            ScopeStorage::Checked(_) => None,
            ScopeStorage::WithNative { native, .. } => Some(native),
        }
    }

    /// Match the authored scope first and use the exact native binding only for a missing name.
    pub fn get(&self, name: &str) -> Option<&CanonicalSymbolId> {
        self.checked_bindings()
            .get(name)
            .or_else(|| self.native_bindings()?.get(name))
    }

    /// Whether either table binds this spelling.
    pub fn contains_key(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    /// Count effective bindings, including only native names that were absent from the source scope.
    pub fn len(&self) -> usize {
        match &self.0 {
            ScopeStorage::Checked(checked) => checked.len(),
            ScopeStorage::WithNative { len, .. } => *len,
        }
    }

    /// Whether the effective scope has no bindings.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Visit each visible binding in name order without materializing another table.
    pub fn iter(&self) -> IdentityBindings<'_> {
        IdentityBindings::new(self.checked_bindings(), self.native_bindings().map(Arc::as_ref))
    }

    /// Visit visible source spellings in canonical wire order.
    pub fn keys(&self) -> impl Iterator<Item = &String> {
        self.iter().map(|(name, _)| name)
    }

    /// Visit visible canonical bindings in wire order.
    pub fn values(&self) -> impl Iterator<Item = &CanonicalSymbolId> {
        self.iter().map(|(_, binding)| binding)
    }

    /// Copy the effective entries only for a reader that needs to build and mutate a new flat map.
    pub fn to_owned_bindings(&self) -> Bindings {
        match &self.0 {
            ScopeStorage::Checked(checked) => checked.clone(),
            ScopeStorage::WithNative { .. } => self
                .iter()
                .map(|(name, binding)| (name.clone(), binding.clone()))
                .collect(),
        }
    }

    /// Give an actual mutating consumer independent bindings, preserving the effective value it started from.
    pub fn make_mut(&mut self) -> &mut Bindings {
        Self::flatten_mut(&mut self.0)
    }

    /// Restore a writable flat map only when mutation actually reaches an extended scope.
    fn flatten_mut(storage: &mut ScopeStorage) -> &mut Bindings {
        match storage {
            ScopeStorage::Checked(checked) => checked,
            ScopeStorage::WithNative { checked, native, .. } => {
                let bindings = IdentityBindings::new(checked.checked_bindings(), Some(native))
                    .map(|(name, binding)| (name.clone(), binding.clone()))
                    .collect();
                *storage = ScopeStorage::Checked(bindings);
                Self::flatten_mut(storage)
            }
        }
    }
}

impl<T: NominalLookup + ?Sized> NominalLookup for Arc<T> {
    /// Resolve through a shared scope without taking ownership of its bindings.
    fn binding(&self, name: &str) -> Option<&CanonicalSymbolId> {
        self.as_ref().binding(name)
    }

    /// Borrow the shared scope's ordered entries with no additional owner.
    fn entries(&self) -> IdentityBindings<'_> {
        self.as_ref().entries()
    }
}

impl NominalLookup for IdentityScope {
    /// Borrow the effective binding from the one table that owns it.
    fn binding(&self, name: &str) -> Option<&CanonicalSymbolId> {
        self.get(name)
    }

    /// Borrow the effective scope in its unchanged wire order.
    fn entries(&self) -> IdentityBindings<'_> {
        self.iter()
    }
}

impl PartialEq for IdentityScope {
    /// Compare the checked contents, independent of how each scope shares its data.
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (ScopeStorage::Checked(left), ScopeStorage::Checked(right)) => left == right,
            _ => self.len() == other.len() && self.iter().eq(other.iter()),
        }
    }
}

impl Eq for IdentityScope {}

impl Hash for IdentityScope {
    /// Hash the same ordered names and values across all storage arrangements.
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.len().hash(state);
        for binding in self {
            binding.hash(state);
        }
    }
}

impl Serialize for IdentityScope {
    /// Keep the persisted Body IR scope a single sorted map of names and identities.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.len()))?;
        for (name, identity) in self {
            map.serialize_entry(name, identity)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for IdentityScope {
    /// Decode the same flat scope record regardless of how its producer stored it in memory.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Bindings::deserialize(deserializer).map(Self::from)
    }
}

impl<'a> IntoIterator for &'a IdentityScope {
    type Item = (&'a String, &'a CanonicalSymbolId);
    type IntoIter = IdentityBindings<'a>;

    /// Borrow the effective bindings in their normal key order.
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

/// Ordered iteration of a checked scope and its shared lower-precedence bindings.
pub struct IdentityBindings<'a> {
    checked: Peekable<btree_map::Iter<'a, String, CanonicalSymbolId>>,
    native: Option<Peekable<btree_map::Iter<'a, String, CanonicalSymbolId>>>,
}

impl<'a> IdentityBindings<'a> {
    /// Walk either an ordinary ordered map or the checked and native maps together.
    fn new(checked: &'a Bindings, native: Option<&'a Bindings>) -> Self {
        Self {
            checked: checked.iter().peekable(),
            native: native.map(|bindings| bindings.iter().peekable()),
        }
    }
}

impl<'a> Iterator for IdentityBindings<'a> {
    type Item = (&'a String, &'a CanonicalSymbolId);

    /// Advance the lower key and give a duplicate to the checked scope.
    fn next(&mut self) -> Option<Self::Item> {
        use std::cmp::Ordering;

        let Some(native) = &mut self.native else {
            return self.checked.next();
        };
        match (self.checked.peek(), native.peek()) {
            (Some((checked_name, _)), Some((native_name, _))) => match checked_name.cmp(native_name) {
                Ordering::Less => self.checked.next(),
                Ordering::Greater => native.next(),
                Ordering::Equal => {
                    native.next();
                    self.checked.next()
                }
            },
            (Some(_), None) => self.checked.next(),
            (None, _) => native.next(),
        }
    }
}
