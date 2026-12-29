//! The library identity graph, export identities, canonical identity exports, and the Rust ABI record.

use super::{
    CanonicalSymbolId, CheckedApiMetadataPackage, CheckedNamedExport, Deserialize, ExportIdentities, HirSourceSpan,
    LibraryContractMetadata, LibraryManifestError, PartialTargetKindExport, RUST_ABI_SCHEMA_VERSION, RustItemMetadata,
    SemanticSourceTargetKind, Serialize, SymbolNamespace, SymbolOrigin, export_identity_from_checked,
};
use incan_semantics_core::stable_identity::DeclarationSignature;
use std::collections::{BTreeMap, HashMap};

use crate::rust_abi_cache::NativeDeclaration;

/// Serialized schema version for the public export identity graph.
pub const LIBRARY_IDENTITY_GRAPH_SCHEMA_VERSION: u32 = 2;

/// Identity-graph schema emitted before canonical symbol identities crossed compiled-library boundaries.
pub const LEGACY_LIBRARY_IDENTITY_GRAPH_SCHEMA_VERSION: u32 = 1;

/// Serializable semantic identity graph for exported library declarations.
///
/// The graph separates a public export's spelling from the declaration identity and projection it represents. Consumers
/// should consult this graph before falling back to short-name manifest lookup whenever aliases, reexports, partial
/// presets, decorators, generated helpers, or public package boundaries can observe the symbol.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryIdentityGraph {
    /// Version of the serialized identity graph payload.
    #[serde(default = "default_identity_graph_schema_version")]
    pub schema_version: u32,
    /// Public export entries keyed by public spelling, semantic source path, and projection metadata.
    #[serde(default)]
    pub exports: ExportIdentities,
}

impl Default for LibraryIdentityGraph {
    fn default() -> Self {
        Self {
            schema_version: LIBRARY_IDENTITY_GRAPH_SCHEMA_VERSION,
            exports: ExportIdentities::default(),
        }
    }
}

impl LibraryIdentityGraph {
    /// Build the serialized identity graph from checked public exports while preserving distinct overload identities.
    pub fn from_checked_exports(package_name: &str, exports: &[CheckedNamedExport]) -> Self {
        let mut graph = Self {
            schema_version: LIBRARY_IDENTITY_GRAPH_SCHEMA_VERSION,
            exports: exports
                .iter()
                .map(|export| export_identity_from_checked(package_name, export))
                .collect::<Vec<_>>()
                .into(),
        };
        graph.sort_and_deduplicate();
        graph
    }

    /// Extend the graph with declarations exposed through checked public module namespaces.
    ///
    /// `api.public_namespaces` owns the consumer-visible path, while `checked_modules` owns the compiler-selected
    /// declaration identities. Joining them by the namespace's exact source-module path avoids inferring identity from
    /// the public spelling and preserves overload, alias, and reexport targets independently.
    pub fn extend_checked_api_exports<E: AsRef<[CheckedNamedExport]>>(
        &mut self,
        package_name: &str,
        api: &CheckedApiMetadataPackage,
        checked_modules: &[(Vec<String>, E)],
    ) -> Result<(), LibraryManifestError> {
        let checked_modules = checked_modules
            .iter()
            .map(|(path, exports)| {
                let mut names = HashMap::<&str, Vec<&CheckedNamedExport>>::new();
                for export in exports.as_ref() {
                    names.entry(export.name.as_str()).or_default().push(export);
                }
                (path.as_slice(), names)
            })
            .collect::<HashMap<_, _>>();
        for namespace in &api.public_namespaces {
            for member in &namespace.members {
                let (source_name, source_module_path) = member.source_path.split_last().ok_or_else(|| {
                    LibraryManifestError::Invalid(format!(
                        "checked public namespace member `{}` has an empty source path",
                        member.name
                    ))
                })?;
                let module_exports = checked_modules.get(source_module_path).ok_or_else(|| {
                    LibraryManifestError::Invalid(format!(
                        "checked public namespace member `{}` refers to unknown source module `{}`",
                        member.name,
                        source_module_path.join(".")
                    ))
                })?;
                let matched = module_exports.get(source_name.as_str()).ok_or_else(|| {
                    LibraryManifestError::Invalid(format!(
                        "checked public namespace member `{}` has no checked export in source module `{}`",
                        member.name,
                        source_module_path.join(".")
                    ))
                })?;
                for export in matched {
                    let mut entry = export_identity_from_checked(package_name, export);
                    entry.public_name = member.name.clone();
                    entry.public_path = std::iter::once(package_name.to_string())
                        .chain(namespace.path.iter().cloned())
                        .chain(std::iter::once(member.name.clone()))
                        .collect();
                    self.exports.push(entry);
                }
            }
        }
        self.sort_and_deduplicate();
        Ok(())
    }

    /// Order exported identities deterministically and collapse entries publishing one declaration at one path.
    ///
    /// Two entries are the same export when they agree on where they are published and on which declaration they
    /// name. Being spelled differently does not make them distinct: a declaration reachable by more than one route --
    /// directly and through a facade, or republished into a parent namespace from two sibling modules -- yields one
    /// record per route, each carrying the path of the route it came from, and every one of them carries the same
    /// canonical identity. Keying deduplication on those spellings kept each route as its own entry, and the graph
    /// then failed its own duplicate-export check on a program that was perfectly valid.
    ///
    /// `source_path` still participates in the ordering so the surviving entry is chosen deterministically rather
    /// than by input order.
    fn sort_and_deduplicate(&mut self) {
        self.exports.sort_by(|left, right| {
            left.public_path
                .cmp(&right.public_path)
                .then(left.canonical.cmp(&right.canonical))
                .then(left.source_path.cmp(&right.source_path))
        });
        self.exports
            .dedup_by(|left, right| left.public_path == right.public_path && left.canonical == right.canonical);
    }

    /// Return whether the graph has no public export identities to serialize.
    pub fn is_empty(&self) -> bool {
        self.exports.is_empty()
    }

    /// The entries that publish this canonical declaration, at whichever public paths.
    pub(crate) fn entries_for_declaration<'a>(
        &'a self,
        canonical: &CanonicalSymbolId,
    ) -> impl Iterator<Item = &'a ExportIdentity> {
        self.exports.of_declaration(canonical)
    }

    /// The entries published at one exact package-visible path.
    pub(crate) fn entries_at_public_path(&self, public_path: &[String]) -> impl Iterator<Item = &ExportIdentity> {
        self.exports.at_path(public_path)
    }

    /// Whether the graph publishes this canonical declaration through any of its public paths.
    pub(crate) fn publishes(&self, canonical: &CanonicalSymbolId) -> bool {
        self.exports.of_declaration(canonical).next().is_some()
    }

    /// Resolve a retained type to the provider's current declaration. Module-level nominals have a stable identity
    /// independent of position. Other declaration forms retain exact matching. Multiple routes to the same
    /// declaration agree, while competing declarations cannot supply a binding.
    pub(crate) fn retained_type_declaration(&self, recorded: &CanonicalSymbolId) -> Option<&CanonicalIdentityExport> {
        let position_independent = matches!(
            recorded.kind,
            SemanticSourceTargetKind::Model
                | SemanticSourceTargetKind::Class
                | SemanticSourceTargetKind::Trait
                | SemanticSourceTargetKind::Enum
                | SemanticSourceTargetKind::Newtype
        );
        let mut candidates = self
            .exports
            .declared_as(&recorded.declaration_name)
            .filter_map(|export| export.canonical.as_ref())
            .filter(|identity| {
                if position_independent {
                    identity.represents_declaration(recorded)
                } else {
                    identity.represents(recorded)
                }
            });
        let selected = candidates.next()?;
        candidates.all(|candidate| candidate == selected).then_some(selected)
    }

    /// Whether a recorded identity names a declaration the graph still exports, but no longer at the recorded
    /// position: an edit moved it, or moved what precedes it. Same-named overloads count too, since a consumer that
    /// meets a moved declaration re-resolves it from source rather than choosing one here.
    pub(crate) fn moved_declaration(&self, recorded: &CanonicalSymbolId) -> bool {
        let mut declared = self
            .exports
            .declared_as(&recorded.declaration_name)
            .filter_map(|export| export.canonical.as_ref())
            .filter(|identity| identity.represents_declaration(recorded))
            .peekable();
        declared.peek().is_some() && !declared.any(|identity| identity.represents(recorded))
    }

    /// Return the declaring compiler's signature for this exact selected function, including overload provenance.
    pub fn function_source_signature(
        &self,
        canonical: &CanonicalSymbolId,
    ) -> Result<Option<&DeclarationSignature>, ()> {
        let mut signatures = self
            .exports
            .of_declaration(canonical)
            .filter_map(|export| export.source_signature.as_ref());
        let Some(selected) = signatures.next() else {
            return Ok(None);
        };
        if signatures.all(|signature| signature == selected) {
            Ok(Some(selected))
        } else {
            Err(())
        }
    }

    /// The shortest public path of a nominal type, breaking ties by the path's spelling.
    pub(crate) fn public_nominal(&self, canonical: &CanonicalSymbolId) -> Option<&ExportIdentity> {
        self.exports
            .of_declaration(canonical)
            .filter(|export| {
                matches!(
                    export.kind,
                    ExportIdentityKind::Model
                        | ExportIdentityKind::Class
                        | ExportIdentityKind::Enum
                        | ExportIdentityKind::Newtype
                )
            })
            .min_by(|left, right| {
                left.public_path
                    .len()
                    .cmp(&right.public_path.len())
                    .then(left.public_path.cmp(&right.public_path))
            })
    }

    /// Return the first identity entry for a public export name, which represents the shared projection for overload
    /// sets.
    pub fn entry_for_public_name(&self, name: &str) -> Option<&ExportIdentity> {
        self.exports.at_root(name).next()
    }

    /// Return every canonical overload identity published for one public function spelling, in declaration order.
    pub fn function_identities_for_public_name(&self, name: &str) -> Vec<Option<CanonicalSymbolId>> {
        self.exports
            .at_root(name)
            .filter(|entry| entry.kind == ExportIdentityKind::Function)
            .map(|entry| entry.canonical.as_ref().and_then(CanonicalIdentityExport::hydrate))
            .collect()
    }

    /// Return the one canonical identity published for a non-overloaded public spelling.
    ///
    /// Multiple distinct identities are ambiguous and therefore produce no aggregate identity. Overload consumers
    /// use [`Self::function_identities_for_public_name`] instead.
    pub fn canonical_for_public_name(&self, name: &str) -> Option<CanonicalSymbolId> {
        unique_canonical_identity(self.exports.at_root(name))
    }

    /// Return the one canonical identity published at one exact package-visible path.
    pub fn canonical_for_public_path(&self, public_path: &[String]) -> Option<CanonicalSymbolId> {
        unique_canonical_identity(self.exports.at_path(public_path))
    }

    /// Retain identities from the declaration source the checked namespace selected. A module's own member can
    /// precede a same-named child projection at one public path; its signature and identity must select the same
    /// source. Producers record declaration coordinates for direct and re-exported rows alike. Reexports without an
    /// exact source record retain the public path's existing ambiguity.
    pub fn identities_for_public_source_path(
        &self,
        public_path: &[String],
        source_path: &[String],
    ) -> Vec<Option<CanonicalSymbolId>> {
        let matches_source = |entry: &ExportIdentity| entry.source_path == source_path;
        let exact_source = self.exports.at_path(public_path).any(matches_source);
        self.exports
            .at_path(public_path)
            .filter(|entry| !exact_source || matches_source(entry))
            .map(|entry| entry.canonical.as_ref().and_then(CanonicalIdentityExport::hydrate))
            .collect()
    }

    /// Every distinct function identity published from one declaring source path, in graph order, whichever public
    /// paths expose it: the identities a consumer's call to that function can select.
    pub fn function_identities_for_source_path(&self, source_path: &[String]) -> Vec<CanonicalSymbolId> {
        distinct_canonical_identities(
            self.exports
                .from_source(source_path)
                .filter(|entry| entry.kind == ExportIdentityKind::Function),
        )
    }

    /// Return every canonical identity published at one exact package-visible path, in graph order.
    pub fn canonicals_at_public_path(&self, public_path: &[String]) -> Vec<CanonicalSymbolId> {
        distinct_canonical_identities(self.exports.at_path(public_path))
    }

    /// Return the source path of the declaration `canonical` identifies, as the declaration's direct entry publishes
    /// it.
    ///
    /// A declaration published at several paths -- its declaring module's namespace, a facade that re-exports it, the
    /// package root -- carries the same canonical identity at each of them, while each re-export entry's
    /// `source_path` names the hop it forwards through. Only a direct entry's `source_path` is the declaration's own.
    pub fn declaration_source_path(&self, canonical: &CanonicalSymbolId) -> Option<&[String]> {
        self.exports
            .declared_as(&canonical.declaration_name)
            .find(|entry| {
                entry.projection == ExportIdentityProjection::Direct
                    && entry
                        .canonical
                        .as_ref()
                        .is_some_and(|candidate| candidate.represents(canonical))
            })
            .map(|entry| entry.source_path.as_slice())
    }
}

/// Hydrate each distinct canonical identity of `entries` once, in their order.
fn distinct_canonical_identities<'a>(entries: impl Iterator<Item = &'a ExportIdentity>) -> Vec<CanonicalSymbolId> {
    let mut identities = Vec::new();
    for identity in entries.filter_map(|entry| entry.canonical.as_ref()?.hydrate()) {
        if !identities.contains(&identity) {
            identities.push(identity);
        }
    }
    identities
}

/// Return one unambiguous canonical export while hydrating only the identity that escapes the graph.
fn unique_canonical_identity<'a>(entries: impl Iterator<Item = &'a ExportIdentity>) -> Option<CanonicalSymbolId> {
    let mut candidates = entries
        .filter_map(|entry| entry.canonical.as_ref())
        .filter(|identity| identity.can_hydrate());
    let first = candidates.next()?;
    candidates
        .all(|candidate| candidate == first)
        .then(|| first.hydrate())
        .flatten()
}

/// Return the legacy identity graph schema version when deserializing manifests that predate the field.
pub(super) fn default_identity_graph_schema_version() -> u32 {
    LEGACY_LIBRARY_IDENTITY_GRAPH_SCHEMA_VERSION
}

/// Decode an omitted identity graph as the legacy schema that actually omitted the field.
pub(super) fn legacy_library_identity_graph() -> LibraryIdentityGraph {
    LibraryIdentityGraph {
        schema_version: LEGACY_LIBRARY_IDENTITY_GRAPH_SCHEMA_VERSION,
        exports: ExportIdentities::default(),
    }
}

/// Decode a manifest that omitted the whole contract-metadata envelope without claiming current identity facts.
pub(in crate::library_manifest) fn legacy_library_contract_metadata() -> LibraryContractMetadata {
    LibraryContractMetadata {
        identity_graph: legacy_library_identity_graph(),
        ..LibraryContractMetadata::default()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportIdentity {
    /// Name that consumers import from the public package surface.
    pub public_name: String,
    /// Package-qualified public path exposed by the `.incnlib` manifest.
    pub public_path: Vec<String>,
    /// Provider-local declaration path that owns the semantic identity.
    pub source_path: Vec<String>,
    /// Coarse export category used by consumers before reconstructing a full checked export surface.
    pub kind: ExportIdentityKind,
    /// Projection layered on top of `source_path`, such as a direct export, alias, reexport, or partial preset.
    pub projection: ExportIdentityProjection,
    /// Stable compiled-artifact representation of the declaration this public spelling resolves to.
    ///
    /// Schema-v1 manifests omitted this field. A v2 producer must provide it; a legacy consumer sees `None` and stays
    /// explicitly unproven rather than reconstructing identity from `source_path`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical: Option<CanonicalIdentityExport>,
    /// Source signature supplied by the checker for this canonical function, if the producer retained it.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "read_source_signature"
    )]
    pub source_signature: Option<DeclarationSignature>,
}

/// Validate the checked source-signature profile at the wire boundary shared with checked namespace records.
pub(crate) fn validate_source_signature(spelling: &str) -> Result<(), &'static str> {
    use incan_semantics_core::stable_identity::source_signature::SOURCE_SIGNATURE_PROFILE;

    let digest = spelling
        .strip_prefix(SOURCE_SIGNATURE_PROFILE)
        .and_then(|rest| rest.strip_prefix(":sha256:"))
        .ok_or("unknown callable declaration signature profile")?;
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err("invalid callable declaration signature digest");
    }
    Ok(())
}

/// Decode an optional signature and reject an unknown profile or malformed digest before accepting it.
fn read_source_signature<'de, D: serde::Deserializer<'de>>(
    reader: D,
) -> Result<Option<DeclarationSignature>, D::Error> {
    let signature = Option::<DeclarationSignature>::deserialize(reader)?;
    if let Some(signature) = &signature {
        validate_source_signature(signature.as_str()).map_err(serde::de::Error::custom)?;
    }
    Ok(signature)
}

/// Stable `.incnlib` representation of one compiler-owned canonical symbol identity.
///
/// This is deliberately not a serialized [`crate::symbols::SymbolId`], whose integer value is local to one
/// compiler process. Producer-local module origins are rebased to a package origin at publication, making equal
/// module paths from two compiled packages remain distinct in a consumer compilation.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CanonicalIdentityExport {
    pub namespace: CanonicalIdentityNamespaceExport,
    pub origin: CanonicalIdentityOriginExport,
    pub declaration_name: String,
    pub kind: String,
    pub declaration_span: CanonicalIdentitySpanExport,
}

impl CanonicalIdentityExport {
    /// Project a frontend identity into the stable compiled-package identity domain.
    pub fn from_canonical(package_name: &str, identity: &CanonicalSymbolId) -> Option<Self> {
        if identity.scope_discriminant.is_some() || matches!(identity.kind, SemanticSourceTargetKind::Other(_)) {
            return None;
        }
        let origin = match &identity.origin {
            SymbolOrigin::Module(module_path) => CanonicalIdentityOriginExport::Package {
                library: package_name.to_string(),
                module_path: module_path.clone(),
            },
            SymbolOrigin::Package { library, module_path } => CanonicalIdentityOriginExport::Package {
                library: library.clone(),
                module_path: module_path.clone(),
            },
            SymbolOrigin::RustCrate(path) => CanonicalIdentityOriginExport::RustCrate { path: path.clone() },
            SymbolOrigin::Builtin => CanonicalIdentityOriginExport::Builtin,
        };
        Some(Self {
            namespace: identity.namespace.into(),
            origin,
            declaration_name: identity.declaration_name.clone(),
            kind: identity.kind.as_str().to_string(),
            declaration_span: CanonicalIdentitySpanExport {
                start: u64::try_from(identity.declaration_span.start).ok()?,
                end: u64::try_from(identity.declaration_span.end).ok()?,
                expansion: identity.declaration_span.expansion,
            },
        })
    }

    /// Hydrate the compiler-owned identity represented by a validated manifest record.
    pub fn hydrate(&self) -> Option<CanonicalSymbolId> {
        let kind = SemanticSourceTargetKind::from_kind_str(&self.kind);
        if matches!(kind, SemanticSourceTargetKind::Other(_)) {
            return None;
        }
        let origin = match &self.origin {
            CanonicalIdentityOriginExport::Package { library, module_path } => SymbolOrigin::Package {
                library: library.clone(),
                module_path: module_path.clone(),
            },
            CanonicalIdentityOriginExport::RustCrate { path } => SymbolOrigin::RustCrate(path.clone()),
            CanonicalIdentityOriginExport::Builtin => SymbolOrigin::Builtin,
        };
        Some(CanonicalSymbolId {
            namespace: self.namespace.into(),
            origin,
            declaration_name: self.declaration_name.clone(),
            kind,
            scope_discriminant: None,
            declaration_span: HirSourceSpan::new(
                usize::try_from(self.declaration_span.start).ok()?,
                usize::try_from(self.declaration_span.end).ok()?,
            )
            .with_expansion(self.declaration_span.expansion),
        })
    }

    /// Return whether this wire identity can reconstruct a compiler identity on the current target.
    fn can_hydrate(&self) -> bool {
        !matches!(
            SemanticSourceTargetKind::from_kind_str(&self.kind),
            SemanticSourceTargetKind::Other(_)
        ) && usize::try_from(self.declaration_span.start).is_ok()
            && usize::try_from(self.declaration_span.end).is_ok()
    }

    /// Compare with a hydrated compiler identity without cloning the wire identity's strings or paths.
    pub(crate) fn represents(&self, identity: &CanonicalSymbolId) -> bool {
        let Ok(start) = u64::try_from(identity.declaration_span.start) else {
            return false;
        };
        let Ok(end) = u64::try_from(identity.declaration_span.end) else {
            return false;
        };
        self.represents_declaration(identity)
            && self.declaration_span.start == start
            && self.declaration_span.end == end
            && self.declaration_span.expansion == identity.declaration_span.expansion
    }

    /// Compare the stable declaration fields shared by a module-level nominal and its positioned export.
    /// Callable overloads also need a signature, and use the exact positioned comparison above.
    fn represents_declaration(&self, identity: &CanonicalSymbolId) -> bool {
        let origin_matches = match (&self.origin, &identity.origin) {
            (
                CanonicalIdentityOriginExport::Package { library, module_path },
                SymbolOrigin::Package {
                    library: candidate_library,
                    module_path: candidate_path,
                },
            ) => library == candidate_library && module_path == candidate_path,
            (CanonicalIdentityOriginExport::RustCrate { path }, SymbolOrigin::RustCrate(candidate)) => {
                path == candidate
            }
            (CanonicalIdentityOriginExport::Builtin, SymbolOrigin::Builtin) => true,
            _ => false,
        };
        SymbolNamespace::from(self.namespace) == identity.namespace
            && origin_matches
            && self.declaration_name == identity.declaration_name
            && self.kind == identity.kind.as_str()
            && identity.scope_discriminant.is_none()
    }
}

/// Stable namespace vocabulary for compiled canonical identities.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CanonicalIdentityNamespaceExport {
    OrdinaryLexical,
    Member,
    ModulePath,
}

impl From<SymbolNamespace> for CanonicalIdentityNamespaceExport {
    fn from(namespace: SymbolNamespace) -> Self {
        match namespace {
            SymbolNamespace::OrdinaryLexical => Self::OrdinaryLexical,
            SymbolNamespace::Member => Self::Member,
            SymbolNamespace::ModulePath => Self::ModulePath,
        }
    }
}

impl From<CanonicalIdentityNamespaceExport> for SymbolNamespace {
    fn from(namespace: CanonicalIdentityNamespaceExport) -> Self {
        match namespace {
            CanonicalIdentityNamespaceExport::OrdinaryLexical => Self::OrdinaryLexical,
            CanonicalIdentityNamespaceExport::Member => Self::Member,
            CanonicalIdentityNamespaceExport::ModulePath => Self::ModulePath,
        }
    }
}

/// Stable origin vocabulary for identities that survive a compiled-package boundary.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CanonicalIdentityOriginExport {
    Package { library: String, module_path: Vec<String> },
    RustCrate { path: Vec<String> },
    Builtin,
}

/// Stable byte-offset provenance for one declaration in the published source projection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CanonicalIdentitySpanExport {
    /// Compiler-owned context of a generated declaration, absent for authored declarations.
    pub expansion: Option<[u8; 32]>,
    pub start: u64,
    pub end: u64,
}

impl ExportIdentity {
    /// Return the projected target path when this public export is an alias, reexport, or partial preset.
    pub fn target_path(&self) -> Option<&[String]> {
        match &self.projection {
            ExportIdentityProjection::Direct => None,
            ExportIdentityProjection::Alias { target_path }
            | ExportIdentityProjection::Reexport { target_path }
            | ExportIdentityProjection::Partial { target_path, .. } => Some(target_path.as_slice()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportIdentityKind {
    /// Public function or overload set.
    Function,
    /// Public partial preset.
    Partial,
    /// Public alias declaration.
    Alias,
    /// Public type alias declaration.
    TypeAlias,
    /// Public model declaration.
    Model,
    /// Public class declaration.
    Class,
    /// Public trait declaration.
    Trait,
    /// Public enum declaration.
    Enum,
    /// Public newtype declaration.
    Newtype,
    /// Public const declaration.
    Const,
    /// Public static declaration.
    Static,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExportIdentityProjection {
    /// The public export exposes its own declaration directly.
    Direct,
    /// The public export is a source-level alias over another declaration or overload set.
    Alias {
        /// Provider-local declaration path that the alias projects.
        target_path: Vec<String>,
    },
    /// The public export forwards another declaration through a facade.
    Reexport {
        /// Provider-local declaration path that the reexport projects.
        target_path: Vec<String>,
    },
    /// The public export is a partial preset over a callable or constructor target.
    Partial {
        /// Provider-local declaration path that the partial preset projects.
        target_path: Vec<String>,
        /// Kind of target being projected, used to rebuild the consumer callable surface.
        target_kind: PartialTargetKindExport,
    },
}

/// Versioned Rust ABI payload persisted into `.incnlib`.
///
/// The payload stores the backend-neutral metadata shape extracted from rustc, but ships it with the
/// library artifact so consumers can resolve Rust-backed imports without loading the producer workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryRustAbi {
    /// Serialized ABI schema version.
    #[serde(default = "default_rust_abi_schema_version")]
    pub schema_version: u32,
    /// Canonical Rust item metadata keyed by `RustItemMetadata::canonical_path`.
    #[serde(default)]
    pub items: Vec<RustItemMetadata>,
    /// Revision of the independently indexed Rust declarations in the Loaf's record set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_digest: Option<String>,
    /// Public Rust bindings available directly from the selected declaration set.
    #[serde(skip)]
    pub binding_paths: std::collections::BTreeSet<String>,
    /// Invocation-local witnesses that follow checked items into the declaration record publisher.
    #[serde(skip)]
    pub declarations: BTreeMap<String, NativeDeclaration>,
}

/// Default Rust ABI schema version for manifest payloads that predate explicit serde fields.
pub(super) fn default_rust_abi_schema_version() -> u32 {
    1
}

impl LibraryRustAbi {
    /// Build a deterministic ABI payload from extracted Rust metadata.
    pub fn from_items(mut items: Vec<RustItemMetadata>) -> Option<Self> {
        items.sort_by(|left, right| left.canonical_path.cmp(&right.canonical_path));
        items.dedup_by(|left, right| left.canonical_path == right.canonical_path);
        if items.is_empty() {
            return None;
        }
        Some(Self {
            schema_version: RUST_ABI_SCHEMA_VERSION,
            items,
            cache_digest: None,
            binding_paths: Default::default(),
            declarations: BTreeMap::new(),
        })
    }

    /// Return metadata for the exact queried Rust surface. Definition identity does not transfer surface-specific trait
    /// proofs.
    pub fn get(&self, canonical_path: &str) -> Option<&RustItemMetadata> {
        self.items.iter().find(|item| item.canonical_path == canonical_path)
    }

    /// Reconstruct the native selection from admitted metadata without loading its declaration rows.
    pub(crate) fn for_index(cache_digest: String, binding_paths: std::collections::BTreeSet<String>) -> Self {
        Self {
            schema_version: RUST_ABI_SCHEMA_VERSION,
            items: Vec::new(),
            cache_digest: Some(cache_digest),
            binding_paths,
            declarations: BTreeMap::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CanonicalIdentityExport, CanonicalSymbolId, ExportIdentity, ExportIdentityKind, ExportIdentityProjection,
        HirSourceSpan, LIBRARY_IDENTITY_GRAPH_SCHEMA_VERSION, LibraryIdentityGraph, SemanticSourceTargetKind,
    };

    /// Graph lookups compare retained identities without changing ambiguity or direct-source selection.
    #[test]
    fn graph_queries_preserve_canonical_identity_contracts() -> Result<(), &'static str> {
        let identity = CanonicalSymbolId::module_declaration(
            vec!["records".to_string()],
            "load",
            SemanticSourceTargetKind::Function,
            HirSourceSpan::new(4, 12),
        );
        let canonical =
            CanonicalIdentityExport::from_canonical("pkg", &identity).ok_or("canonical identity missing")?;
        let public_path = vec!["pkg".to_string(), "load".to_string()];
        let direct = ExportIdentity {
            public_name: "load".to_string(),
            public_path: public_path.clone(),
            source_path: vec!["records".to_string(), "load".to_string()],
            kind: ExportIdentityKind::Function,
            projection: ExportIdentityProjection::Direct,
            canonical: Some(canonical.clone()),
            source_signature: None,
        };
        let mut graph = LibraryIdentityGraph {
            schema_version: LIBRARY_IDENTITY_GRAPH_SCHEMA_VERSION,
            exports: vec![direct.clone()].into(),
        };
        let hydrated = canonical.hydrate().ok_or("canonical identity did not hydrate")?;

        assert!(canonical.represents(&hydrated));
        assert_eq!(graph.canonical_for_public_path(&public_path), Some(hydrated.clone()));
        assert_eq!(
            graph.declaration_source_path(&hydrated),
            Some(["records".to_string(), "load".to_string()].as_slice())
        );

        let mut scoped = hydrated.clone();
        scoped.scope_discriminant = Some(incan_semantics_core::ScopeDiscriminant(1));
        assert!(!canonical.represents(&scoped));

        // Rows added after a lookup take part in the next one, and rows with one key stay in graph order.
        let facade = ExportIdentity {
            public_path: vec!["pkg".to_string(), "api".to_string(), "load".to_string()],
            source_path: vec!["api".to_string(), "load".to_string()],
            projection: ExportIdentityProjection::Reexport {
                target_path: direct.source_path.clone(),
            },
            ..direct.clone()
        };
        let mut overload = direct;
        if let Some(canonical) = &mut overload.canonical {
            canonical.declaration_span.start = 20;
            canonical.declaration_span.end = 32;
        }
        let second = overload.canonical.as_ref().and_then(CanonicalIdentityExport::hydrate);
        graph.exports.splice(0..0, [facade.clone()]);
        graph.exports.push(overload);
        assert_eq!(graph.canonical_for_public_path(&public_path), None);
        assert_eq!(
            graph.function_identities_for_public_name("load"),
            [Some(hydrated.clone()), second]
        );
        assert_eq!(
            graph.canonical_for_public_path(&facade.public_path),
            Some(hydrated.clone())
        );
        assert_eq!(graph.entries_for_declaration(&hydrated).next(), Some(&facade));
        assert_eq!(
            graph.declaration_source_path(&hydrated),
            Some(["records".to_string(), "load".to_string()].as_slice())
        );
        // A facade's package-local target and a sibling function share one public namespace. Source coordinates
        // must select the facade's checked declaration in the declaration coordinates its producer writes.
        let source_path = vec!["records".to_string(), "load".to_string()];
        let qualified_path = std::iter::once("crate".to_string())
            .chain(source_path.iter().cloned())
            .collect::<Vec<_>>();
        let local_target = ExportIdentity {
            source_path: source_path.clone(),
            ..facade.clone()
        };
        let sibling_identity = CanonicalSymbolId::module_declaration(
            vec!["other".to_string()],
            "load",
            SemanticSourceTargetKind::Function,
            HirSourceSpan::new(40, 52),
        );
        let sibling = ExportIdentity {
            source_path: vec!["other".to_string(), "load".to_string()],
            projection: ExportIdentityProjection::Direct,
            canonical: CanonicalIdentityExport::from_canonical("pkg", &sibling_identity),
            ..facade.clone()
        };
        let physical_identity = CanonicalSymbolId::module_declaration(
            vec!["crate".to_string(), "records".to_string()],
            "load",
            SemanticSourceTargetKind::Function,
            HirSourceSpan::new(60, 72),
        );
        let physical_canonical = CanonicalIdentityExport::from_canonical("pkg", &physical_identity)
            .ok_or("physical module identity missing")?;
        let physical = ExportIdentity {
            source_path: qualified_path.clone(),
            projection: ExportIdentityProjection::Reexport {
                target_path: qualified_path.clone(),
            },
            canonical: Some(physical_canonical.clone()),
            ..facade.clone()
        };
        let mut selected = LibraryIdentityGraph {
            schema_version: LIBRARY_IDENTITY_GRAPH_SCHEMA_VERSION,
            exports: vec![local_target, sibling, physical].into(),
        };
        assert_eq!(
            selected.identities_for_public_source_path(&facade.public_path, &source_path),
            [Some(hydrated.clone())]
        );
        assert_eq!(
            selected.identities_for_public_source_path(&facade.public_path, &qualified_path),
            [physical_canonical.hydrate()]
        );
        // Missing proof on the selected row must remain missing; neither the sibling nor a source spelling can fill it.
        selected.exports[0].canonical = None;
        assert_eq!(
            selected.identities_for_public_source_path(&facade.public_path, &source_path),
            [None]
        );
        Ok(())
    }

    /// A function recorded where an edit has since moved it, or recorded before a body edit on one line changed its
    /// extent, is named moved; one still at its exact span, and a name the graph does not export, are not.
    #[test]
    fn a_function_recorded_before_an_edit_moved_it_is_a_moved_declaration() -> Result<(), &'static str> {
        let current = CanonicalSymbolId::module_declaration(
            vec!["helpers".to_string()],
            "lookup",
            SemanticSourceTargetKind::Function,
            HirSourceSpan::new(40, 90),
        );
        let canonical = CanonicalIdentityExport::from_canonical("pkg", &current).ok_or("canonical identity missing")?;
        let graph = LibraryIdentityGraph {
            schema_version: LIBRARY_IDENTITY_GRAPH_SCHEMA_VERSION,
            exports: vec![ExportIdentity {
                public_name: "lookup".to_string(),
                public_path: vec!["pkg".to_string(), "lookup".to_string()],
                source_path: vec!["helpers".to_string(), "lookup".to_string()],
                kind: ExportIdentityKind::Function,
                projection: ExportIdentityProjection::Direct,
                canonical: Some(canonical.clone()),
                source_signature: None,
            }]
            .into(),
        };
        let placed = canonical.hydrate().ok_or("canonical identity did not hydrate")?;
        let mut recorded = placed.clone();
        recorded.declaration_span = HirSourceSpan::new(20, 70);
        let mut lengthened = placed.clone();
        lengthened.declaration_span = HirSourceSpan::new(40, 95);
        let mut other = recorded.clone();
        other.declaration_name = "find".to_string();

        assert!(graph.moved_declaration(&recorded));
        assert!(graph.moved_declaration(&lengthened));
        assert!(!graph.moved_declaration(&placed));
        assert!(!graph.moved_declaration(&other));
        assert!(graph.retained_type_declaration(&recorded).is_none());
        Ok(())
    }
}
