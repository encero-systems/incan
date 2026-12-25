//! The Rust facts of compiled crates, each set a library publication read by declaration key, with source-path
//! projections for checker lookups.
//!
//! A set is a graph unit's crate, an activation's bounded extraction, the toolchain's publication of a standard
//! crate, or a mixed Loaf's native facet. A path another crate defines is a pointer into the set the unit admitted for
//! that crate, which must describe the build this set was compiled against.

mod admitted_sets;
mod declaration;
mod implementation_rows;
mod public_names;
pub use declaration::{
    LibraryDeclarationKey, LibraryDeclarationKind, NativeDeclaration, NativeFacts, NativeLookup, NativeStoredField,
    RustCrateIdentity, RustForward, rust_signature_row,
};

pub(crate) use admitted_sets::select_set;
pub use admitted_sets::{NoAdmittedSets, RustFactSets};
pub(crate) use declaration::address_implementation;
pub(crate) use implementation_rows::{CheckedImplementations, ImplementationRows, NameProjection, RustSignatureView};
pub(crate) use public_names::type_paths;
pub use public_names::{RustPublicRoot, RustTypeIdentity, RustTypeNames, select_rust_type};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use incan_lang::interop::{RustItemKind, RustItemMetadata};
use serde::{Deserialize, Serialize};

use crate::library_manifest::NativeLibraryReader;
pub(crate) use declaration::{Implementations, attach_implementations, implementation_templates};

/// The layout of the Rust fact sets this compiler writes and reads: `internal_models_native`'s fact set layout,
/// which Oven names a graph's set by too. Layout 24 is the library publication form.
pub const RUST_ABI_CACHE_VERSION: u32 = internal_models_native::RUST_FACT_SET_LAYOUT as u32;

/// The marker of a graph's fact set: the graph's name, then the layout, so a toolchain finds only the sets of the
/// layout it reads. A toolchain of another layout finds no set of this one and extracts.
pub fn graph_fact_set(graph: &Path) -> PathBuf {
    let mut name = graph.as_os_str().to_os_string();
    name.push(format!(".{RUST_ABI_CACHE_VERSION}.incnlib"));
    PathBuf::from(name)
}

/// Whether `path` is the marker of a graph's fact set, at the layout this toolchain reads.
pub(crate) fn is_graph_fact_set(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.ends_with(&format!(".incngraph.{RUST_ABI_CACHE_VERSION}.incnlib")))
}

/// A consumer's spelling of the Rust type paths in a restored display.
pub(crate) type PathProjection<'a> = dyn Fn(&str) -> Option<String> + 'a;

/// Why a set of Rust facts cannot be written, opened or read.
#[derive(Debug, thiserror::Error)]
pub enum RustAbiCacheError {
    /// The set cannot be opened, or a record does not decode.
    #[error("{0}")]
    Record(String),
    /// The record of one item cannot be read or decoded.
    #[error("Rust facts for `{path}` do not decode: {source}")]
    Item {
        /// The item's path.
        path: String,
        /// Why its record cannot be read.
        source: Box<RustAbiCacheError>,
    },
    /// An extraction's facts are inconsistent.
    #[error("malformed Rust facts")]
    Malformed,
}

impl From<RustAbiCacheError> for String {
    /// Render a failure as the message a String-reporting reader carries.
    fn from(error: RustAbiCacheError) -> Self {
        error.to_string()
    }
}

/// The alias-only facts a type display needs, without a type item's methods, implementations, fields or variants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RustTypeAlias {
    /// The alias's declared type parameters in substitution order.
    pub(crate) type_params: Vec<String>,
    /// The native target display before substituting a use site's arguments.
    pub(crate) target: String,
    /// Rustc's size evidence for the alias before it is expanded to its target.
    pub(crate) native_sized: Option<incan_lang::interop::metadata::RustSizeEvidence>,
    /// Rustc's MetaSized evidence for the same alias.
    pub(crate) native_meta_sized: Option<incan_lang::interop::metadata::RustSizeEvidence>,
}

/// Whether one addressed Rust item is a type alias, retaining its small projection only when it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) enum RustTypeAliasLookup {
    /// The path exists but does not name a type alias.
    NotAlias,
    /// The path names a type alias with the projected substitution facts.
    Alias(RustTypeAlias),
}

impl RustTypeAliasLookup {
    /// Project alias facts from metadata that is already owned for another reader.
    pub(crate) fn from_item(item: &RustItemMetadata) -> Self {
        let RustItemKind::Type(info) = &item.kind else {
            return Self::NotAlias;
        };
        let Some(target) = &info.alias_target else {
            return Self::NotAlias;
        };
        Self::Alias(RustTypeAlias {
            type_params: info.type_params.clone(),
            target: target.clone(),
            native_sized: info.native_sized.clone(),
            native_meta_sized: info.native_meta_sized.clone(),
        })
    }

    /// Return the projected alias facts, or `None` for another item shape.
    pub(crate) fn into_alias(self) -> Option<RustTypeAlias> {
        match self {
            Self::NotAlias => None,
            Self::Alias(alias) => Some(alias),
        }
    }
}

/// One set of Rust facts: a library publication, read from its files or held in memory.
pub struct RustAbiCache {
    reader: Box<NativeLibraryReader>,
}

impl fmt::Debug for RustAbiCache {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RustAbiCache")
            .field("library", &self.reader.name)
            .field("items", &self.reader.len())
            .finish()
    }
}

impl RustAbiCache {
    /// Open the set whose publication marker is `path`.
    pub fn open(path: &Path) -> Result<Self, RustAbiCacheError> {
        NativeLibraryReader::open(path)
            .map(Self::from_reader)
            .map_err(|error| RustAbiCacheError::Record(error.to_string()))
    }

    /// Select the Rust facet in this Loaf's record set at its published index revision.
    pub(crate) fn open_mixed(path: &Path, revision: &str) -> Result<Self, RustAbiCacheError> {
        NativeLibraryReader::open_mixed(path, revision)
            .map(Self::from_reader)
            .map_err(|error| RustAbiCacheError::Record(error.to_string()))
    }

    /// Hold one extraction's set in memory under the library `name`, as its published files would hold it.
    pub fn from_facts(name: &str, facts: &NativeFacts) -> Result<Self, RustAbiCacheError> {
        NativeLibraryReader::from_facts(name, facts)
            .map(Self::from_reader)
            .map_err(|error| RustAbiCacheError::Record(error.to_string()))
    }

    /// A set that reads its records through `reader`.
    fn from_reader(reader: NativeLibraryReader) -> Self {
        Self {
            reader: Box::new(reader),
        }
    }

    /// The publication reader of this set.
    pub(crate) fn reader(&self) -> &NativeLibraryReader {
        &self.reader
    }

    /// Name the file that supplied these records when a lazy item read fails.
    pub(crate) fn source_path(&self) -> &Path {
        &self.reader.path
    }

    /// The encoded input size of the set's retained tables, excluding unopened record payloads.
    pub(crate) fn index_input_bytes(&self) -> u64 {
        self.reader.index_input_bytes
    }

    /// The facts of one path; `Ok(None)` when the set does not answer it: it does not hold the path, or the path is a
    /// pointer into a set the unit did not admit or whose admitted set holds neither its definition nor its recorded
    /// path. A unit's lookup leaves such a path for extraction.
    pub fn get(&self, path: &str, sets: &dyn RustFactSets) -> Result<Option<RustItemMetadata>, RustAbiCacheError> {
        Ok(self
            .get_projected(path, None, RustSignatureView::Metadata, sets)?
            .map(|lookup| lookup.item))
    }

    /// Read the selected path and its defining Rust crate from the same authoritative declaration row.
    pub fn get_with_origin(
        &self,
        path: &str,
        sets: &dyn RustFactSets,
    ) -> Result<Option<NativeLookup>, RustAbiCacheError> {
        self.get_projected(path, None, RustSignatureView::Publication, sets)
    }

    /// Read the selected declaration through the consumer's native type resolver. Keep the defining signature
    /// for record export even when checker metadata uses a re-export.
    pub(crate) fn get_with_type_projection(
        &self,
        path: &str,
        select: impl for<'a> Fn(&'a str, RustTypeIdentity) -> Option<Cow<'a, str>>,
        view: RustSignatureView<'_>,
        sets: &dyn RustFactSets,
    ) -> Result<Option<NativeLookup>, RustAbiCacheError> {
        if !self.answers(path) {
            return Ok(None);
        }
        let names = self.type_names(sets)?.filter(|names| !names.definitions.is_empty());
        let project = |display: &str| names.and_then(|names| public_names::project(display, names, &select));
        let mut lookup = self.get_projected(path, names.map(|_| &project as &PathProjection), view, sets)?;
        if let Some(item) = &mut lookup
            && matches!(item.item.kind, RustItemKind::Type(_))
            && let Some(declaration) = &item.declaration
            && let Some(names) = names
        {
            // Use the defining row's path. A projected display may name another crate in the producer's index.
            let definition = &declaration.definition.identity;
            if let Some(identity) = names.definitions.get(definition)
                && let Some(selected) = select(definition, *identity)
            {
                item.public_type = Some(selected.into_owned());
            }
        }
        Ok(lookup)
    }

    /// Read a path's authoritative record and optionally project its metadata strings for the consumer.
    fn get_projected(
        &self,
        path: &str,
        project: Option<&PathProjection>,
        view: RustSignatureView<'_>,
        sets: &dyn RustFactSets,
    ) -> Result<Option<NativeLookup>, RustAbiCacheError> {
        self.reader
            .get(path, project, view, sets)
            .map_err(|error| item_error(path, error))
    }

    /// Project the defining library and key of the selected lookup without restoring its checker metadata.
    pub(crate) fn declaration_identity(
        &self,
        path: &str,
    ) -> Result<Option<Option<(String, LibraryDeclarationKey)>>, RustAbiCacheError> {
        self.reader
            .declaration_identity(path)
            .map_err(|error| item_error(path, error))
    }

    /// Read whether one path is a type alias without restoring the item's complete metadata.
    pub(crate) fn get_type_alias(
        &self,
        path: &str,
        sets: &dyn RustFactSets,
    ) -> Result<Option<RustTypeAliasLookup>, RustAbiCacheError> {
        self.reader
            .get_type_alias(path, sets)
            .map_err(|error| item_error(path, error))
    }

    /// Project only the alias target without reading the full item record.
    pub(crate) fn get_type_alias_with_type_projection(
        &self,
        path: &str,
        select: impl for<'a> Fn(&'a str, RustTypeIdentity) -> Option<Cow<'a, str>>,
        sets: &dyn RustFactSets,
    ) -> Result<Option<RustTypeAliasLookup>, RustAbiCacheError> {
        let mut alias = self.get_type_alias(path, sets)?;
        if let Some(RustTypeAliasLookup::Alias(alias)) = &mut alias
            && let Some(names) = self.type_names(sets)?
            && let Some(target) = public_names::project(&alias.target, names, &select)
        {
            alias.target = target;
        }
        Ok(alias)
    }

    /// Decode every item of a bounded extraction. Complete crate sets keep using on-demand lookup; this consuming
    /// operation restores a previously requested extraction exactly. A pointer whose set the unit did not admit, or
    /// whose admitted set cannot answer it, is left out.
    pub fn into_items(self, sets: &dyn RustFactSets) -> Result<BTreeMap<String, RustItemMetadata>, RustAbiCacheError> {
        let mut items = BTreeMap::new();
        for path in self.reader.paths() {
            if let Some(item) = self.get(path, sets)? {
                items.insert(path.to_owned(), item);
            }
        }
        Ok(items)
    }

    /// Whether this is the toolchain's published fact set of `library`, or one that embeds it as its home.
    pub(crate) fn publishes_library(&self, library: &str) -> bool {
        self.reader.publishes(library)
    }

    /// The library a set is named for, the crate it describes.
    pub(crate) fn publication_name(&self) -> &str {
        &self.reader.name
    }

    /// Whether the set holds `path`.
    pub fn contains(&self, path: &str) -> bool {
        self.reader.contains(path)
    }

    /// Whether a lookup of `path` reads this set: a path it holds, or a member of a type it points to, which the
    /// type's set holds under the type's path.
    pub(crate) fn answers(&self, path: &str) -> bool {
        self.contains(path) || self.reader.points_to_owner_of(path)
    }

    /// List this set's separately indexed thread-safety records without decoding any payload.
    pub(crate) fn thread_safety_paths(&self) -> impl Iterator<Item = &str> {
        self.reader
            .paths()
            .filter(|key| incan_lang::interop::metadata::rust_thread_safety_owner(key).is_some())
    }

    /// How many paths the set holds.
    pub fn len(&self) -> usize {
        self.reader.len()
    }

    /// Whether the set holds no path.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Name the path whose record a reader refused.
fn item_error(path: &str, error: impl fmt::Display) -> RustAbiCacheError {
    RustAbiCacheError::Item {
        path: path.to_owned(),
        source: Box::new(RustAbiCacheError::Record(error.to_string())),
    }
}

#[cfg(test)]
mod tests;
