//! Stable identities and direct executable dependencies of a baked declaration.

use std::collections::{BTreeMap, BTreeSet};

use incan_semantics_core::executable_representation::ExecutableDeclarationFacts;
use incan_semantics_core::stable_identity::{DeclarationSignature, StableDeclarationId};
use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, SemanticSourceTargetKind, SymbolOrigin};
use internal_models_native::library_declaration_rows::{LibraryDeclarationKey, LibraryDeclarationKind};

use super::compiler_records::{AuthoredDeclarationSources, AuthoredSource};
use super::declaration_records::{DeclarationSource, qualified_name};
use super::{ExportIdentityKind, LibraryManifest};
use crate::api_metadata::{ApiDeclaration, CheckedApiMetadataPackage};

type ApiSource<'a> = (&'a [String], &'a str, HirSourceSpan);

/// A producer's checked identities, root spellings, and consumer-visible executable closure.
pub(super) struct DeclarationFacts<'a> {
    library: &'a str,
    keys: BTreeMap<CanonicalSymbolId, LibraryDeclarationKey>,
    roots: BTreeMap<LibraryDeclarationKind, BTreeMap<&'a str, Vec<CanonicalSymbolId>>>,
    rust_aliases: BTreeMap<&'a str, &'a LibraryDeclarationKey>,
    api: BTreeMap<ApiSource<'a>, &'a ApiDeclaration>,
    executable: Option<&'a BTreeMap<CanonicalSymbolId, ExecutableDeclarationFacts>>,
    authored: Option<&'a AuthoredDeclarationSources>,
}

impl<'a> DeclarationFacts<'a> {
    /// Resolve checked declaration identities before writing records, retaining source signatures for overloads.
    pub(super) fn new(
        manifest: &'a LibraryManifest,
        api: Option<&'a CheckedApiMetadataPackage>,
        executable: Option<&'a BTreeMap<CanonicalSymbolId, ExecutableDeclarationFacts>>,
        authored: Option<&'a AuthoredDeclarationSources>,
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
            library: &manifest.name,
            keys,
            roots,
            rust_aliases: rust_alias_targets(manifest),
            api: api_source_index(api),
            executable,
            authored,
        }
    }

    /// Bind an exact public root or leave an ambiguous export to its checked public signature.
    pub(super) fn root(&self, kind: LibraryDeclarationKind, name: &str) -> Option<&CanonicalSymbolId> {
        let [identity] = self.roots.get(&kind)?.get(name)?.as_slice() else {
            return None;
        };
        Some(identity)
    }

    /// Locate the selected checked source module, using the same stable root spelling as its API declarations.
    pub(super) fn authored_source(&self, module: &[String]) -> Option<&AuthoredSource> {
        let sources = self.authored?;
        sources.get(module).or_else(|| {
            let path = crate::module::canonicalize_library_declaration_module_path(module);
            sources.get(&path)
        })
    }

    /// Require every captured API declaration to have one admitted authored file.
    pub(super) fn api_source(&self, module: &[String]) -> Result<Option<&AuthoredSource>, super::LibraryManifestError> {
        let source = self.authored_source(module);
        if self.authored.is_some() && source.is_none() {
            return Err(super::LibraryManifestError::Invalid(format!(
                "checked declaration module {} has no authored source receipt",
                module.join("::")
            )));
        }
        Ok(source)
    }

    /// The authored input of the defining file, independent of the declaration's exported spelling.
    pub(super) fn identity_source(&self, identity: &CanonicalSymbolId) -> Option<&AuthoredSource> {
        let SymbolOrigin::Package { module_path, .. } = &identity.origin else {
            return None;
        };
        self.authored_source(module_path)
    }

    /// Resolve a checked Incan re-export to the exact Rust definition that won its original lookup.
    pub(super) fn rust_alias(&self, name: &str) -> Option<&LibraryDeclarationKey> {
        self.rust_aliases.get(name).copied()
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

    /// Find this library's non-root definitions from its public API and executable closure in stable key order.
    /// References to foreign definitions keep their original keys and are resolved in their own library.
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
            .keys
            .keys()
            .chain(self.executable.into_iter().flat_map(|rows| rows.keys()))
            .filter_map(|identity| {
                if roots.contains(identity)
                    || !matches!(&identity.origin, SymbolOrigin::Package { library, .. } if library == self.library)
                {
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

    /// Borrow the declaration matching the producer's exact overload anchor and owning module.
    pub(super) fn api_declaration(&self, identity: &CanonicalSymbolId) -> Option<&ApiDeclaration> {
        let SymbolOrigin::Package { module_path, .. } = &identity.origin else {
            return None;
        };
        self.api
            .get(&(
                module_path.as_slice(),
                identity.declaration_name.as_str(),
                identity.declaration_span,
            ))
            .copied()
    }

    /// Connect authored spellings to the existing root and scoped rows. Non-exported declarations already kept
    /// in the checked API receive a stable module-local address for deferred type and alias reads.
    pub(super) fn sources(
        &self,
    ) -> (
        BTreeMap<String, Vec<DeclarationSource>>,
        Vec<(LibraryDeclarationKey, &'a [String], &'a ApiDeclaration)>,
    ) {
        let authored = self
            .keys
            .iter()
            .filter_map(|(identity, key)| {
                let SymbolOrigin::Package { library, module_path } = &identity.origin else {
                    return None;
                };
                (library == self.library).then_some((
                    (
                        module_path.as_slice(),
                        identity.declaration_name.as_str(),
                        identity.declaration_span,
                    ),
                    (identity, key),
                ))
            })
            .collect::<BTreeMap<_, _>>();
        let roots = self
            .roots
            .iter()
            .flat_map(|(kind, names)| {
                names.iter().filter_map(move |(&name, identities)| {
                    let [identity] = identities.as_slice() else { return None };
                    Some((identity, (*kind, name)))
                })
            })
            .collect::<BTreeMap<_, _>>();
        let mut sources = BTreeMap::<String, Vec<DeclarationSource>>::new();
        let mut additional = Vec::new();
        for (&(module, name, span), &declaration) in &self.api {
            let qualified = qualified_name(module, name);
            let ordinal = sources.entry(qualified.clone()).or_default();
            let kind = api_kind(declaration);
            let source = if let Some((identity, key)) = authored.get(&(module, name, span)) {
                if let Some(&(root_kind, root_name)) = roots.get(identity)
                    && root_kind == kind
                {
                    DeclarationSource::Root {
                        kind,
                        name: root_name.to_owned(),
                    }
                } else {
                    DeclarationSource::Scoped((*key).clone())
                }
            } else {
                let key = LibraryDeclarationKey {
                    kind,
                    identity: format!("{}::{qualified}|source:{}", self.library, ordinal.len()),
                };
                additional.push((key.clone(), module, declaration));
                DeclarationSource::Scoped(key)
            };
            ordinal.push(source);
        }
        (sources, additional)
    }
}

/// Select the matching language-neutral model for an authored checked declaration.
fn api_kind(declaration: &ApiDeclaration) -> LibraryDeclarationKind {
    match declaration {
        ApiDeclaration::Alias(_) => LibraryDeclarationKind::Alias,
        ApiDeclaration::Class(_) => LibraryDeclarationKind::Class,
        ApiDeclaration::Const(_) => LibraryDeclarationKind::Const,
        ApiDeclaration::Enum(_) => LibraryDeclarationKind::Enum,
        ApiDeclaration::Function(_) => LibraryDeclarationKind::Function,
        ApiDeclaration::Model(_) => LibraryDeclarationKind::Model,
        ApiDeclaration::Newtype(_) => LibraryDeclarationKind::Newtype,
        ApiDeclaration::Partial(_) => LibraryDeclarationKind::Partial,
        ApiDeclaration::Static(_) => LibraryDeclarationKind::Static,
        ApiDeclaration::Trait(_) => LibraryDeclarationKind::Trait,
        ApiDeclaration::TypeAlias(_) => LibraryDeclarationKind::TypeAlias,
    }
}

/// Borrow the rustc declaration witnesses already selected during checking for authored Rust re-exports.
fn rust_alias_targets(manifest: &LibraryManifest) -> BTreeMap<&str, &LibraryDeclarationKey> {
    let Some(abi) = &manifest.rust_abi else {
        return BTreeMap::new();
    };
    manifest
        .exports
        .aliases
        .iter()
        .filter_map(|alias| {
            let (root, path) = alias.target_path.split_first()?;
            if root != "rust" {
                return None;
            }
            let definition = &abi.declarations.get(&path.join("::"))?.definition;
            Some((alias.name.as_str(), definition))
        })
        .collect()
}

/// Index the documentation-free checked declarations once so a scoped export opens only its original shape.
fn api_source_index(api: Option<&CheckedApiMetadataPackage>) -> BTreeMap<ApiSource<'_>, &ApiDeclaration> {
    api.into_iter()
        .flat_map(|package| &package.modules)
        .flat_map(|module| {
            module.declarations.iter().map(|declaration| {
                (
                    (
                        module.module_path.as_slice(),
                        declaration.name(),
                        declaration_span(declaration),
                    ),
                    declaration,
                )
            })
        })
        .collect()
}

/// Resolve the declaration's source anchor without comparing its name to an overload's signature.
fn declaration_span(declaration: &ApiDeclaration) -> HirSourceSpan {
    match declaration {
        ApiDeclaration::Function(item) => item.anchor.span,
        ApiDeclaration::Model(item) => item.anchor.span,
        ApiDeclaration::Class(item) => item.anchor.span,
        ApiDeclaration::Trait(item) => item.anchor.span,
        ApiDeclaration::Enum(item) => item.anchor.span,
        ApiDeclaration::Newtype(item) => item.anchor.span,
        ApiDeclaration::TypeAlias(item) => item.anchor.span,
        ApiDeclaration::Const(item) => item.anchor.span,
        ApiDeclaration::Static(item) => item.anchor.span,
        ApiDeclaration::Alias(item) => item.anchor.span,
        ApiDeclaration::Partial(item) => item.anchor.span,
    }
}

/// Only compiler-owned library declarations produce Incan record identities.
pub(crate) fn declaration_key(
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
