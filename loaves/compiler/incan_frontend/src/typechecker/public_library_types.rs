//! The identity of a type or trait that a compiled public library exports, and the internal name it is spelled with.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Deref;
use std::sync::Arc;

mod canonical_bindings;
pub(super) use canonical_bindings::IdentityBase as LibraryIdentityBase;
use canonical_bindings::{IdentityBase, Overlay};

use incan_semantics_core::{CanonicalSymbolId, SemanticSourceTargetKind, SymbolOrigin};

use super::TypeChecker;
use crate::loaf_index::LoafIdentity;
use crate::nominal_inventory::{InventoryRevision, NominalInventory};

/// Canonical identity for one type or trait exported through a compiled public-library dependency.
///
/// Local aliases and provider-qualified internal signature spellings map to this value. Admitted artifacts compare
/// by their exact selected instance and canonical declaration. Legacy metadata without canonical evidence retains
/// its provider-local source path; a consumer route is used only by metadata-only compatibility adapters.
#[derive(Debug, Clone, serde::Serialize)]
pub struct PublicLibraryTypeIdentity {
    pub(super) dependency_key: String,
    pub(super) source_path: Vec<String>,
    /// Declaration identity retained from the admitted manifest, including provider-only signature types.
    pub(super) canonical: Option<CanonicalSymbolId>,
    /// Exact admitted artifact instance; aliases and bridge routes do not participate in this identity.
    pub(super) selected_provider: Option<LoafIdentity>,
}

impl PartialEq for PublicLibraryTypeIdentity {
    /// Compare exact declaring instances independently of consumer aliases, retaining legacy source-path distinction.
    fn eq(&self, other: &Self) -> bool {
        match (&self.selected_provider, &other.selected_provider) {
            (Some(left), Some(right)) => {
                left == right
                    && match (&self.canonical, &other.canonical) {
                        (Some(left), Some(right)) => left == right,
                        (None, None) => self.source_path == other.source_path,
                        _ => false,
                    }
            }
            (None, None) => self.dependency_key == other.dependency_key && self.source_path == other.source_path,
            _ => false,
        }
    }
}

impl Eq for PublicLibraryTypeIdentity {}

impl std::hash::Hash for PublicLibraryTypeIdentity {
    /// Hash the same selected instance and canonical or legacy source declaration used by equality.
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        if let Some(provider) = &self.selected_provider {
            std::hash::Hash::hash(&true, state);
            std::hash::Hash::hash(&provider.stable_key(), state);
            if let Some(canonical) = &self.canonical {
                std::hash::Hash::hash(&true, state);
                std::hash::Hash::hash(canonical, state);
            } else {
                std::hash::Hash::hash(&false, state);
                std::hash::Hash::hash(&self.source_path, state);
            }
        } else {
            std::hash::Hash::hash(&false, state);
            std::hash::Hash::hash(&self.dependency_key, state);
            std::hash::Hash::hash(&self.source_path, state);
        }
    }
}

impl PublicLibraryTypeIdentity {
    /// Borrow the accepted provider and declaration of a foreign origin. Consumer dependency aliases carry no
    /// authority here; the selected artifact's package must be the canonical declaration's package.
    pub(crate) fn nominal_origin_inputs(&self) -> Option<(&LoafIdentity, &CanonicalSymbolId)> {
        let provider = self.selected_provider.as_ref()?;
        let canonical = self.canonical.as_ref()?;
        let incan_semantics_core::SymbolOrigin::Package { library, .. } = &canonical.origin else {
            return None;
        };
        (library == &provider.name).then_some((provider, canonical))
    }

    /// Project an accepted foreign binding into the origin its public type leaves retain. Non-exportable scoped
    /// identities are rejected by the same canonical publication projection as every eager origin reader.
    pub(crate) fn nominal_origin(&self) -> Option<crate::library_manifest::NominalTypeOriginExport> {
        let (provider, canonical) = self.nominal_origin_inputs()?;
        Some(crate::library_manifest::NominalTypeOriginExport {
            provider: provider.clone(),
            canonical: crate::library_manifest::CanonicalIdentityExport::from_canonical(&provider.name, canonical)?,
        })
    }

    /// Whether every field is equal, including the consumer route and source path that equality leaves out.
    pub(super) fn is_same_row(&self, other: &Self) -> bool {
        self.dependency_key == other.dependency_key
            && self.source_path == other.source_path
            && self.canonical == other.canonical
            && self.selected_provider == other.selected_provider
    }

    /// Build one provider-qualified identity from the active dependency key and manifest source path.
    pub fn new(dependency_key: &str, source_path: &[String]) -> Self {
        Self {
            dependency_key: dependency_key.to_string(),
            source_path: source_path.to_vec(),
            canonical: None,
            selected_provider: None,
        }
    }

    /// Retain the declaration identity already supplied by this checked provider type binding.
    pub(super) fn with_canonical(mut self, canonical: Option<CanonicalSymbolId>) -> Self {
        self.canonical = canonical;
        self
    }
}

/// The checker's compiled-library types by name, and which of these rows the module being checked adds itself.
///
/// A module's interface publishes only the rows it adds. Its readers install every interface of its dependency
/// closure and every compiled Loaf those name, so rows from either would only be installed again.
#[derive(Clone, Debug, Default)]
pub struct LibraryTypeRows {
    rows: NominalInventory<PublicLibraryTypeIdentity>,
    own: HashSet<String>,
    /// Shared reverse directory owned by the exact immutable dependency base.
    base: Arc<IdentityBase>,
    /// Qualified module-local changes, invalidated by the same mutation authority as the rows.
    canonical: RefCell<Overlay>,
    /// Bare bindings displaced while another source module's declarations are collected.
    lexical_scope: Option<HashMap<String, (Option<PublicLibraryTypeIdentity>, bool)>>,
}

impl LibraryTypeRows {
    /// Borrow the nominal baseline owned by this exact immutable dependency inventory.
    pub(super) fn nominal_base(
        &self,
        pool: &incan_semantics_core::body_ir::NominalBindingPool,
    ) -> Arc<incan_semantics_core::body_ir::PooledBindings> {
        self.base.nominal_scope(pool)
    }

    /// Adopt compiled dependency rows without making them part of this source module's publication.
    pub(super) fn install_base(&mut self, base: Arc<IdentityBase>) {
        self.rows.install_base(Arc::clone(&base.rows));
        self.base = base;
    }

    /// Move an empty builder's complete table into an immutable dependency base.
    pub(super) fn into_base(self) -> IdentityBase {
        IdentityBase::new(self.rows.into_entries())
    }
    /// Bind a name that the module being checked adds.
    pub fn insert(&mut self, name: String, identity: PublicLibraryTypeIdentity) {
        let displaced = self.displaced_binding_key(&name);
        let owned = !self.own.insert(name.clone());
        self.canonical.get_mut().changing(&name, self.rows.get(&name));
        let previous = self.rows.insert(name, identity);
        self.retain_displaced_binding(displaced, previous, owned);
    }

    /// Bind a name that a dependency's interface or a compiled Loaf supplies to each of its readers.
    pub(super) fn install(&mut self, name: String, identity: PublicLibraryTypeIdentity) {
        let displaced = self.displaced_binding_key(&name);
        let owned = self.own.remove(&name);
        self.canonical.get_mut().changing(&name, self.rows.get(&name));
        let previous = self.rows.insert(name, identity);
        self.retain_displaced_binding(displaced, previous, owned);
    }

    /// Whether a name is bound to exactly this identity. An insertion makes each reader of the table read the name
    /// again, so a caller asks this first.
    pub(super) fn holds(&self, name: &str, identity: &PublicLibraryTypeIdentity) -> bool {
        self.rows.get(name).is_some_and(|current| current.is_same_row(identity))
    }

    /// Borrow one name's identity for an in-place change. The row stays the module's own or installed, as it was.
    pub fn get_mut(&mut self, name: &str) -> Option<&mut PublicLibraryTypeIdentity> {
        if let Some(displaced) = self.displaced_binding_key(name) {
            // In-place mutation cannot move its old row; retain only this displaced alias, once per scope.
            self.retain_displaced_binding(Some(displaced), self.rows.get(name).cloned(), self.own.contains(name));
        }
        self.canonical.get_mut().changing(name, self.rows.get(name));
        self.rows.get_mut(name)
    }

    /// Remove one name.
    pub fn remove(&mut self, name: &str) {
        let displaced = self.displaced_binding_key(name);
        let owned = self.own.remove(name);
        self.canonical.get_mut().changing(name, self.rows.get(name));
        let previous = self.rows.remove(name);
        self.retain_displaced_binding(displaced, previous, owned);
    }

    /// Remove every name.
    pub fn clear(&mut self) {
        self.own.clear();
        self.rows.clear();
        self.base = Arc::default();
        self.canonical = RefCell::default();
        self.lexical_scope = None;
    }

    /// Start collecting a source module's aliases without allowing them to replace its consumer's bindings.
    pub(super) fn begin_lexical_scope(&mut self) {
        debug_assert!(self.lexical_scope.is_none());
        self.lexical_scope = Some(HashMap::new());
    }

    /// Restore the enclosing module after its provider has retained declaration-owned signature scopes. Qualified
    /// evidence belongs to the dependency closure and survives; each displaced lexical row is moved back once.
    pub(super) fn finish_lexical_scope(&mut self) {
        let previous = self.lexical_scope.take().unwrap_or_default();
        for (name, (identity, owned)) in previous {
            self.canonical.get_mut().changing(&name, self.rows.get(&name));
            if let Some(identity) = identity {
                self.rows.insert(name.clone(), identity);
            } else {
                self.rows.remove(&name);
            }
            if owned {
                self.own.insert(name);
            } else {
                self.own.remove(&name);
            }
        }
    }

    /// Allocate a journal key only for the first write to an alias in a temporary provider scope.
    fn displaced_binding_key(&self, name: &str) -> Option<String> {
        let scope = self.lexical_scope.as_ref()?;
        (is_lexical_key(name) && !scope.contains_key(name)).then(|| name.to_owned())
    }

    /// Move a displaced row into its lexical scope. Repeated writes release intermediate rows immediately.
    fn retain_displaced_binding(
        &mut self,
        name: Option<String>,
        previous: Option<PublicLibraryTypeIdentity>,
        owned: bool,
    ) {
        if let Some(name) = name
            && let Some(scope) = &mut self.lexical_scope
        {
            scope.insert(name, (previous, owned));
        }
    }

    /// Admit qualified library facts without importing another module's lexical aliases. Declaration scopes and
    /// compiled-library bases already retain their owners; a source carrier must not become a public-artifact key.
    pub(super) fn install_scoped(&mut self, name: &str, identity: &PublicLibraryTypeIdentity) {
        if !is_lexical_key(name) {
            self.install(name.to_owned(), identity.clone());
        }
    }

    /// Find a qualified route to an exact declaration without scanning other identities. Layout hydration may
    /// recursively ask semantic questions, so the mutable index borrow ends before calling the resolver.
    pub(super) fn find_canonical<T>(
        &self,
        identity: &PublicLibraryTypeIdentity,
        resolve: impl FnMut(&str) -> Option<T>,
    ) -> Option<T> {
        let local = self.canonical.borrow_mut().names(&self.rows, identity);
        canonical_bindings::find(&self.rows, &self.base, local, identity, resolve)
    }

    /// Take the names changed since `seen`; see [`crate::nominal_inventory::ChangedNames::follow`].
    pub(crate) fn follow(&mut self, seen: &mut InventoryRevision) -> Option<HashSet<String>> {
        self.rows.follow(seen)
    }

    /// The rows that the module being checked adds.
    pub(super) fn own_rows(&self) -> impl Iterator<Item = (&String, &PublicLibraryTypeIdentity)> {
        self.own.iter().filter_map(|name| self.rows.get_key_value(name))
    }

    /// Copy the rows that the module being checked adds.
    pub(super) fn published(&self) -> HashMap<String, PublicLibraryTypeIdentity> {
        self.own_rows()
            .map(|(name, identity)| (name.clone(), identity.clone()))
            .collect()
    }
}

/// A local alias has neither the provider namespace prefix nor a checked declaration carrier key.
fn is_lexical_key(name: &str) -> bool {
    !name.starts_with(PUBLIC_LIBRARY_TYPE_PREFIX)
        && !name.starts_with(incan_semantics_core::body_ir::NOMINAL_CARRIER_KEY_PREFIX)
}

impl Deref for LibraryTypeRows {
    type Target = NominalInventory<PublicLibraryTypeIdentity>;

    /// Borrow every row without invalidating any derived facts.
    fn deref(&self) -> &Self::Target {
        &self.rows
    }
}

impl TypeChecker {
    /// Retain the admitted foreign origin of one explicit source-module import. A facade keeps the target's
    /// declaration identity, but its consumer must also bind that target's exact library evidence locally so later
    /// signature publication does not turn a foreign nominal into an unqualified local name. A declaration owned
    /// by the source package never binds to an older installed artifact of that same package.
    pub(super) fn bind_source_import_nominal(&mut self, name: &str, canonical: &CanonicalSymbolId) {
        if !matches!(
            canonical.kind,
            SemanticSourceTargetKind::Model
                | SemanticSourceTargetKind::Class
                | SemanticSourceTargetKind::Enum
                | SemanticSourceTargetKind::Newtype
        ) || self.symbols.module_type_identity(name) != Some(canonical)
            || matches!(&canonical.origin, SymbolOrigin::Package { library, .. }
                if self.symbols.package_identity() == Some(library.as_str()))
        {
            return;
        }
        let Some(provider) = self.loaves.declaring_loaf(canonical) else {
            return;
        };
        let Some(path) = provider
            .artifact
            .manifest
            .contract_metadata
            .identity_graph
            .declaration_source_path(canonical)
        else {
            return;
        };
        let mut identity = PublicLibraryTypeIdentity::new(&provider.key, path).with_canonical(Some(canonical.clone()));
        identity.selected_provider = Some(provider.artifact.identity.clone());
        self.public_library_type_identities.insert(name.to_owned(), identity);
    }

    /// Bind a name to the identity that the compiled Loaf `library` records for it.
    ///
    /// Each reader of this module's interface installs the Loaf itself once the Loaf is among the interface's
    /// compiled libraries. Until then the row is the module's own.
    pub(super) fn install_library_type(&mut self, library: &str, name: &str, identity: &PublicLibraryTypeIdentity) {
        let rows = &mut self.public_library_type_identities;
        if rows.holds(name, identity) {
            return;
        }
        if self.cached_pub_libraries.contains_key(library) {
            rows.install(name.to_owned(), identity.clone());
        } else {
            rows.insert(name.to_owned(), identity.clone());
        }
    }
}

pub(super) const PUBLIC_LIBRARY_NAMESPACE: &str = "pub";
pub(super) const PUBLIC_LIBRARY_TYPE_PREFIX: &str = "pub::";

/// Encode one provider-owned public type as an internal `ResolvedType` spelling without adding a new enum variant.
///
/// The encoded spelling remains source-unspellable because `pub::` is import syntax, but it preserves enough context
/// for type compatibility and can be lowered to the provider-qualified Rust nominal path.
pub fn canonical_public_library_type_name(dependency_key: &str, public_name: &str) -> String {
    format!("{PUBLIC_LIBRARY_TYPE_PREFIX}{dependency_key}::{public_name}")
}

/// Decode an internal provider-qualified public type spelling into its dependency key and public export name.
pub fn split_canonical_public_library_type_name(name: &str) -> Option<(&str, &str)> {
    let remainder = name.strip_prefix(PUBLIC_LIBRARY_TYPE_PREFIX)?;
    let (dependency_key, public_name) = remainder.split_once("::")?;
    (!dependency_key.is_empty() && !public_name.is_empty()).then_some((dependency_key, public_name))
}
