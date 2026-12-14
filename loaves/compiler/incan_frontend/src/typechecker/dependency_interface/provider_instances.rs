//! A restored dependency interface admits the compiled types it names under the provider instances this build selects.

use std::sync::Arc;

use incan_semantics_core::{CanonicalSymbolId, SymbolOrigin};

use super::ModuleDependencyInterface;
use crate::loaf_index::{LoafIdentity, LoafIndex};
use crate::typechecker::PublicLibraryTypeIdentity;

impl ModuleDependencyInterface {
    /// Install the selected provider instance and declaration position for each retained compiled type.
    ///
    /// A retained namespace can outlive a provider rebuild or a move of an imported nominal within its module.
    /// Resolve the stable declaration in this request's admitted Loaf before installing its positioned identity.
    /// Types no longer published keep their recorded binding. An unchanged installation shares the original tables.
    pub fn rebound_to(self: &Arc<Self>, loaves: &LoafIndex) -> Arc<Self> {
        let rebound = self
            .public_library_type_identities
            .iter()
            .filter_map(|(name, identity)| Some((name, identity.binding_in(loaves)?)))
            .collect::<Vec<_>>();
        if rebound.is_empty() {
            return Arc::clone(self);
        }
        let mut identities = self.public_library_type_identities.as_ref().clone();
        for (name, (provider, moved)) in rebound {
            if let Some(identity) = identities.get_mut(name) {
                identity.selected_provider = Some(provider.clone());
                if let Some(canonical) = moved {
                    identity.canonical = Some(canonical);
                }
            }
        }
        Arc::new(Self {
            public_library_type_identities: Arc::new(identities),
            snapshot: std::sync::OnceLock::new(),
            ..self.as_ref().clone()
        })
    }
}

impl PublicLibraryTypeIdentity {
    /// Resolve a changed binding under its declaring package. Legacy bindings keep their dependency-local route.
    fn binding_in<'index>(
        &self,
        loaves: &'index LoafIndex,
    ) -> Option<(&'index LoafIdentity, Option<CanonicalSymbolId>)> {
        let recorded = self.selected_provider.as_ref()?;
        let Some(canonical) = &self.canonical else {
            let current = &loaves.entry(&self.dependency_key)?.artifact.identity;
            return (current != recorded).then_some((current, None));
        };
        let SymbolOrigin::Package { library, .. } = &canonical.origin else {
            return None;
        };
        let mut artifacts = loaves
            .package_names()
            .filter(|(_, name)| *name == library)
            .filter_map(|(key, _)| loaves.entry(key).map(|entry| &entry.artifact));
        let artifact = artifacts.next()?;
        if artifact.identity == *recorded || artifacts.any(|other| other.identity != artifact.identity) {
            return None;
        }
        let graph = &artifact.manifest.contract_metadata.identity_graph;
        let selected = graph.retained_type_declaration(canonical)?;
        let moved = if selected.represents(canonical) {
            None
        } else {
            Some(selected.hydrate()?)
        };
        Some((&artifact.identity, moved))
    }
}
