//! The identity of a type or trait that a compiled public library exports, and the internal name it is spelled with.

use incan_semantics_core::CanonicalSymbolId;

use crate::loaf_index::LoafIdentity;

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
