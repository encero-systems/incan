//! A restored dependency interface admits the compiled types it names under the provider instances this build selects.

use std::sync::Arc;

use super::ModuleDependencyInterface;
use crate::loaf_index::{LoafIdentity, LoafIndex};
use crate::typechecker::PublicLibraryTypeIdentity;

impl ModuleDependencyInterface {
    /// These tables with each compiled type's provider instance replaced by the one `loaves` selects now.
    ///
    /// A checked namespace is reused per declaration span, so the Loaf behind one of its compiled types may have been
    /// rebuilt since the namespace was recorded. The recorded instance would then not compare with the consumer's own
    /// imports of the same type (#3581). A type the index no longer publishes keeps its recorded instance. The same
    /// tables are shared when no instance differs.
    pub fn rebound_to(self: &Arc<Self>, loaves: &LoafIndex) -> Arc<Self> {
        let rebound = self
            .public_library_type_identities
            .iter()
            .filter_map(|(name, identity)| Some((name.clone(), identity.provider_in(loaves)?.clone())))
            .collect::<Vec<_>>();
        if rebound.is_empty() {
            return Arc::clone(self);
        }
        let mut identities = self.public_library_type_identities.as_ref().clone();
        for (name, provider) in rebound {
            if let Some(identity) = identities.get_mut(&name) {
                identity.selected_provider = Some(provider);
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
    /// The instance `loaves` selects for this type's declaration, when the type names a provider instance and the
    /// index selects a different one.
    fn provider_in<'index>(&self, loaves: &'index LoafIndex) -> Option<&'index LoafIdentity> {
        let recorded = self.selected_provider.as_ref()?;
        let entry = match self.canonical.as_ref() {
            Some(canonical) => loaves.declaring_loaf(canonical),
            None => loaves.entry(&self.dependency_key),
        }?;
        (entry.artifact.identity != *recorded).then_some(&entry.artifact.identity)
    }
}
