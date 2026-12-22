//! Qualified spellings indexed by the same selected declaration equality as the owning identity inventory.

use incan_semantics_core::body_ir::{NominalBindingPool, PooledBindings};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use super::{PublicLibraryTypeIdentity, split_canonical_public_library_type_name};
use crate::nominal_inventory::NominalInventory;

type Names = Arc<BTreeSet<String>>;

/// One declaration's qualified routes, grouped without copying their layouts.
#[derive(Clone, Debug, Default)]
struct Bindings(HashMap<PublicLibraryTypeIdentity, Names>);

impl Bindings {
    /// Record a qualified spelling, copying its identity only for the first route of that declaration.
    fn insert(&mut self, name: String, identity: &PublicLibraryTypeIdentity) {
        if let Some(names) = self.0.get_mut(identity) {
            Arc::make_mut(names).insert(name);
        } else {
            self.0.insert(identity.clone(), Arc::new(BTreeSet::from([name])));
        }
    }

    /// Forget a local route before its identity changes; immutable dependency routes are checked against visible rows.
    fn remove(&mut self, name: &str, identity: &PublicLibraryTypeIdentity) {
        let empty = self.0.get_mut(identity).is_some_and(|names| {
            Arc::make_mut(names).remove(name);
            names.is_empty()
        });
        if empty {
            self.0.remove(identity);
        }
    }
}

/// One immutable compiled dependency inventory and its reverse directory, constructed once for all its readers.
#[derive(Debug, Default)]
pub(in crate::typechecker) struct IdentityBase {
    pub(super) rows: Arc<HashMap<String, PublicLibraryTypeIdentity>>,
    bindings: OnceLock<Bindings>,
    /// Exact nominal baseline for this immutable admitted inventory; module snapshots retain shared handles.
    nominal_scope: OnceLock<Arc<PooledBindings>>,
}

impl IdentityBase {
    /// Move the builder's rows into the shared owner; the first semantic reader builds its directory.
    pub(super) fn new(rows: HashMap<String, PublicLibraryTypeIdentity>) -> Self {
        Self {
            rows: Arc::new(rows),
            bindings: OnceLock::new(),
            nominal_scope: OnceLock::new(),
        }
    }

    /// Prepare the immutable nominal baseline once for this exact admitted dependency inventory. Module scopes
    /// keep only deviations; neither names nor declaration payloads are copied for their common entries.
    pub(super) fn nominal_scope(&self, pool: &NominalBindingPool) -> Arc<PooledBindings> {
        use std::borrow::Cow;

        Arc::clone(self.nominal_scope.get_or_init(|| {
            let mut bindings = self
                .rows
                .iter()
                .filter_map(|(name, row)| Some((Cow::Borrowed(name.as_str()), row.canonical.as_ref()?)))
                .collect::<BTreeMap<_, _>>();
            let carriers = bindings
                .values()
                .filter_map(|identity| {
                    incan_semantics_core::body_ir::nominal_carrier_key(identity)
                        .map(|name| (Cow::Owned(name), *identity))
                })
                .collect::<Vec<_>>();
            for (name, identity) in carriers {
                bindings.entry(name).or_insert(identity);
            }
            Arc::new(pool.collect(bindings.iter().map(|(name, identity)| (name.as_ref(), *identity))))
        }))
    }

    /// Read each qualified row once for this immutable base, independent of the number of consuming modules.
    fn bindings(&self) -> &Bindings {
        self.bindings.get_or_init(|| {
            let mut bindings = Bindings::default();
            for (name, identity) in self.rows.iter() {
                if split_canonical_public_library_type_name(name).is_some() {
                    bindings.insert(name.clone(), identity);
                }
            }
            bindings
        })
    }
}

/// A module's changed qualified rows. Mutations name their invalidations instead of rescanning dependency rows.
#[derive(Clone, Debug, Default)]
pub(super) struct Overlay {
    bindings: Bindings,
    pending: HashSet<String>,
}

impl Overlay {
    /// Remove an old local route before mutation and queue its eventual replacement, including get_mut changes.
    pub(super) fn changing(&mut self, name: &str, previous: Option<&PublicLibraryTypeIdentity>) {
        if split_canonical_public_library_type_name(name).is_none() {
            return;
        }
        if let Some(previous) = previous {
            self.bindings.remove(name, previous);
        }
        self.pending.insert(name.to_owned());
    }

    /// Read each changed route once, then release the directory borrow before the caller hydrates a layout.
    pub(super) fn names(
        &mut self,
        rows: &NominalInventory<PublicLibraryTypeIdentity>,
        identity: &PublicLibraryTypeIdentity,
    ) -> Option<Names> {
        for name in std::mem::take(&mut self.pending) {
            if let Some(current) = rows.get(&name) {
                self.bindings.insert(name, current);
            }
        }
        self.bindings.0.get(identity).map(Arc::clone)
    }
}

/// Query local routes before shared routes, validating overrides and removals against the owning visible inventory.
/// The owned local handle permits recursive semantic lookup while a candidate layout is hydrated.
pub(super) fn find<T>(
    rows: &NominalInventory<PublicLibraryTypeIdentity>,
    base: &IdentityBase,
    local: Option<Names>,
    identity: &PublicLibraryTypeIdentity,
    mut resolve: impl FnMut(&str) -> Option<T>,
) -> Option<T> {
    let local_names = local.as_deref();
    let shared = base.bindings().0.get(identity);
    local_names
        .into_iter()
        .flatten()
        .chain(
            shared
                .into_iter()
                .flat_map(|names| names.iter())
                .filter(|name| !local_names.is_some_and(|local| local.contains(*name))),
        )
        .filter(|name| rows.get(name).is_some_and(|current| current == identity))
        .find_map(|name| resolve(name))
}
