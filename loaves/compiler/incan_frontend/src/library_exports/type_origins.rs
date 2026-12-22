//! Accepted foreign origins stored once per publication and shared by compact module views.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use crate::library_manifest::{NominalTypeOriginExport, TypeOriginLookup};
use crate::loaf_index::LoafIdentity;
use crate::typechecker::PublicLibraryTypeIdentity;
use incan_semantics_core::CanonicalSymbolId;

/// One accepted name and origin, shared by every module that binds them alike.
#[derive(Debug, PartialEq, Eq)]
struct OriginRow {
    name: String,
    origin: NominalTypeOriginExport,
}

/// A module's complete accepted origins in name order. Cloning the outer shared export view retains these rows;
/// the last view and publication owner release each payload. No source binding is resolved through this table.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CheckedTypeOrigins(Box<[Arc<OriginRow>]>);

/// Origin rows indexed by borrowed complete identities, so no lookup formats or copies an artifact key.
type ProviderRows = BTreeMap<LoafIdentity, BTreeMap<CanonicalSymbolId, Arc<OriginRow>>>;

/// Equal accepted bindings of the modules being published share one origin payload. The complete key is the name,
/// selected provider instance and canonical declaration; the existing identity equality includes version, digest
/// and feature projection. This owner exists for one publication, with no cross-request state or invalidation rule.
#[derive(Default)]
pub struct CheckedTypeOriginPool(HashMap<String, ProviderRows>);

impl CheckedTypeOriginPool {
    /// Let the storage proof verify that a module without export consumers retained no origin rows.
    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Reuse an equal accepted value or project it once. Missing or unadmitted bindings are never retained, so a
    /// later module can supply new evidence without a negative entry hiding it.
    fn binding(&mut self, name: &str, identity: &PublicLibraryTypeIdentity) -> Option<Arc<OriginRow>> {
        let (provider, canonical) = identity.nominal_origin_inputs()?;
        if let Some(held) = self
            .0
            .get(name)
            .and_then(|rows| rows.get(provider))
            .and_then(|rows| rows.get(canonical))
        {
            return Some(Arc::clone(held));
        }
        let origin = identity.nominal_origin()?;
        let row = Arc::new(OriginRow {
            name: name.to_owned(),
            origin,
        });
        self.0
            .entry(name.to_owned())
            .or_default()
            .entry(provider.clone())
            .or_default()
            .insert(canonical.clone(), Arc::clone(&row));
        Some(row)
    }

    /// Read each current binding once, then order only its shared handles. Each module owns an exact-length row
    /// directory; neither map capacity nor duplicate name/provider payloads survive in its snapshot.
    pub(crate) fn collect<'a>(
        &mut self,
        bindings: impl Iterator<Item = (&'a String, &'a PublicLibraryTypeIdentity)>,
    ) -> CheckedTypeOrigins {
        let mut rows = bindings
            .filter_map(|(name, identity)| self.binding(name, identity))
            .collect::<Vec<_>>();
        rows.sort_unstable_by(|left, right| left.name.cmp(&right.name));
        CheckedTypeOrigins(rows.into_boxed_slice())
    }
}

impl CheckedTypeOrigins {
    /// Borrow the exact origin selected by the declaring module, without resolving a consumer name.
    pub fn get(&self, name: &str) -> Option<&NominalTypeOriginExport> {
        self.0
            .binary_search_by(|row| row.name.as_str().cmp(name))
            .ok()
            .map(|index| &self.0[index].origin)
    }

    /// Visit every accepted name and origin in the same order as the original B-tree map.
    pub fn iter(&self) -> impl Iterator<Item = (&String, &NominalTypeOriginExport)> {
        self.0.iter().map(|row| (&row.name, &row.origin))
    }

    /// Borrow every accepted origin in name order without copying its payload.
    pub fn values(&self) -> impl Iterator<Item = &NominalTypeOriginExport> {
        self.0.iter().map(|row| &row.origin)
    }

    /// Whether this module has no admitted foreign origin.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl From<BTreeMap<String, NominalTypeOriginExport>> for CheckedTypeOrigins {
    /// Move an authenticated replay's already ordered origins into the same compact view as checked modules.
    fn from(rows: BTreeMap<String, NominalTypeOriginExport>) -> Self {
        Self(
            rows.into_iter()
                .map(|(name, origin)| Arc::new(OriginRow { name, origin }))
                .collect(),
        )
    }
}

impl TypeOriginLookup for CheckedTypeOrigins {
    /// Copy an origin only when its public leaf needs an owned record, as the original map contract requires.
    fn type_origin(&self, name: &str) -> Option<NominalTypeOriginExport> {
        self.get(name).cloned()
    }
}
