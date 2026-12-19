//! Publish rustc's extraction as the same declaration models used by Incan Loaves.

mod declaration_projection;
mod implementation_spellings;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use incan_lang::interop::metadata::rust_thread_safety_owner;
use incan_lang::interop::{RustImplementedTrait, RustItemKind, RustItemMetadata, RustVisibility};
use internal_models_native::library_declaration_rows::{
    LibraryDeclarationKey, LibraryDeclarationKind, LibraryDeclarationRow, decode_library_declaration,
};
use internal_models_native::library_fact_values::{Metadata, decode_projected, restore_projected};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::compiler_records::{CompilerRecord, REACHABLE_DECLARATION_ORDINAL, RecordFamily, record_address};
use super::{LibraryManifest, LibraryManifestError, LibraryRustAbi, fact_set::PublishedFactSet, fact_value};
use crate::rust_abi_cache::{
    ImplementationRows, Implementations, NativeDeclaration, NativeFacts, NativeLookup, RustPublicRoot,
    RustSignatureView, RustTypeAlias, RustTypeAliasLookup, RustTypeIdentity, RustTypeNames, address_implementation,
    implementation_templates,
};
use declaration_projection::{Definition, implementation_row, native_record, restore_native};
use implementation_spellings::{SpellingAliases, Substitutions};

const PATH_INDEX: &str = "native-paths/4";
/// Digest prefix that selects a native record directory within a mixed Loaf.
pub(crate) const NATIVE_RECORD_REVISION: &str = "crumb:sha256:";
const TYPE_INDEX: &str = "native-type-names";
const SYNTHETIC_ORDINAL: usize = REACHABLE_DECLARATION_ORDINAL + 1;
/// The two indexes needed to write one library. Both borrow the single rustc extraction.
#[derive(Default)]
struct NativeLibrary<'a> {
    definitions: BTreeMap<&'a LibraryDeclarationKey, Definition<'a>>,
    thread_safety: BTreeMap<&'a LibraryDeclarationKey, &'a RustItemMetadata>,
    implementations: Implementations<'a>,
    implementation_aliases: SpellingAliases,
    implementation_keys: BTreeMap<&'a LibraryDeclarationKey, ImplementationKeys>,
    aliases: BTreeMap<&'a LibraryDeclarationKey, Definition<'a>>,
    paths: BTreeMap<&'a str, &'a LibraryDeclarationKey>,
    metadata: BTreeMap<&'a str, &'a RustItemMetadata>,
}

/// Ordered implementation dependencies of the normal signature and the structural proof.
#[derive(Default)]
struct ImplementationKeys {
    signature: Vec<LibraryDeclarationKey>,
    structural: Vec<LibraryDeclarationKey>,
}

/// A re-export's lookup spelling can carry its own rustc-verified display route to the definition.
struct NativeAliasBinding {
    key: LibraryDeclarationKey,
    library: String,
    definition_path: Option<String>,
}

/// One verified spelling alias, before applying the consuming unit's public names.
struct NativeImplementationAlias {
    target: LibraryDeclarationKey,
    spellings: Substitutions,
}

/// Shared path index for source-visible declarations and compiler-only namespace metadata.
#[derive(Debug, Deserialize, Serialize)]
struct NativePathIndex<P, M, T = NativeTypeIndex> {
    declarations: P,
    metadata: M,
    type_index: Option<T>,
    /// Definition owners carried by the containing set when their native facet has no separate publication.
    embedded_owners: Vec<String>,
    embedded_home: Option<String>,
    /// Complete set of native row revisions for a mixed Loaf, bound by the library's publication digest.
    revisions: Vec<(String, String)>,
}

/// Exact name routes shared by every library published from one rustc extraction.
#[derive(Debug, Deserialize, Serialize)]
struct NativeTypeIndex {
    library: String,
    revision: String,
}

type StoredPathIndex =
    NativePathIndex<Vec<(String, LibraryDeclarationKind, Option<String>)>, Vec<(String, Option<RustTypeAlias>)>>;
type OwnedPathIndex = NativePathIndex<BTreeMap<String, LibraryDeclarationKey>, BTreeMap<String, Option<RustTypeAlias>>>;

/// Restore the typed address table. Rust source paths are values and can include namespace separators.
fn decode_paths(value: &[u8]) -> Result<OwnedPathIndex, LibraryManifestError> {
    let paths: StoredPathIndex = fact_value::decode(value)?;
    let count = paths.declarations.len();
    let declarations: BTreeMap<_, _> = paths
        .declarations
        .into_iter()
        .map(|(path, kind, identity)| {
            let identity = identity.unwrap_or_else(|| path.clone());
            (path, LibraryDeclarationKey { kind, identity })
        })
        .collect();
    let metadata_count = paths.metadata.len();
    let metadata: BTreeMap<_, _> = paths.metadata.into_iter().collect();
    if declarations.len() != count || metadata.len() != metadata_count {
        return Err(invalid("duplicate native declaration path"));
    }
    Ok(NativePathIndex {
        declarations,
        metadata,
        type_index: paths.type_index,
        embedded_owners: paths.embedded_owners,
        embedded_home: paths.embedded_home,
        revisions: paths.revisions,
    })
}

/// Prepare the native facet ranges of a mixed Loaf and the authenticated index revision that selects them.
pub(crate) fn prepare_mixed_records(abi: &mut LibraryRustAbi) -> Result<Vec<CompilerRecord>, LibraryManifestError> {
    let mut library = NativeLibrary::default();
    let mut embedded = BTreeSet::new();
    for item in &abi.items {
        let path = item.canonical_path.as_str();
        let Some(declaration) = abi.declarations.get(path) else {
            library.metadata.insert(path, item);
            continue;
        };
        embedded.insert(declaration.defining_library.clone());
        library.insert_definition(declaration, item);
        if let Some(alias) = &declaration.alias {
            // The re-export's row is written here too, as `std::fmt::Debug` names `core`'s definition; its owner
            // must read from this set rather than from a sibling crate publication a Loaf never has.
            embedded.insert(defining_library(alias)?.to_owned());
            library.aliases.insert(alias, Definition { declaration, item });
            library.paths.insert(path, alias);
        } else {
            library.paths.insert(path, &declaration.definition);
        }
    }
    let mut implementations = Implementations::default();
    library.bind_implementations(&mut implementations, true)?;
    for (key, template) in implementations.0 {
        embedded.insert(defining_library(&key)?.to_owned());
        library.implementations.0.insert(key, template);
    }
    let records = library.into_records(None, embedded.into_iter().collect(), None, true)?;
    let index = records
        .last()
        .ok_or_else(|| invalid("missing mixed Loaf native index"))?;
    abi.cache_digest = Some(format!("{NATIVE_RECORD_REVISION}{:x}", Sha256::digest(&index.value)));
    Ok(records)
}

/// Write one admitted record set for each requested library, from a single complete rustc extraction.
/// Re-exports refer to the definition in its owning library. Their target facts are emitted once.
pub fn write_rust_library_records(
    output: &Path,
    requested: &BTreeSet<String>,
    facts: &NativeFacts,
) -> Result<(), LibraryManifestError> {
    let standard = requested.iter().map(String::as_str).eq(["alloc", "core", "std"]);
    let (libraries, embedded) = collect_libraries(requested, facts, standard)?;
    let (type_index, mut type_names) = publish_type_index(&libraries, &facts.type_names)?
        .map(|(index, record)| (Some(index), Some(record)))
        .unwrap_or_default();
    create_directory(output)?;
    let embedded_home = standard.then(|| "std".to_owned());
    for (name, library) in libraries {
        let stem = incan_loaf_names::artifact_stem(name);
        let directory = output.join(&stem);
        create_directory(&directory)?;
        let manifest = LibraryManifest::new(name, incan_lang::version::INCAN_VERSION);
        let mut records = library.into_records(type_index.as_ref(), embedded.clone(), embedded_home.clone(), false)?;
        if type_index.as_ref().is_some_and(|index| index.library == name) {
            records.extend(type_names.take());
        }
        manifest.write_native_interface(&directory.join(format!("{stem}.incnlib")), records)?;
    }
    Ok(())
}

/// Resolve one selected Rust spelling to the exact declaration key advertised by its library record set.
pub fn select_rust_declaration(
    set: &mut PublishedFactSet,
    library: &str,
    spelling: &str,
) -> Result<Option<String>, LibraryManifestError> {
    let index = record_address(
        RecordFamily::ContractMetadata,
        REACHABLE_DECLARATION_ORDINAL,
        PATH_INDEX,
    );
    let Some(value) = set
        .read(&index)
        .map_err(|error| LibraryManifestError::Parse(error.to_string()))?
    else {
        return Ok(None);
    };
    let paths = decode_paths(&value)?;
    let qualified = format!("{library}::{spelling}");
    paths
        .declarations
        .get(spelling)
        .or_else(|| paths.declarations.get(&qualified))
        .map(|key| {
            Ok(record_address(
                declaration_family(key.kind)?,
                REACHABLE_DECLARATION_ORDINAL,
                &key.identity,
            ))
        })
        .transpose()
}

/// Partition publishable definitions by their rustc owner and keep alias spellings in the exporting library.
fn collect_libraries<'a>(
    requested: &'a BTreeSet<String>,
    facts: &'a NativeFacts,
    standard: bool,
) -> Result<(BTreeMap<&'a str, NativeLibrary<'a>>, Vec<String>), LibraryManifestError> {
    let mut libraries = requested
        .iter()
        .map(|name| (name.as_str(), NativeLibrary::default()))
        .collect::<BTreeMap<_, _>>();
    let mut embedded = BTreeSet::new();
    for (path, declaration) in &facts.declarations {
        let Some(item) = facts.items.get(path) else { continue };
        let defined = declaration.defining_library.as_str();
        let physical = if standard && !requested.contains(defined) {
            embedded.insert(defined.to_owned());
            "std"
        } else {
            defined
        };
        let owner = libraries.entry(physical).or_default();
        owner.insert_definition(declaration, item);
        if let Some((alias, exporter)) = declaration.alias.as_ref().zip(declaration.exporting_library.as_deref()) {
            if !standard || requested.contains(exporter) {
                let library = libraries.entry(exporter).or_default();
                library.aliases.insert(alias, Definition { declaration, item });
                library.paths.insert(path, alias);
            }
        } else {
            owner.paths.insert(path, &declaration.definition);
        }
    }
    for (path, item) in &facts.items {
        if facts.declarations.contains_key(path) {
            continue;
        }
        // A dynamic receiver's auxiliary method record belongs to the crate of its principal.
        let owner = rust_thread_safety_owner(path).unwrap_or(path);
        let owner = owner.strip_prefix("dyn ").unwrap_or(owner);
        let library = owner.split("::").next().unwrap_or(owner);
        let library = if !libraries.contains_key(library) && !owner.contains("::") {
            "core"
        } else {
            library
        };
        if let Some(library) = libraries.get_mut(library) {
            library.metadata.insert(path, item);
        }
    }
    let mut implementations = Implementations::default();
    for library in libraries.values_mut() {
        library.bind_implementations(&mut implementations, false)?;
    }
    for (key, template) in implementations.0 {
        let (defining, _) = template
            .definition
            .as_deref()
            .unwrap_or("synthetic::")
            .split_once("::")
            .ok_or_else(|| invalid("native impl lacks a defining crate"))?;
        let physical = if standard && !requested.contains(defining) {
            embedded.insert(defining.to_owned());
            "std"
        } else {
            defining
        };
        libraries
            .entry(physical)
            .or_default()
            .implementations
            .0
            .insert(key, template);
    }
    Ok((libraries, embedded.into_iter().collect()))
}

/// Prefer a declared signature over its auxiliary thread-safety projection and a direct binding over an alias.
fn preferred(candidate: &Definition<'_>, existing: &Definition<'_>) -> bool {
    let rank = |value: &Definition<'_>| {
        (
            !matches!(value.item.kind, RustItemKind::ThreadSafety(_)),
            value.declaration.alias.is_none(),
            value.item.visibility == RustVisibility::Public,
        )
    };
    rank(candidate) > rank(existing)
}

impl<'a> NativeLibrary<'a> {
    /// Keep the defining signature and its distinct thread-safety evidence once per declaration.
    fn insert_definition(&mut self, declaration: &'a NativeDeclaration, item: &'a RustItemMetadata) {
        if matches!(item.kind, RustItemKind::ThreadSafety(_)) {
            self.thread_safety.insert(&declaration.definition, item);
        }
        let selected = Definition { declaration, item };
        let definition = self
            .definitions
            .entry(&declaration.definition)
            .or_insert_with(|| Definition { declaration, item });
        if preferred(&selected, definition) {
            *definition = selected;
        }
    }

    /// Bind each signature to its ordered candidates. Mixed Loaves may retain names from independent extractions.
    fn bind_implementations(
        &mut self,
        implementations: &mut Implementations<'a>,
        mixed: bool,
    ) -> Result<(), LibraryManifestError> {
        for (&key, definition) in &self.definitions {
            let signature = implementation_spellings::select(
                implementations,
                mixed.then_some(&mut self.implementation_aliases),
                implementation_templates(&definition.item.kind),
            )?;
            let structural = self
                .thread_safety
                .get(key)
                .and_then(|item| match &item.kind {
                    RustItemKind::ThreadSafety(evidence) => Some(evidence.implementations.as_slice()),
                    _ => None,
                })
                .unwrap_or_default();
            let structural = implementation_spellings::select(
                implementations,
                mixed.then_some(&mut self.implementation_aliases),
                structural.iter().map(|implementation| &implementation.template),
            )?;
            self.implementation_keys
                .insert(key, ImplementationKeys { signature, structural });
        }
        Ok(())
    }

    /// Encode each defining declaration and re-export once, with a separate index for source spellings.
    fn into_records(
        self,
        type_index: Option<&NativeTypeIndex>,
        embedded_owners: Vec<String>,
        embedded_home: Option<String>,
        seal: bool,
    ) -> Result<Vec<CompilerRecord>, LibraryManifestError> {
        let mut records = Vec::with_capacity(self.definitions.len() + self.aliases.len() + 1);
        let metadata = self
            .metadata
            .iter()
            .map(|(path, item)| (*path, RustTypeAliasLookup::from_item(item).into_alias()))
            .collect::<Vec<_>>();
        for (path, item) in self.metadata {
            records.push(CompilerRecord {
                family: RecordFamily::ContractMetadata,
                index: SYNTHETIC_ORDINAL,
                name: path.to_owned(),
                value: fact_value::encode(item)?,
            });
        }
        for (key, definition) in self.definitions {
            let evidence = self.thread_safety.get(key).copied();
            let implementations = self
                .implementation_keys
                .get(key)
                .ok_or_else(|| invalid("native declaration has no implementation inventory"))?;
            records.push(native_record(
                key,
                definition.definition_row(evidence, implementations)?,
            )?);
        }
        for (key, template) in self.implementations.0 {
            records.push(native_record(&key, implementation_row(&key, template)?)?);
        }
        for (key, alias) in self.implementation_aliases {
            records.push(native_record(&key, alias)?);
        }
        for (key, binding) in self.aliases {
            records.push(native_record(key, binding.alias_row()?)?);
        }
        let revisions = if seal {
            let mut revisions: Vec<_> = records
                .iter()
                .map(|row| (row.key(), format!("{:x}", Sha256::digest(&row.value))))
                .collect();
            revisions.sort_unstable_by(|left, right| left.0.cmp(&right.0));
            revisions
        } else {
            Vec::new()
        };
        records.push(CompilerRecord {
            family: RecordFamily::ContractMetadata,
            index: REACHABLE_DECLARATION_ORDINAL,
            name: PATH_INDEX.into(),
            value: fact_value::encode(&NativePathIndex {
                declarations: self
                    .paths
                    .into_iter()
                    .map(|(path, key)| (path, key.kind, (path != key.identity).then_some(key.identity.as_str())))
                    .collect::<Vec<_>>(),
                metadata,
                type_index,
                embedded_owners,
                embedded_home,
                revisions,
            })?,
        });
        Ok(records)
    }
}

type TypePaths<'a> = Vec<(&'a RustTypeIdentity, &'a str)>;
type OwnedTypePaths = Vec<(RustTypeIdentity, String)>;

/// Store typed public name routes without serializing native identities as text map keys.
#[derive(Deserialize, Serialize)]
struct TypeIndex<D, R> {
    definitions: D,
    roots: R,
}

type OwnedTypeIndex = TypeIndex<Vec<(String, RustTypeIdentity)>, Vec<(String, u64, OwnedTypePaths)>>;

/// Write the name index once and let other libraries select its exact revision.
fn publish_type_index(
    libraries: &BTreeMap<&str, NativeLibrary<'_>>,
    names: &RustTypeNames,
) -> Result<Option<(NativeTypeIndex, CompilerRecord)>, LibraryManifestError> {
    if names.definitions.is_empty() && names.roots.is_empty() {
        return Ok(None);
    }
    let library = libraries
        .keys()
        .next()
        .ok_or_else(|| invalid("native type index has no owner"))?;
    let record = type_index(names)?;
    let revision = format!("{:x}", Sha256::digest(&record.value));
    Ok(Some((
        NativeTypeIndex {
            library: (*library).into(),
            revision,
        },
        record,
    )))
}

/// Keep public type-name projections apart from declaration signature values.
fn type_index(names: &RustTypeNames) -> Result<CompilerRecord, LibraryManifestError> {
    let roots = names
        .roots
        .iter()
        .map(|(name, root)| {
            let paths: TypePaths<'_> = root
                .paths
                .iter()
                .map(|(identity, path)| (identity, path.as_str()))
                .collect();
            (name, root.crate_id, paths)
        })
        .collect::<Vec<_>>();
    Ok(CompilerRecord {
        family: RecordFamily::ContractMetadata,
        index: REACHABLE_DECLARATION_ORDINAL,
        name: TYPE_INDEX.into(),
        value: fact_value::encode(&TypeIndex {
            definitions: names.definitions.iter().collect::<Vec<_>>(),
            roots,
        })?,
    })
}

/// A checked Rust publication and its compact spelling index. Other libraries' indexes open only on reference.
#[derive(Debug)]
pub(crate) struct NativeLibraryReader {
    pub(crate) path: PathBuf,
    pub(crate) name: String,
    paths: OwnedPathIndex,
    /// Encoded sizes of the two tables loaded when the publication is admitted.
    pub(crate) index_input_bytes: u64,
    records: Mutex<PublishedFactSet>,
    dependencies: Mutex<BTreeMap<String, PublishedFactSet>>,
    names: OnceLock<Result<Option<Arc<TypeNameSlot>>, String>>,
    implementations: ImplementationRows<Metadata>,
    implementation_aliases: ImplementationRows<NativeImplementationAlias>,
}

type RetainedTypeNames = Mutex<BTreeMap<Arc<str>, Weak<TypeNameSlot>>>;
static RETAINED_TYPE_NAMES: OnceLock<RetainedTypeNames> = OnceLock::new();

/// One live revision's published type names. Independent archive opens share the first successful decode.
#[derive(Debug)]
struct TypeNameSlot {
    revision: Arc<str>,
    admission: Mutex<()>,
    value: OnceLock<RustTypeNames>,
}

impl TypeNameSlot {
    /// Select a live revision under the global directory lock, releasing it before opening any payload.
    fn select(revision: &str) -> Result<Arc<Self>, LibraryManifestError> {
        let mut retained = RETAINED_TYPE_NAMES
            .get_or_init(Mutex::default)
            .lock()
            .map_err(|_| invalid("native type names are unavailable"))?;
        if let Some(slot) = retained.get(revision).and_then(Weak::upgrade) {
            return Ok(slot);
        }
        let slot = Arc::new(Self {
            revision: Arc::from(revision),
            admission: Mutex::default(),
            value: OnceLock::new(),
        });
        retained.insert(Arc::clone(&slot.revision), Arc::downgrade(&slot));
        Ok(slot)
    }

    /// The first readable archive supplies the shared value. A failed read leaves the revision available to others.
    fn admit(
        &self,
        read: impl FnOnce() -> Result<RustTypeNames, LibraryManifestError>,
    ) -> Result<(), LibraryManifestError> {
        if self.value.get().is_none() {
            let _guard = self
                .admission
                .lock()
                .map_err(|_| invalid("native type-name admission is unavailable"))?;
            if self.value.get().is_none() {
                let _ = self.value.set(read()?);
            }
        }
        Ok(())
    }
}

impl Drop for TypeNameSlot {
    /// Retire the dead directory entry unless another reader already replaced it with a new slot.
    fn drop(&mut self) {
        if let Some(mut retained) = RETAINED_TYPE_NAMES.get().and_then(|store| store.lock().ok())
            && retained
                .get(self.revision.as_ref())
                .is_some_and(|slot| std::ptr::eq(slot.as_ptr(), self))
        {
            retained.remove(self.revision.as_ref());
        }
    }
}

impl NativeLibraryReader {
    /// Admit the archive's byte ranges and the source spelling index without decoding any declarations.
    pub(crate) fn open(path: &Path) -> Result<Self, LibraryManifestError> {
        Self::open_selected(path, None)
    }

    /// Admit a mixed facet only when the library's publication names its exact native directory revision.
    pub(crate) fn open_mixed(path: &Path, expected: &str) -> Result<Self, LibraryManifestError> {
        let digest = expected
            .strip_prefix(NATIVE_RECORD_REVISION)
            .ok_or_else(|| invalid("compiled Rust facet has an unrecognized publication revision"))?;
        Self::open_selected(path, Some(digest))
    }

    /// Select either the installed Rust crate directory or a mixed Loaf's authenticated range index.
    fn open_selected(path: &Path, revision: Option<&str>) -> Result<Self, LibraryManifestError> {
        let (mut records, marker) = PublishedFactSet::from_publication(path)?;
        let address = metadata_address(PATH_INDEX, REACHABLE_DECLARATION_ORDINAL);
        let slot = records
            .selected_slot(&address, revision)
            .map_err(|error| invalid(error.to_string()))?
            .ok_or_else(|| invalid("missing native path index in the selected publication"))?;
        let paths = records.read_slot(slot).map_err(|error| invalid(error.to_string()))?;
        let index_input_bytes = records.directory_bytes().saturating_add(paths.len() as u64);
        Ok(Self {
            path: path.to_path_buf(),
            name: marker.name,
            paths: decode_paths(&paths)?,
            index_input_bytes,
            records: Mutex::new(records),
            dependencies: Mutex::default(),
            names: OnceLock::new(),
            implementations: ImplementationRows::default(),
            implementation_aliases: ImplementationRows::default(),
        })
    }

    /// List source paths in this library without opening their declaration values.
    pub(crate) fn paths(&self) -> impl Iterator<Item = &str> {
        self.paths
            .declarations
            .keys()
            .chain(self.paths.metadata.keys())
            .map(String::as_str)
    }

    /// Read the number of admitted paths from the index.
    pub(crate) fn len(&self) -> usize {
        self.paths.declarations.len() + self.paths.metadata.len()
    }

    /// Tell whether a path is present without decoding its signature.
    pub(crate) fn contains(&self, path: &str) -> bool {
        self.paths.declarations.contains_key(path) || self.paths.metadata.contains_key(path)
    }

    /// Project the selected definition's stable key without restoring its item signature. A synthetic metadata
    /// row claims its spelling but owns no declaration. A re-export proves its binding through its own checked row.
    pub(crate) fn declaration_identity(
        &self,
        path: &str,
    ) -> Result<Option<Option<(String, LibraryDeclarationKey)>>, LibraryManifestError> {
        let Some(key) = self.paths.declarations.get(path) else {
            return Ok(self.paths.metadata.contains_key(path).then_some(None));
        };
        let key = if key.kind == LibraryDeclarationKind::Alias {
            let alias = self.read_alias(key)?;
            alias_target(alias.references)?
        } else {
            key.clone()
        };
        Ok(Some(Some((defining_library(&key)?.to_owned(), key))))
    }

    /// Load the optional type routing index once and share it with the library's checked lookups.
    pub(crate) fn type_names(&self) -> Result<Option<&RustTypeNames>, String> {
        let selected = self
            .names
            .get_or_init(|| self.read_type_index().map_err(|error| error.to_string()))
            .as_ref()
            .map_err(Clone::clone)?;
        selected
            .as_ref()
            .map(|slot| {
                slot.value
                    .get()
                    .ok_or_else(|| "selected native type-name slot has no value".to_owned())
            })
            .transpose()
    }

    /// Restore the admitted meaning of one path. An alias follows its exact definition key into the owning set.
    pub(crate) fn get(
        &self,
        path: &str,
        project: Option<&dyn Fn(&str) -> Option<String>>,
        view: RustSignatureView<'_>,
    ) -> Result<Option<NativeLookup>, LibraryManifestError> {
        let Some(key) = self.paths.declarations.get(path) else {
            if !self.paths.metadata.contains_key(path) {
                return Ok(None);
            }
            let mut records = self
                .records
                .lock()
                .map_err(|_| invalid("native record set is unavailable"))?;
            let value = self.read_native_value(&mut records, &metadata_address(path, SYNTHETIC_ORDINAL))?;
            let mut item: RustItemMetadata = match project {
                Some(project) => decode_projected(&value, &project).map_err(invalid)?,
                None => fact_value::decode(&value)?,
            };
            // Metadata-only selectors (including enum constructors) still name the path the consumer looked up.
            item.canonical_path = path.to_owned();
            return Ok(Some(NativeLookup::from(item)));
        };
        let binding = if key.kind == LibraryDeclarationKind::Alias {
            self.read_alias(key)?
        } else {
            self.read_definition(defining_library(key)?, key)?
        };
        let exported = binding.exported;
        let (key, row, alias) = if key.kind == LibraryDeclarationKind::Alias {
            let alias = NativeAliasBinding {
                key: key.clone(),
                library: binding.library,
                definition_path: internal_models_native::library_native_binding::decode(binding.signature)
                    .map_err(invalid)?,
            };
            let target = alias_target(binding.references)?;
            let definition = self.read_definition(defining_library(&target)?, &target)?;
            (target, definition, Some(alias))
        } else {
            (key.clone(), binding, None)
        };
        let templates = |keys: &[LibraryDeclarationKey], project: &dyn Fn(&str) -> Option<String>| {
            keys.iter()
                .map(|key| view.implementation(key, || self.read_implementation(key, project)))
                .collect::<Result<Vec<_>, _>>()
        };
        restore_native(
            path,
            key,
            row,
            exported,
            alias,
            project,
            view.keeps_definition(),
            templates,
        )
        .map(Some)
    }

    /// Resolve a checked alias's small target payload without restoring the definition's full signature.
    pub(crate) fn get_type_alias(&self, path: &str) -> Result<Option<RustTypeAliasLookup>, LibraryManifestError> {
        let Some(key) = self.paths.declarations.get(path) else {
            return Ok(self.paths.metadata.get(path).map(|alias| {
                alias
                    .clone()
                    .map_or(RustTypeAliasLookup::NotAlias, RustTypeAliasLookup::Alias)
            }));
        };
        let target;
        let key = if key.kind == LibraryDeclarationKind::Alias {
            let alias = self.read_alias(key)?;
            target = alias_target(alias.references)?;
            &target
        } else {
            key
        };
        if key.kind != LibraryDeclarationKind::TypeAlias {
            return Ok(Some(RustTypeAliasLookup::NotAlias));
        }
        let row = self.read_definition(defining_library(key)?, key)?;
        let value = row
            .storage
            .ok_or_else(|| invalid("native type alias has no target payload"))?;
        let alias: RustTypeAlias = fact_value::decode_embedded(value)?;
        Ok(Some(RustTypeAliasLookup::Alias(alias)))
    }

    /// Decode the name routes when type projection first needs them.
    fn read_type_index(&self) -> Result<Option<Arc<TypeNameSlot>>, LibraryManifestError> {
        let Some(reference) = self.paths.type_index.as_ref() else {
            return Ok(None);
        };
        let key = metadata_address(TYPE_INDEX, REACHABLE_DECLARATION_ORDINAL);
        let names = self.with_set(&reference.library, |records| {
            let slot = records
                .selected_slot(&key, Some(&reference.revision))
                .map_err(|error| invalid(error.to_string()))?
                .ok_or_else(|| invalid("native type name index omitted its selected record"))?;
            let names = TypeNameSlot::select(&reference.revision)?;
            names.admit(|| {
                let bytes = records.read_slot(slot).map_err(|error| invalid(error.to_string()))?;
                decode_type_names(&bytes)
            })?;
            Ok(names)
        })?;
        Ok(Some(names))
    }

    /// Validate a re-export in the publication that indexed its spelling. A mixed Loaf can import a Rust crate under
    /// an extern alias, so the lookup prefix can differ from the rustc crate name recorded by the alias row.
    fn read_alias(&self, key: &LibraryDeclarationKey) -> Result<LibraryDeclarationRow, LibraryManifestError> {
        let address = record_address(RecordFamily::Alias, REACHABLE_DECLARATION_ORDINAL, &key.identity);
        let value = self.with_set(&self.name, |records| self.read_native_value(records, &address))?;
        let row = decode_library_declaration(key, &value).map_err(invalid)?;
        if row.language != "rust"
            || row.library.is_empty()
            || (self.paths.revisions.is_empty() && row.library != self.name)
        {
            return Err(invalid(format!(
                "native alias `{}` has another exporting library or language",
                key.identity
            )));
        }
        Ok(row)
    }

    /// Open or reuse the recorded owner, and verify that the selected row names its exact definition key.
    fn read_definition(
        &self,
        library: &str,
        key: &LibraryDeclarationKey,
    ) -> Result<LibraryDeclarationRow, LibraryManifestError> {
        let address = record_address(
            declaration_family(key.kind)?,
            REACHABLE_DECLARATION_ORDINAL,
            &key.identity,
        );
        let physical = if self.paths.embedded_owners.iter().any(|owner| owner == library) {
            self.paths.embedded_home.as_deref().unwrap_or(&self.name)
        } else {
            library
        };
        let value = self.with_set(physical, |records| self.read_native_value(records, &address))?;
        let row = decode_library_declaration(key, &value).map_err(invalid)?;
        if row.library != library || row.language != "rust" {
            return Err(invalid(format!(
                "native record `{}` has another defining library or language",
                key.identity
            )));
        }
        Ok(row)
    }

    /// Restore one addressed template and its admitted spellings before projecting names for the consuming unit.
    fn read_implementation(
        &self,
        key: &LibraryDeclarationKey,
        project: &dyn Fn(&str) -> Option<String>,
    ) -> Result<RustImplementedTrait, LibraryManifestError> {
        let alias = implementation_spellings::is_alias(key)
            .then(|| self.implementation_alias(key))
            .transpose()?;
        let key = alias.as_ref().map_or(key, |alias| &alias.target);
        if key.kind != LibraryDeclarationKind::TraitImplementation {
            return Err(invalid("native signature selected a non-implementation record"));
        }
        let retained = self.implementations.retain(
            key,
            || invalid("implementation row store is unavailable"),
            || {
                let signature = self.read_definition(defining_library(key)?, key)?.signature;
                let source_bytes = signature.len();
                Ok((
                    internal_models_native::library_trait_implementation::read_metadata(signature).map_err(invalid)?,
                    source_bytes,
                ))
            },
        )?;
        // The name projection owns its copy. The memo retains the authenticated names for other consumers.
        let mut metadata = Arc::unwrap_or_clone(retained);
        if let Some(alias) = alias.as_ref() {
            implementation_spellings::restore(&mut metadata, &alias.spellings)?;
        }
        let template = restore_projected(metadata, &project).map_err(invalid)?;
        Ok(address_implementation(template, key))
    }

    /// Keep a spelling alias's exact target and text substitutions without using the definition memo's capacity.
    fn implementation_alias(
        &self,
        key: &LibraryDeclarationKey,
    ) -> Result<Arc<NativeImplementationAlias>, LibraryManifestError> {
        self.implementation_aliases.retain(
            key,
            || invalid("implementation spelling store is unavailable"),
            || {
                let row = self.read_definition(defining_library(key)?, key)?;
                let target = alias_target(row.references)?;
                let source_bytes = row.signature.len().saturating_add(target.identity.len());
                let spellings = implementation_spellings::decode(key, &target, row.signature)?;
                Ok((NativeImplementationAlias { target, spellings }, source_bytes))
            },
        )
    }

    /// Verify the selected range against the native index authenticated by the mixed Loaf's metadata.
    fn read_native_value(
        &self,
        records: &mut PublishedFactSet,
        address: &str,
    ) -> Result<Vec<u8>, LibraryManifestError> {
        if self.paths.revisions.is_empty() {
            return required_value(records, address);
        }
        let slot = self
            .paths
            .revisions
            .binary_search_by(|(key, _)| key.as_str().cmp(address))
            .map_err(|_| invalid("native directory omitted its selected declaration revision"))?;
        records
            .read_at_revision(address, &self.paths.revisions[slot].1)
            .map_err(|error| invalid(error.to_string()))?
            .ok_or_else(|| invalid("missing native declaration range"))
    }

    /// Keep a lease on the opened publication while reading one selected byte range from it.
    fn with_set<T>(
        &self,
        library: &str,
        read: impl FnOnce(&mut PublishedFactSet) -> Result<T, LibraryManifestError>,
    ) -> Result<T, LibraryManifestError> {
        if library == self.name {
            let mut records = self
                .records
                .lock()
                .map_err(|_| invalid("native record set is unavailable"))?;
            read(&mut records)
        } else {
            let mut opened = self
                .dependencies
                .lock()
                .map_err(|_| invalid("native dependency records are unavailable"))?;
            let records = match opened.entry(library.to_owned()) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => entry.insert(self.open_dependency(library)?),
            };
            read(records)
        }
    }

    /// A cross-library definition is in a sibling publication of this exact native toolchain generation.
    fn open_dependency(&self, name: &str) -> Result<PublishedFactSet, LibraryManifestError> {
        let root = self
            .path
            .parent()
            .and_then(Path::parent)
            .ok_or_else(|| invalid("native publication has no library root"))?;
        let stem = incan_loaf_names::artifact_stem(name);
        let (records, marker) = PublishedFactSet::from_publication(&root.join(&stem).join(format!("{stem}.incnlib")))?;
        if marker.name != name {
            return Err(invalid(format!(
                "native publication names `{}` instead of `{name}`",
                marker.name
            )));
        }
        Ok(records)
    }
}

/// Move the selected Crumb name routes into the checker’s borrowed type-selection index.
fn decode_type_names(bytes: &[u8]) -> Result<RustTypeNames, LibraryManifestError> {
    let decoded: OwnedTypeIndex = fact_value::decode(bytes)?;
    let roots = decoded
        .roots
        .into_iter()
        .map(|(name, crate_id, paths)| {
            (
                name,
                RustPublicRoot {
                    crate_id,
                    paths: paths.into_iter().collect(),
                },
            )
        })
        .collect();
    Ok(RustTypeNames {
        definitions: decoded.definitions.into_iter().collect(),
        roots,
    })
}

/// An extracted re-export names one definition rather than forwarding through another binding.
fn alias_target(references: Vec<LibraryDeclarationKey>) -> Result<LibraryDeclarationKey, LibraryManifestError> {
    let [target] = <[LibraryDeclarationKey; 1]>::try_from(references)
        .map_err(|_| invalid("native alias must name exactly one definition"))?;
    if target.kind == LibraryDeclarationKind::Alias {
        return Err(invalid("native alias names another alias"));
    }
    Ok(target)
}

/// Read the owning crate from rustc's qualified definition identity.
fn defining_library(key: &LibraryDeclarationKey) -> Result<&str, LibraryManifestError> {
    key.identity
        .split_once("::")
        .map(|(library, _)| library)
        .ok_or_else(|| invalid("native definition has no crate identity"))
}

/// Address one compiler-owned native index or namespace metadata record.
fn metadata_address(name: &str, ordinal: usize) -> String {
    record_address(RecordFamily::ContractMetadata, ordinal, name)
}

/// Read the exact verified byte range for a previously selected address.
fn required_value(records: &mut PublishedFactSet, key: &str) -> Result<Vec<u8>, LibraryManifestError> {
    records
        .read(key)
        .map_err(|error| invalid(error.to_string()))?
        .ok_or_else(|| invalid(format!("native record set has no `{key}`")))
}

/// Label a refused native record rather than treating corrupt data as an absent Rust item.
fn invalid(message: impl Into<String>) -> LibraryManifestError {
    LibraryManifestError::Invalid(message.into())
}

/// Use the one registered kind shared by both source facets.
fn declaration_family(kind: LibraryDeclarationKind) -> Result<RecordFamily, LibraryManifestError> {
    RecordFamily::ALL
        .into_iter()
        .find(|family| family.as_str() == kind.name())
        .ok_or_else(|| LibraryManifestError::Invalid("unregistered Rust declaration kind".into()))
}

/// Create a new staging directory without replacing an earlier publication.
fn create_directory(path: &Path) -> Result<(), LibraryManifestError> {
    fs::create_dir(path).map_err(|source| LibraryManifestError::Read {
        path: path.to_owned(),
        source,
    })
}
