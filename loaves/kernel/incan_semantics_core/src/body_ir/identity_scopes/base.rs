//! Flat replay bindings and shared checked binding directories at one immutable scope boundary.

use super::{Arc, BindingIter, Bindings, CanonicalSymbolId, PooledBindings};

/// A checked scope's immutable baseline. Replay keeps its original flat allocation; current checking shares pooled
/// payloads even when distinct dependency sets have different baseline directories.
#[derive(Clone, Debug)]
pub enum IdentityBase {
    /// An independently decoded or explicitly materialized map.
    Flat(Arc<Bindings>),
    /// A dependency set's sorted directory of per-unit shared payloads.
    Pooled(Arc<PooledBindings>),
}

impl From<Arc<Bindings>> for IdentityBase {
    /// Adopt an immutable flat table without copying any entries.
    fn from(bindings: Arc<Bindings>) -> Self {
        Self::Flat(bindings)
    }
}

impl From<Arc<PooledBindings>> for IdentityBase {
    /// Retain the exact dependency-set directory with its existing shared rows.
    fn from(bindings: Arc<PooledBindings>) -> Self {
        Self::Pooled(bindings)
    }
}

impl IdentityBase {
    /// Borrow the exact binding from whichever representation already owns it.
    pub(super) fn get(&self, name: &str) -> Option<&CanonicalSymbolId> {
        match self {
            Self::Flat(map) => map.get(name),
            Self::Pooled(rows) => rows.get(name),
        }
    }

    /// Read the immutable directory size without materializing another table.
    pub(super) fn len(&self) -> usize {
        match self {
            Self::Flat(map) => map.len(),
            Self::Pooled(rows) => rows.len(),
        }
    }

    /// Borrow sorted payloads directly from the baseline's original representation.
    pub(super) fn iter(&self) -> BindingIter<'_> {
        match self {
            Self::Flat(map) => BindingIter::Flat(map.iter()),
            Self::Pooled(rows) => BindingIter::Pooled(rows.iter()),
        }
    }

    /// Give an actual unrestricted writer an owned map. Read-only consumers never cross this boundary.
    pub(super) fn make_mut(&mut self) -> &mut Bindings {
        match self {
            Self::Flat(map) => Arc::make_mut(map),
            Self::Pooled(rows) => {
                let map = rows
                    .iter()
                    .map(|(name, identity)| (name.clone(), identity.clone()))
                    .collect();
                *self = Self::Flat(Arc::new(map));
                self.make_mut()
            }
        }
    }
}
