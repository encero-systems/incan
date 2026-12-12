//! Publish rustc's extraction as the same declaration models used by Incan Loaves.

mod implementation_spellings;

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use incan_lang::interop::metadata::rust_thread_safety_owner;
use incan_lang::interop::{RustAutoTraitImpl, RustImplementedTrait, RustItemKind, RustItemMetadata, RustVisibility};
use internal_models_native::library_declaration_rows::{
    LibraryDeclarationKey, LibraryDeclarationKind, LibraryDeclarationRow, decode_library_declaration,
    encode_library_declaration,
};
use internal_models_native::library_fact_values::{
    Metadata, MetadataEntry, decode_projected, encode_embedded, project as project_metadata, read_embedded, restore,
    restore_projected,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::compiler_records::{CompilerRecord, REACHABLE_DECLARATION_ORDINAL, RecordFamily, record_address};
use super::{LibraryManifest, LibraryManifestError, LibraryRustAbi, fact_set::PublishedFactSet, fact_value};
use crate::rust_abi_cache::{
    ImplementationRows, Implementations, NativeDeclaration, NativeFacts, NativeLookup, RustPublicRoot, RustTypeAlias,
    RustTypeAliasLookup, RustTypeIdentity, RustTypeNames, address_implementation, attach_implementations,
    implementation_templates,
};
use implementation_spellings::{SpellingAliases, Substitutions};

const PATH_INDEX: &str = "native-paths/4";
const IMPLEMENTATION_SLOTS: &str = "implementation_slots";
const STRUCTURAL_IMPLEMENTATIONS: &str = "structural_implementations";
/// Digest prefix that selects a native record directory within a mixed Loaf.
pub(crate) const NATIVE_RECORD_REVISION: &str = "crumb:sha256:";
const TYPE_INDEX: &str = "native-type-names";
const SYNTHETIC_ORDINAL: usize = REACHABLE_DECLARATION_ORDINAL + 1;
const THREAD_SAFETY_FIELD: &str = "thread_safety";

/// Exact Rust facts selected for a definition while building its library's record set.
struct Definition<'a> {
    declaration: &'a NativeDeclaration,
    item: &'a RustItemMetadata,
}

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

/// Checked Rust fields shared by a definition and each of its public bindings.
#[derive(Deserialize, Serialize)]
struct NativeSignature<P, K> {
    path: P,
    kind: K,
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

impl Definition<'_> {
    /// Retain the checked signature, its auto-trait evidence, and the body digest that rustc exposes to consumers.
    fn definition_row(
        &self,
        evidence: Option<&RustItemMetadata>,
        implementations: &ImplementationKeys,
    ) -> Result<LibraryDeclarationRow, LibraryManifestError> {
        let mut references = self.declaration.references.clone();
        references.extend_from_slice(&implementations.signature);
        references.extend_from_slice(&implementations.structural);
        references.sort_unstable();
        references.dedup();
        let signature_slots = reference_slots(&references, &implementations.signature)?;
        let structural_slots = reference_slots(&references, &implementations.structural)?;
        let signature = NativeSignature {
            path: self.item.definition_path.as_deref(),
            kind: (!matches!(self.item.kind, RustItemKind::ThreadSafety(_))).then_some(&self.item.kind),
        };
        let mut signature = project_metadata(&signature).map_err(invalid)?;
        replace_implementation_templates(&mut signature, &self.item.kind, &signature_slots)?;
        if let Some(item) = evidence {
            write_structural_evidence(&mut signature, item, &structural_slots)?;
        }
        let storage = if self.declaration.definition.kind == LibraryDeclarationKind::TypeAlias {
            let fields = type_signature_fields(&mut signature)?;
            let mut alias = fields
                .extract_if(.., |field| is_type_alias_field(&field.key))
                .collect::<Vec<_>>();
            let target = alias
                .iter_mut()
                .find(|field| field.key == "alias_target")
                .filter(|field| matches!(&field.value, Metadata::Text(_)))
                .ok_or_else(|| invalid("native type alias is missing its checked target"))?;
            target.key = "target".into();
            Some(encode_embedded(&Metadata::Map(alias)).map_err(invalid)?)
        } else {
            (!self.declaration.fields.is_empty())
                .then(|| fact_value::encode_embedded(&self.declaration.fields))
                .transpose()?
        };
        Ok(LibraryDeclarationRow {
            language: "rust".into(),
            library: self.declaration.defining_library.clone(),
            exported: self.item.visibility == RustVisibility::Public,
            signature: encode_embedded(&signature).map_err(invalid)?,
            signature_positions: None,
            references,
            storage,
            body_digest: self.declaration.body_digest.clone(),
        })
    }

    /// Preserve the source binding while naming its definition by key, including cross-library aliases.
    fn alias_row(&self) -> Result<LibraryDeclarationRow, LibraryManifestError> {
        let owner = self
            .declaration
            .exporting_library
            .as_ref()
            .ok_or_else(|| LibraryManifestError::Invalid("Rust re-export has no exporting library".into()))?;
        Ok(LibraryDeclarationRow {
            language: "rust".into(),
            library: owner.clone(),
            exported: self.item.visibility == RustVisibility::Public,
            signature: fact_value::encode_embedded(&self.item.definition_path)?,
            signature_positions: None,
            references: vec![self.declaration.definition.clone()],
            storage: None,
            body_digest: None,
        })
    }
}

/// Keep the checker order as ordinal references into the common declaration's sorted, distinct reference set.
fn reference_slots(
    references: &[LibraryDeclarationKey],
    keys: &[LibraryDeclarationKey],
) -> Result<Vec<u32>, LibraryManifestError> {
    keys.iter()
        .map(|key| {
            let index = references
                .binary_search(key)
                .map_err(|_| invalid("missing native implementation reference"))?;
            u32::try_from(index).map_err(|error| invalid(error.to_string()))
        })
        .collect()
}

/// Store structural proof flags and ordered reference slots beside its signature. An implementation selected
/// by both the signature and the proof still occupies one declaration reference.
fn write_structural_evidence(
    signature: &mut Metadata,
    item: &RustItemMetadata,
    slots: &[u32],
) -> Result<(), LibraryManifestError> {
    let RustItemKind::ThreadSafety(evidence) = &item.kind else {
        return Err(invalid("expected native structural evidence"));
    };
    if slots.len() != evidence.implementations.len() {
        return Err(invalid(
            "native structural evidence has a mismatched implementation inventory",
        ));
    }
    let bindings = slots
        .iter()
        .zip(&evidence.implementations)
        .map(|(&slot, implementation)| (slot, implementation.negative, implementation.complete))
        .collect::<Vec<_>>();
    let mut projected = project_metadata(&NativeSignature {
        path: item.definition_path.as_deref(),
        kind: &item.kind,
    })
    .map_err(invalid)?;
    clear_template_list(&mut projected, "ThreadSafety", "implementations")?;
    let fields = signature_fields(signature)?;
    fields.push(MetadataEntry {
        key: THREAD_SAFETY_FIELD.into(),
        value: projected,
    });
    fields.push(MetadataEntry {
        key: STRUCTURAL_IMPLEMENTATIONS.into(),
        value: project_metadata(&bindings).map_err(invalid)?,
    });
    Ok(())
}

/// Retain the signature's ordered selectors even when the common declaration sorts and deduplicates references.
fn replace_implementation_templates(
    signature: &mut Metadata,
    kind: &RustItemKind,
    slots: &[u32],
) -> Result<(), LibraryManifestError> {
    let (variant, field) = match kind {
        RustItemKind::Type(_) => ("Type", "implemented_traits"),
        RustItemKind::Trait(_) => ("Trait", "implementations"),
        _ => return Ok(()),
    };
    clear_template_list(signature, variant, field)?;
    signature_fields(signature)?.push(MetadataEntry {
        key: IMPLEMENTATION_SLOTS.into(),
        value: project_metadata(slots).map_err(invalid)?,
    });
    Ok(())
}

/// Replace an inline metadata list with the empty checker field that the reader will fill from references.
fn clear_template_list(signature: &mut Metadata, variant: &str, field: &str) -> Result<(), LibraryManifestError> {
    let kind = signature_fields(signature)?
        .iter_mut()
        .find(|field| field.key == "kind")
        .ok_or_else(|| invalid("native signature lacks its kind"))?;
    let alternative = signature_fields(&mut kind.value)?
        .iter_mut()
        .find(|field| field.key == variant)
        .ok_or_else(|| invalid("native signature lacks its declared alternative"))?;
    let retained = signature_fields(&mut alternative.value)?
        .iter_mut()
        .find(|entry| entry.key == field)
        .ok_or_else(|| invalid("native signature lacks its implementation list"))?;
    retained.value = Metadata::List(Vec::new());
    Ok(())
}

/// Publish a single native template in its defining library, independently of any one type or trait signature.
fn implementation_row(
    key: &LibraryDeclarationKey,
    template: &RustImplementedTrait,
) -> Result<LibraryDeclarationRow, LibraryManifestError> {
    Ok(LibraryDeclarationRow {
        language: "rust".into(),
        library: defining_library(key)?.to_owned(),
        exported: false,
        signature: fact_value::encode_embedded(template)?,
        signature_positions: None,
        references: Vec::new(),
        storage: None,
        body_digest: None,
    })
}

/// Borrow the checked signature's fields before choosing the declaration projection that consumes them.
fn signature_fields(signature: &mut Metadata) -> Result<&mut Vec<MetadataEntry>, LibraryManifestError> {
    match signature {
        Metadata::Map(fields) => Ok(fields),
        _ => Err(invalid("native declaration has no checked signature fields")),
    }
}

/// Find the checked type payload without reconstructing the type's methods or implementations.
fn type_signature_fields(signature: &mut Metadata) -> Result<&mut Vec<MetadataEntry>, LibraryManifestError> {
    let kind = signature_fields(signature)?
        .iter_mut()
        .find(|field| field.key == "kind")
        .and_then(|kind| signature_fields(&mut kind.value).ok());
    kind.and_then(|kind| kind.iter_mut().find(|field| field.key == "Type"))
        .and_then(|ty| signature_fields(&mut ty.value).ok())
        .ok_or_else(|| invalid("native type alias has no checked type signature"))
}

/// Identify the fields alias-only readers read from the separate checked projection.
fn is_type_alias_field(key: &str) -> bool {
    matches!(key, "alias_target" | "type_params")
}

/// Attach the single checked alias projection before the ordinary signature decoder projects native names.
fn attach_type_alias(signature: &mut Metadata, stored: Vec<u8>) -> Result<(), LibraryManifestError> {
    let Metadata::Map(mut alias) = read_embedded(stored).map_err(invalid)? else {
        return Err(invalid("native type alias has no substitution fields"));
    };
    if alias.len() != 2
        || !alias
            .iter()
            .any(|field| field.key == "type_params" && matches!(&field.value, Metadata::List(_)))
    {
        return Err(invalid("native type alias has invalid substitution fields"));
    }
    let target = alias
        .iter_mut()
        .find(|field| field.key == "target")
        .filter(|field| matches!(&field.value, Metadata::Text(_)))
        .ok_or_else(|| invalid("native type alias has no checked target"))?;
    target.key = "alias_target".into();
    let fields = type_signature_fields(signature)?;
    // Older rows repeated the two fields in the signature. Both layouts select the checked alias projection.
    fields.retain(|field| !is_type_alias_field(&field.key));
    fields.extend(alias);
    Ok(())
}

/// Address the published declaration by its stable key in the common compiler record directory.
fn native_record(
    key: &LibraryDeclarationKey,
    row: LibraryDeclarationRow,
) -> Result<CompilerRecord, LibraryManifestError> {
    Ok(CompilerRecord {
        family: declaration_family(key.kind)?,
        index: REACHABLE_DECLARATION_ORDINAL,
        name: key.identity.clone(),
        value: encode_library_declaration(key, row).map_err(LibraryManifestError::Serialize)?,
    })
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
    names: OnceLock<Result<Option<Arc<RustTypeNames>>, String>>,
    implementations: ImplementationRows<Metadata>,
    implementation_aliases: ImplementationRows<NativeImplementationAlias>,
}

type RetainedTypeNames = Mutex<BTreeMap<String, Weak<RustTypeNames>>>;
static RETAINED_TYPE_NAMES: OnceLock<RetainedTypeNames> = OnceLock::new();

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

    /// Load the optional type routing index once and share it with the library's checked lookups.
    pub(crate) fn type_names(&self) -> Result<Option<&RustTypeNames>, String> {
        self.names
            .get_or_init(|| self.read_type_index().map_err(|error| error.to_string()))
            .as_ref()
            .map(Option::as_deref)
            .map_err(Clone::clone)
    }

    /// Restore the admitted meaning of one path. An alias follows its exact definition key into the owning set.
    pub(crate) fn get(
        &self,
        path: &str,
        project: Option<&dyn Fn(&str) -> Option<String>>,
        keep_signature: bool,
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
        let binding = self.read_definition(defining_library(key)?, key)?;
        let exported = binding.exported;
        let (key, row, alias) = if key.kind == LibraryDeclarationKind::Alias {
            let alias = NativeAliasBinding {
                key: key.clone(),
                library: binding.library,
                definition_path: fact_value::decode_embedded(binding.signature)?,
            };
            let target = alias_target(binding.references)?;
            let definition = self.read_definition(defining_library(&target)?, &target)?;
            (target, definition, Some(alias))
        } else {
            (key.clone(), binding, None)
        };
        let templates = |keys: &[LibraryDeclarationKey], project: &dyn Fn(&str) -> Option<String>| {
            keys.iter()
                .map(|key| self.read_implementation(key, project))
                .collect::<Result<Vec<_>, _>>()
        };
        restore_native(path, key, row, exported, alias, project, keep_signature, templates).map(Some)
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
            let alias = self.read_definition(defining_library(key)?, key)?;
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
    fn read_type_index(&self) -> Result<Option<Arc<RustTypeNames>>, LibraryManifestError> {
        let Some(reference) = self.paths.type_index.as_ref() else {
            return Ok(None);
        };
        let key = metadata_address(TYPE_INDEX, REACHABLE_DECLARATION_ORDINAL);
        let names = self.with_set(&reference.library, |records| {
            let slot = records
                .selected_slot(&key, Some(&reference.revision))
                .map_err(|error| invalid(error.to_string()))?
                .ok_or_else(|| invalid("native type name index omitted its selected record"))?;
            let mut retained = RETAINED_TYPE_NAMES
                .get_or_init(Mutex::default)
                .lock()
                .map_err(|_| invalid("native type names are unavailable"))?;
            retained.retain(|_, names| names.strong_count() > 0);
            if let Some(names) = retained.get(&reference.revision).and_then(Weak::upgrade) {
                return Ok(names);
            }
            let bytes = records.read_slot(slot).map_err(|error| invalid(error.to_string()))?;
            let names = Arc::new(decode_type_names(&bytes)?);
            retained.insert(reference.revision.clone(), Arc::downgrade(&names));
            Ok(names)
        })?;
        Ok(Some(names))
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
                Ok((read_embedded(signature).map_err(invalid)?, source_bytes))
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
                let spellings = fact_value::decode_embedded(row.signature)?;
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

/// Admit only explicit implementation slots of the checked reference directory before opening their records.
fn implementation_references(
    references: &[LibraryDeclarationKey],
    slots: &[u32],
) -> Result<Vec<LibraryDeclarationKey>, LibraryManifestError> {
    slots
        .iter()
        .map(|&slot| {
            let index = usize::try_from(slot).map_err(|error| invalid(error.to_string()))?;
            references
                .get(index)
                .filter(|key| {
                    key.kind == LibraryDeclarationKind::TraitImplementation || implementation_spellings::is_alias(key)
                })
                .cloned()
                .ok_or_else(|| invalid("invalid native implementation reference"))
        })
        .collect()
}

/// Restore the same template rows into either the normal signature or the structural proof's explicit edges.
fn restore_implementations(
    mut kind: RustItemKind,
    implementations: Vec<RustImplementedTrait>,
    flags: &[(bool, bool)],
) -> Result<RustItemKind, LibraryManifestError> {
    if let RustItemKind::ThreadSafety(evidence) = &mut kind {
        if !evidence.implementations.is_empty() || flags.len() != implementations.len() {
            return Err(invalid("invalid native structural implementation list"));
        }
        evidence.implementations = implementations
            .into_iter()
            .zip(flags)
            .map(|(template, &(negative, complete))| RustAutoTraitImpl {
                template,
                negative,
                complete,
            })
            .collect();
        return Ok(kind);
    }
    attach_implementations(kind, implementations).map_err(|error| invalid(error.to_string()))
}

/// Move the selected signature or thread-safety projection and layout into the checked Rust lookup.
fn restore_native(
    path: &str,
    key: LibraryDeclarationKey,
    mut row: LibraryDeclarationRow,
    exported: bool,
    alias: Option<NativeAliasBinding>,
    project: Option<&dyn Fn(&str) -> Option<String>>,
    keep_signature: bool,
    templates: impl Fn(
        &[LibraryDeclarationKey],
        &dyn Fn(&str) -> Option<String>,
    ) -> Result<Vec<RustImplementedTrait>, LibraryManifestError>,
) -> Result<NativeLookup, LibraryManifestError> {
    let changed = Cell::new(false);
    let display = |text: &str| {
        let changed_text = project.and_then(|project| project(text));
        changed.set(changed.get() || changed_text.is_some());
        changed_text
    };
    let thread_lookup = rust_thread_safety_owner(path).is_some();
    let mut metadata = read_embedded(row.signature).map_err(invalid)?;
    let fields = signature_fields(&mut metadata)?;
    let slots: Vec<u32> = fields
        .iter()
        .position(|field| field.key == IMPLEMENTATION_SLOTS)
        .map(|index| restore(fields.remove(index).value).map_err(invalid))
        .transpose()?
        .unwrap_or_default();
    let bindings: Vec<(u32, bool, bool)> = fields
        .iter()
        .position(|field| field.key == STRUCTURAL_IMPLEMENTATIONS)
        .map(|index| restore(fields.remove(index).value).map_err(invalid))
        .transpose()?
        .unwrap_or_default();
    let selecting = if thread_lookup {
        bindings.iter().map(|&(slot, _, _)| slot).collect::<Vec<_>>()
    } else {
        slots
    };
    let keys = implementation_references(&row.references, &selecting)?;
    row.references.retain(|key| {
        key.kind != LibraryDeclarationKind::TraitImplementation && !implementation_spellings::is_alias(key)
    });
    let flags = bindings
        .into_iter()
        .map(|(_, negative, complete)| (negative, complete))
        .collect::<Vec<_>>();
    let evidence = fields
        .iter()
        .position(|field| field.key == THREAD_SAFETY_FIELD)
        .map(|index| fields.remove(index).value);
    if thread_lookup {
        metadata = evidence.ok_or_else(|| invalid("native declaration has no thread-safety evidence"))?;
    }
    let storage = if thread_lookup {
        None
    } else if key.kind == LibraryDeclarationKind::TypeAlias {
        let stored = row
            .storage
            .ok_or_else(|| invalid("native type alias has no target payload"))?;
        attach_type_alias(&mut metadata, stored)?;
        None
    } else {
        row.storage
    };
    // The defining form is needed only for a checked publication that also projects consumer-visible names.
    let defining = (keep_signature && project.is_some()).then(|| metadata.clone());
    let mut signature: NativeSignature<Option<String>, RustItemKind> =
        restore_projected(metadata, &display).map_err(invalid)?;
    signature.kind = restore_implementations(signature.kind, templates(&keys, &display)?, &flags)?;
    let defining_kind = if keep_signature && changed.get() {
        let defining: NativeSignature<Option<String>, RustItemKind> =
            restore(defining.ok_or_else(|| invalid("native signature projection lost its defining facts"))?)
                .map_err(invalid)?;
        Some(restore_implementations(
            defining.kind,
            templates(&keys, &|_| None)?,
            &flags,
        )?)
    } else {
        None
    };
    let fields = storage
        .map(|bytes| {
            if project.is_some() {
                restore_projected(read_embedded(bytes).map_err(invalid)?, &display).map_err(invalid)
            } else {
                fact_value::decode_embedded(bytes)
            }
        })
        .transpose()?
        .unwrap_or_default();
    let (alias, exporting_library, definition_path) = match alias {
        Some(alias) => (
            Some(alias.key),
            Some(alias.library),
            alias.definition_path.map(|path| display(&path).unwrap_or(path)),
        ),
        None => (None, None, signature.path),
    };
    Ok(NativeLookup {
        item: RustItemMetadata {
            canonical_path: path.to_owned(),
            definition_path,
            visibility: if exported {
                RustVisibility::Public
            } else {
                RustVisibility::Restricted
            },
            kind: signature.kind,
        },
        declaration: Some(NativeDeclaration {
            definition: key,
            defining_library: row.library,
            alias,
            exporting_library,
            body_digest: row.body_digest,
            references: row.references,
            fields,
        }),
        defining_kind,
        public_type: None,
    })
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
