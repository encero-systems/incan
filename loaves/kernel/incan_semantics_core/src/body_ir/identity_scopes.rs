//! Checked nominal scopes share immutable source bindings and their request-native extensions.

use std::collections::{BTreeMap, BTreeSet, btree_map};
use std::hash::{Hash, Hasher};
use std::iter::Peekable;
use std::sync::{Arc, OnceLock};

use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::CanonicalSymbolId;

mod base;
mod checked;
mod pooled;
pub use base::IdentityBase;
use checked::CheckedBindings;
pub use pooled::{NominalBindingPool, PooledBindings};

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
        IdentityBindings::new(self, None, None, None)
    }
}

/// Checked nominal bindings shared by executable bodies and declaration layouts.
pub type SharedIdentities = Arc<IdentityScope>;

/// A checked scope with the same ordered names and values whether or not it shares a native table.
#[derive(Clone, Debug)]
pub struct IdentityScope(ScopeStorage, OnceLock<Arc<EncodedIdentityScope>>);

/// The exact source-scoped record that produced immutable checked bindings, retained for byte-identical publication.
/// Only an authenticated reader or the ordinary scope encoder may attach this proof to its bindings.
pub struct EncodedIdentityScope {
    /// Source module whose typed scope record owns these bytes.
    pub source: String,
    /// Complete digest computed from these exact encoded bytes.
    pub digest: String,
    /// One payload allocation shared between the immutable scope and its publication readers.
    pub bytes: Arc<dyn AsRef<[u8]> + Send + Sync>,
}

impl EncodedIdentityScope {
    /// Borrow the exact record from its immutable owner, whether encoded here or lent by a mapped store range.
    pub fn as_slice(&self) -> &[u8] {
        self.bytes.as_ref().as_ref()
    }
}

impl std::ops::Deref for EncodedIdentityScope {
    type Target = [u8];

    /// Lend the payload without making its backing placement part of the record contract.
    fn deref(&self) -> &[u8] {
        self.as_slice()
    }
}

impl std::fmt::Debug for EncodedIdentityScope {
    /// Describe provenance and length without formatting or copying the payload.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("EncodedIdentityScope")
            .field("source", &self.source)
            .field("digest", &self.digest)
            .field("bytes", &self.as_slice().len())
            .finish()
    }
}

impl PartialEq for EncodedIdentityScope {
    /// Compare the same record regardless of how its immutable bytes are retained.
    fn eq(&self, other: &Self) -> bool {
        self.source == other.source && self.digest == other.digest && self.as_slice() == other.as_slice()
    }
}

impl Eq for EncodedIdentityScope {}

/// Native storage points to an unextended checked scope and one native table shared across distinct scopes.
#[derive(Clone, Debug)]
enum ScopeStorage {
    Checked(CheckedBindings),
    WithNative {
        checked: SharedIdentities,
        native: Arc<Bindings>,
        len: usize,
    },
}

impl Default for IdentityScope {
    /// Start with an unextended, empty checked scope.
    fn default() -> Self {
        Self::from(Bindings::new())
    }
}

impl From<Bindings> for IdentityScope {
    /// Move the checked bindings into a flat scope without copying their entries.
    fn from(checked: Bindings) -> Self {
        Self(ScopeStorage::Checked(CheckedBindings::from(checked)), OnceLock::new())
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
        Arc::new(Self(ScopeStorage::WithNative { checked, native, len }, OnceLock::new()))
    }

    /// Borrow source-selected checked layers without visiting any native bindings.
    fn checked_bindings(&self) -> &CheckedBindings {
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
        self.checked_bindings().iter(self.native_bindings().map(Arc::as_ref))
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
            ScopeStorage::Checked(checked) => checked
                .iter(None)
                .map(|(name, binding)| (name.clone(), binding.clone()))
                .collect(),
            ScopeStorage::WithNative { .. } => self
                .iter()
                .map(|(name, binding)| (name.clone(), binding.clone()))
                .collect(),
        }
    }

    /// Lend the original record only for its exact source owner. Extended or modified bindings have no such proof.
    pub fn encoded_scope(&self, source: &str) -> Option<&Arc<EncodedIdentityScope>> {
        self.1.get().filter(|record| record.source == source)
    }

    /// Lend the record to scope interning only after it has proved that the receiving immutable bindings are equal.
    /// Publication still checks the record's source independently through `encoded_scope`.
    pub(crate) fn retained_encoded_scope(&self) -> Option<&Arc<EncodedIdentityScope>> {
        self.1.get()
    }

    /// Keep a producer's or authenticated reader's exact encoded record with these unchanged bindings.
    /// A shared scope already belonging to another source keeps that owner; its caller still owns the new record.
    pub fn retain_encoded_scope(&self, record: Arc<EncodedIdentityScope>) {
        let _ = self.1.set(record);
    }

    /// Give an actual mutating consumer independent bindings, preserving the effective value it started from.
    pub fn make_mut(&mut self) -> &mut Bindings {
        self.1.take();
        Self::flatten_mut(&mut self.0)
    }

    /// Share a dependency scope and retain only this module's changes. Removed names hide base bindings; local
    /// bindings win over both layers. The caller has already established the complete checked meaning.
    pub fn overlay(base: impl Into<IdentityBase>, local: impl Into<PooledBindings>, removed: BTreeSet<String>) -> Self {
        Self(
            ScopeStorage::Checked(CheckedBindings::overlay(base.into(), local.into(), removed)),
            OnceLock::new(),
        )
    }

    /// Bind one checked name without copying the immutable dependency base or returning an unused prior payload.
    /// A write retires the encoded record; a native extension first preserves its effective contents in writable
    /// checked storage.
    pub fn insert(&mut self, name: String, identity: CanonicalSymbolId) {
        self.1.take();
        match &mut self.0 {
            ScopeStorage::Checked(checked) => checked.bind(name, identity),
            ScopeStorage::WithNative { .. } => {
                self.make_mut().insert(name, identity);
            }
        }
    }

    /// Lend a real mutating consumer a binding from an independent writable table. Read-only consumers use `get`
    /// so they never materialize shared entries; this unrestricted writer follows `make_mut`'s ownership boundary.
    pub fn get_mut(&mut self, name: &str) -> Option<&mut CanonicalSymbolId> {
        if !self.contains_key(name) {
            return None;
        }
        self.make_mut().get_mut(name)
    }

    /// Remove one checked binding, retaining a module-local removal instead of changing the dependency base.
    /// Return whether the spelling had a visible binding, retiring its encoded record after a successful removal.
    pub fn remove(&mut self, name: &str) -> bool {
        let removed = match &mut self.0 {
            ScopeStorage::Checked(checked) => checked.remove(name),
            ScopeStorage::WithNative { .. } => self.make_mut().remove(name).is_some(),
        };
        if removed {
            self.1.take();
        }
        removed
    }

    /// Restore a writable flat map only when mutation actually reaches a shared or extended scope.
    fn flatten_mut(storage: &mut ScopeStorage) -> &mut Bindings {
        match storage {
            ScopeStorage::Checked(checked) => checked.make_mut(),
            ScopeStorage::WithNative { checked, native, .. } => {
                let bindings: Bindings = checked
                    .checked_bindings()
                    .iter(Some(native))
                    .map(|(name, binding)| (name.clone(), binding.clone()))
                    .collect();
                *storage = ScopeStorage::Checked(CheckedBindings::from(bindings));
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
            (ScopeStorage::Checked(left), ScopeStorage::Checked(right)) => {
                left.len() == right.len() && left.iter(None).eq(right.iter(None))
            }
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

impl PartialEq<Bindings> for IdentityScope {
    /// Keep value comparisons independent of sharing, including the checker's independent flat-map oracle.
    fn eq(&self, other: &Bindings) -> bool {
        self.len() == other.len() && self.iter().eq(other.iter())
    }
}

impl PartialEq<IdentityScope> for Bindings {
    /// Compare a flat test oracle with the effective ordered scope.
    fn eq(&self, other: &IdentityScope) -> bool {
        other == self
    }
}

impl FromIterator<(String, CanonicalSymbolId)> for IdentityScope {
    /// Move independently produced bindings into a checked scope.
    fn from_iter<I: IntoIterator<Item = (String, CanonicalSymbolId)>>(iter: I) -> Self {
        Self::from(iter.into_iter().collect::<Bindings>())
    }
}

/// A borrowed sorted layer, retaining the original flat representation for replay and shared rows for checking.
pub(super) enum BindingIter<'a> {
    Flat(btree_map::Iter<'a, String, CanonicalSymbolId>),
    Pooled(pooled::PooledBindingIter<'a>),
}

impl<'a> Iterator for BindingIter<'a> {
    type Item = (&'a String, &'a CanonicalSymbolId);

    /// Read the next original payload without copying, allocating or constructing an adapter map.
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Flat(iter) => iter.next(),
            Self::Pooled(iter) => iter.next(),
        }
    }
}

/// Ordered iteration of local checked bindings, their shared base and optional native fallback.
pub struct IdentityBindings<'a> {
    checked: Peekable<BindingIter<'a>>,
    base: Option<Peekable<BindingIter<'a>>>,
    removed: Option<&'a BTreeSet<String>>,
    native: Option<Peekable<btree_map::Iter<'a, String, CanonicalSymbolId>>>,
}

impl<'a> IdentityBindings<'a> {
    /// Merge borrowed sorted layers directly; no reader allocates or reconstructs the complete map.
    fn new(
        checked: &'a Bindings,
        base: Option<&'a Bindings>,
        removed: Option<&'a BTreeSet<String>>,
        native: Option<&'a Bindings>,
    ) -> Self {
        Self::from_layers(
            BindingIter::Flat(checked.iter()),
            base.map(|bindings| BindingIter::Flat(bindings.iter())),
            removed,
            native,
        )
    }

    /// Merge pooled or flat layers through borrowed iterators, preserving their one sorted traversal.
    fn from_layers(
        checked: BindingIter<'a>,
        base: Option<BindingIter<'a>>,
        removed: Option<&'a BTreeSet<String>>,
        native: Option<&'a Bindings>,
    ) -> Self {
        Self {
            checked: checked.peekable(),
            base: base.map(Iterator::peekable),
            removed,
            native: native.map(|bindings| bindings.iter().peekable()),
        }
    }
}

impl<'a> Iterator for IdentityBindings<'a> {
    type Item = (&'a String, &'a CanonicalSymbolId);

    /// Visit each key once, with local precedence over base, then native. A hidden base key may still have a
    /// native fallback, exactly as if it were absent from the source scope.
    fn next(&mut self) -> Option<Self::Item> {
        if let Some(base) = &mut self.base {
            while base
                .peek()
                .is_some_and(|(name, _)| self.removed.is_some_and(|removed| removed.contains(*name)))
            {
                base.next();
            }
        }
        let local = self.checked.peek().copied();
        let base = self.base.as_mut().and_then(|base| base.peek().copied());
        let native = self.native.as_mut().and_then(|native| native.peek().copied());
        let selected = [local, base, native]
            .into_iter()
            .flatten()
            .min_by_key(|(name, _)| *name)?;
        if local.is_some_and(|(name, _)| name == selected.0) {
            self.checked.next();
        }
        if base.is_some_and(|(name, _)| name == selected.0) {
            self.base.as_mut()?.next();
        }
        if native.is_some_and(|(name, _)| name == selected.0) {
            self.native.as_mut()?.next();
        }
        Some(selected)
    }
}
