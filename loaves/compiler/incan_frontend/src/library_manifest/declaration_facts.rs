//! Stable identities and direct executable dependencies of a baked declaration.

use std::collections::{BTreeMap, BTreeSet};

use incan_semantics_core::executable_representation::ExecutableDeclarationFacts;
use incan_semantics_core::stable_identity::{DeclarationSignature, StableDeclarationId};
use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind, SymbolOrigin};
use internal_models_native::library_declaration_rows::{LibraryDeclarationKey, LibraryDeclarationKind};

use super::{ExportIdentityKind, LibraryManifest};

/// A producer's checked identities, root spellings, and consumer-visible executable closure.
pub(super) struct DeclarationFacts<'a> {
    keys: BTreeMap<CanonicalSymbolId, LibraryDeclarationKey>,
    roots: BTreeMap<LibraryDeclarationKind, BTreeMap<&'a str, Vec<CanonicalSymbolId>>>,
    executable: Option<&'a BTreeMap<CanonicalSymbolId, ExecutableDeclarationFacts>>,
}

impl<'a> DeclarationFacts<'a> {
    /// Resolve checked declaration identities before writing records, retaining source signatures for overloads.
    pub(super) fn new(
        manifest: &'a LibraryManifest,
        executable: Option<&'a BTreeMap<CanonicalSymbolId, ExecutableDeclarationFacts>>,
    ) -> Self {
        let mut keys = BTreeMap::new();
        let mut roots = BTreeMap::<_, BTreeMap<_, Vec<_>>>::new();
        for export in &manifest.contract_metadata.identity_graph.exports {
            let Some(canonical) = export.canonical.as_ref().and_then(|identity| identity.hydrate()) else {
                continue;
            };
            if let Some(key) = declaration_key(&canonical, export.source_signature.clone()) {
                keys.insert(canonical.clone(), key);
            }
            if export.public_path.len() == 2 {
                roots
                    .entry(export_kind(export.kind))
                    .or_default()
                    .entry(export.public_name.as_str())
                    .or_default()
                    .push(canonical);
            }
        }
        Self {
            keys,
            roots,
            executable,
        }
    }

    /// Bind an exact public root or leave an ambiguous export to its checked public signature.
    pub(super) fn root(&self, kind: LibraryDeclarationKind, name: &str) -> Option<&CanonicalSymbolId> {
        let [identity] = self.roots.get(&kind)?.get(name)?.as_slice() else {
            return None;
        };
        Some(identity)
    }

    /// Derive the stable key used by both a declaration and the references to it.
    pub(super) fn key(&self, identity: &CanonicalSymbolId) -> Option<LibraryDeclarationKey> {
        self.keys
            .get(identity)
            .cloned()
            .or_else(|| declaration_key(identity, None))
    }

    /// Return the record's checked dependencies and optional observable body digest.
    pub(super) fn selected(&self, identity: &CanonicalSymbolId) -> (Vec<LibraryDeclarationKey>, Option<Vec<u8>>) {
        let Some(facts) = self.executable.and_then(|rows| rows.get(identity)) else {
            return (Vec::new(), None);
        };
        (
            facts
                .requirements
                .iter()
                .filter_map(|requirement| self.key(requirement))
                .collect(),
            facts.body_digest.as_ref().map(|digest| digest.to_vec()),
        )
    }

    /// Find non-root owners reached by the executable closure in stable key order, without copying their bodies.
    pub(super) fn reached(&self) -> impl Iterator<Item = (LibraryDeclarationKey, &CanonicalSymbolId, bool)> {
        let roots: BTreeSet<_> = self
            .roots
            .iter()
            .flat_map(|(kind, names)| names.values().map(move |identities| (kind, identities)))
            .filter_map(|(kind, identities)| {
                let [identity] = identities.as_slice() else { return None };
                let key = self.key(identity)?;
                (*kind == key.kind).then_some(identity)
            })
            .collect();
        let mut reached = self
            .executable
            .into_iter()
            .flat_map(|rows| rows.keys())
            .filter_map(|identity| {
                if roots.contains(identity) {
                    return None;
                }
                let key = self.key(identity)?;
                Some((key, identity, self.keys.contains_key(identity)))
            })
            .collect::<Vec<_>>();
        reached.sort_unstable_by(|left, right| left.0.cmp(&right.0));
        reached.dedup_by(|left, right| left.0 == right.0);
        reached.into_iter()
    }
}

/// Only compiler-owned library declarations produce Incan record identities.
fn declaration_key(
    identity: &CanonicalSymbolId,
    signature: Option<DeclarationSignature>,
) -> Option<LibraryDeclarationKey> {
    if !matches!(identity.origin, SymbolOrigin::Package { .. }) {
        return None;
    }
    use LibraryDeclarationKind as Declaration;
    use SemanticSourceTargetKind as Source;
    let kind = match identity.kind {
        Source::Function | Source::Method | Source::Property => Declaration::Function,
        Source::Model => Declaration::Model,
        Source::Class => Declaration::Class,
        Source::Newtype | Source::Rusttype => Declaration::Newtype,
        Source::Enum => Declaration::Enum,
        Source::TypeAlias => Declaration::TypeAlias,
        Source::Partial => Declaration::Partial,
        Source::Trait => Declaration::Trait,
        Source::Const => Declaration::Const,
        Source::Static => Declaration::Static,
        _ => return None,
    };
    let id = StableDeclarationId::from_canonical(identity, signature, None)?;
    Some(LibraryDeclarationKey {
        kind,
        identity: id.render_compact(),
    })
}

/// Interpret an existing public root export under the shared declaration-kind contract.
fn export_kind(kind: ExportIdentityKind) -> LibraryDeclarationKind {
    match kind {
        ExportIdentityKind::Function => LibraryDeclarationKind::Function,
        ExportIdentityKind::Partial => LibraryDeclarationKind::Partial,
        ExportIdentityKind::Alias => LibraryDeclarationKind::Alias,
        ExportIdentityKind::TypeAlias => LibraryDeclarationKind::TypeAlias,
        ExportIdentityKind::Model => LibraryDeclarationKind::Model,
        ExportIdentityKind::Class => LibraryDeclarationKind::Class,
        ExportIdentityKind::Trait => LibraryDeclarationKind::Trait,
        ExportIdentityKind::Enum => LibraryDeclarationKind::Enum,
        ExportIdentityKind::Newtype => LibraryDeclarationKind::Newtype,
        ExportIdentityKind::Const => LibraryDeclarationKind::Const,
        ExportIdentityKind::Static => LibraryDeclarationKind::Static,
    }
}
