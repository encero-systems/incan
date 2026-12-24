//! Immutable dependency bindings and the additions, shadows and removals of one checked module.

use super::{Arc, BTreeSet, BindingIter, Bindings, CanonicalSymbolId, IdentityBase, IdentityBindings, PooledBindings};

/// One checked scope; cloning shares its base and copies only local handles and removed names.
#[derive(Clone)]
pub(super) struct CheckedBindings {
    base: IdentityBase,
    local: PooledBindings,
    removed: BTreeSet<String>,
    len: usize,
}

impl std::fmt::Debug for CheckedBindings {
    /// Show the effective bindings, so diagnostic dumps and structural comparisons cannot observe storage layers.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_map().entries(self.iter(None)).finish()
    }
}

impl From<Bindings> for CheckedBindings {
    /// Move an independently computed flat scope into its immutable owner.
    fn from(base: Bindings) -> Self {
        Self::overlay(
            IdentityBase::Flat(Arc::new(base)),
            PooledBindings::default(),
            BTreeSet::new(),
        )
    }
}

impl CheckedBindings {
    /// Count effective keys once, retaining no duplicate binding from the base.
    pub(super) fn overlay(base: IdentityBase, local: PooledBindings, removed: BTreeSet<String>) -> Self {
        let hidden = removed.iter().filter(|name| base.get(name).is_some()).count();
        let added = local
            .keys()
            .filter(|name| removed.contains(*name) || base.get(name).is_none())
            .count();
        let len = base.len() - hidden + added;
        Self {
            base,
            local,
            removed,
            len,
        }
    }

    /// Borrow the binding that the checked source scope selected.
    pub(super) fn get(&self, name: &str) -> Option<&CanonicalSymbolId> {
        self.local
            .get(name)
            .or_else(|| (!self.removed.contains(name)).then(|| self.base.get(name)).flatten())
    }

    /// Whether a checked spelling is bound in either visible layer.
    pub(super) fn contains_key(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    /// Read the effective size without scanning bindings.
    pub(super) fn len(&self) -> usize {
        if self.local.is_empty() && self.removed.is_empty() {
            self.base.len()
        } else {
            self.len
        }
    }

    /// Merge sorted borrowed entries with an optional lower-precedence native table.
    pub(super) fn iter<'a>(&'a self, native: Option<&'a Bindings>) -> IdentityBindings<'a> {
        IdentityBindings::from_layers(
            BindingIter::Pooled(self.local.iter()),
            Some(self.base.iter()),
            Some(&self.removed),
            native,
        )
    }

    /// Bind a genuine change locally without copying a previous immutable payload for an unused return value.
    pub(super) fn bind(&mut self, name: String, identity: CanonicalSymbolId) {
        self.len = self.len();
        if self.get(&name).is_none() {
            self.len += 1;
        }
        if self.base.get(&name) == Some(&identity) {
            self.local.remove(&name);
            self.removed.remove(&name);
        } else if self.local.get(&name) != Some(&identity) {
            self.local.bind(name, identity);
        }
    }

    /// Remove one visible spelling without copying its payload; return whether a binding was visible.
    pub(super) fn remove(&mut self, name: &str) -> bool {
        self.len = self.len();
        let present = self.get(name).is_some();
        self.local.remove(name);
        if present {
            self.len -= 1;
        }
        if self.base.get(name).is_some() {
            self.removed.insert(name.to_owned());
        }
        present
    }

    /// Materialize only for an API that actually requires unrestricted map mutation.
    pub(super) fn make_mut(&mut self) -> &mut Bindings {
        if !self.local.is_empty() || !self.removed.is_empty() {
            let bindings: Bindings = self
                .iter(None)
                .map(|(name, identity)| (name.clone(), identity.clone()))
                .collect();
            *self = Self::from(bindings);
        }
        self.base.make_mut()
    }
}
