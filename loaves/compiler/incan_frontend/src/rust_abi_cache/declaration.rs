//! Facts whose exact origin is known at extraction. A lookup spelling and its definition have different identities.

use std::cell::RefCell;
use std::collections::BTreeMap;

use incan_lang::interop::metadata::RustStoredField;
use incan_lang::interop::metadata::rust_thread_safety_owner;
use incan_lang::interop::{
    RustAutoTraitImpl, RustImplementedTrait, RustItemKind, RustItemMetadata, RustThreadSafety, RustVisibility,
};
use internal_models_native::library_declaration_cells::InternedDeclarationCell;
pub use internal_models_native::library_declaration_rows::{LibraryDeclarationKey, LibraryDeclarationKind};
use internal_models_native::library_declaration_rows::{LibraryDeclarationRow, library_declaration_semantic_digest};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{RustAbiCacheError, RustTypeNames, strings};

/// One Rust definition and its source-visible lookup. The extractor sets these from rustc's resolved definition.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct NativeDeclaration {
    /// Definition key, independent of the public path that reaches it.
    pub definition: LibraryDeclarationKey,
    /// Library identity of the resolved definition.
    pub defining_library: String,
    /// Public path's library when it is a re-export of the definition.
    pub exporting_library: Option<String>,
    /// Stable identity of the public binding when the definition is re-exported.
    pub alias: Option<LibraryDeclarationKey>,
    /// Signature digest supplied by the defining record. Storage-only projections have no signature.
    pub signature_digest: Option<[u8; 32]>,
    /// Digest of the body available to downstream native compilation, when supplied by rustc.
    pub body_digest: Option<Vec<u8>>,
    /// Signature and storage dependencies named by their declaration keys.
    pub references: Vec<LibraryDeclarationKey>,
    /// Layout slots and their referenced declaration identities.
    pub fields: Vec<NativeStoredField>,
}

impl NativeDeclaration {
    /// Compute the digest of a declaration's body-independent Crumb signature projection.
    pub(crate) fn digest_signature(&self, exported: bool, kind: &RustItemKind) -> Result<[u8; 32], RustAbiCacheError> {
        let row = signature_row(self, exported, kind).map_err(|error| RustAbiCacheError::Record(error.to_string()))?;
        library_declaration_semantic_digest(&self.definition, row)
            .map_err(RustAbiCacheError::Record)?
            .try_into()
            .map_err(|_| RustAbiCacheError::Malformed)
    }

    /// Return the logical path in the defining crate, independent of user-level re-exports and callable overload keys.
    pub fn definition_path(&self) -> &str {
        let identity = self.definition.identity.as_str();
        if self.definition.kind == LibraryDeclarationKind::Function {
            return identity.split_once('|').map_or(identity, |(path, _)| path);
        }
        identity
    }
}

/// A storage slot in a class or enum, with named type dependencies outside the slot's own Rust carrier.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct NativeStoredField {
    pub field: RustStoredField,
    pub type_records: Vec<LibraryDeclarationKey>,
}

/// Stored structural facts of a class or enum. Parameter-only carriers such as PhantomData do not have a Rust slot.
#[derive(Deserialize, Serialize)]
struct StructuralStorage {
    fields: Vec<NativeStoredField>,
    type_params: Vec<String>,
    type_param_defaults: Vec<Option<String>>,
    structural: bool,
    implicit_parts: Vec<String>,
    implementations: Vec<DeclarationImplementation>,
}

/// One structural proof's reference to a Rust implementation and the evidence specific to this proof.
#[derive(Deserialize, Serialize)]
struct DeclarationImplementation {
    key: LibraryDeclarationKey,
    negative: bool,
    complete: bool,
}

/// The implementation rows referenced by a single native fact set, keyed independently of their readers.
#[derive(Default)]
pub(crate) struct Implementations<'a>(pub(crate) BTreeMap<LibraryDeclarationKey, &'a RustImplementedTrait>);

impl<'a> Implementations<'a> {
    /// Record every template once while preserving the selecting item's ordered candidate list.
    pub(crate) fn select(
        &mut self,
        templates: impl IntoIterator<Item = &'a RustImplementedTrait>,
    ) -> Result<Vec<LibraryDeclarationKey>, RustAbiCacheError> {
        templates.into_iter().map(|template| self.insert(template)).collect()
    }

    /// Keep a single defining row for this implementation and refuse conflicting claims to the same identity.
    fn insert(&mut self, template: &'a RustImplementedTrait) -> Result<LibraryDeclarationKey, RustAbiCacheError> {
        let (key, recorded) = self.record(template)?;
        if recorded != template {
            return Err(RustAbiCacheError::Record(format!(
                "conflicting Rust implementation facts for {}",
                key.identity
            )));
        }
        Ok(key)
    }

    /// Keep the first defining template and return it for checking a consumer's spelling of the same identity.
    pub(crate) fn record(
        &mut self,
        template: &'a RustImplementedTrait,
    ) -> Result<(LibraryDeclarationKey, &'a RustImplementedTrait), RustAbiCacheError> {
        let key = implementation_key(template)?;
        let recorded = *self.0.entry(key.clone()).or_insert(template);
        Ok((key, recorded))
    }
}

/// Candidate order is part of the checked projection. The on-disk set stores its members independently.
pub(crate) fn implementation_templates(kind: &RustItemKind) -> &[RustImplementedTrait] {
    match kind {
        RustItemKind::Type(info) => &info.implemented_traits,
        RustItemKind::Trait(info) => &info.implementations,
        _ => &[],
    }
}

/// Attach only the addressed implementations to the requesting type or trait.
pub(crate) fn attach_implementations(
    mut kind: RustItemKind,
    templates: Vec<RustImplementedTrait>,
) -> Result<RustItemKind, RustAbiCacheError> {
    match &mut kind {
        RustItemKind::Type(info) if info.implemented_traits.is_empty() => info.implemented_traits = templates,
        RustItemKind::Trait(info) if info.implementations.is_empty() => info.implementations = templates,
        RustItemKind::Type(_) | RustItemKind::Trait(_) => return Err(RustAbiCacheError::Malformed),
        _ if !templates.is_empty() => return Err(RustAbiCacheError::Malformed),
        _ => {}
    }
    Ok(kind)
}

/// A bounded or complete Rust extraction. The path index also carries namespace and diagnostic projections.
#[derive(Default)]
pub struct NativeFacts {
    /// Lookup projections consumed by the checker.
    pub items: BTreeMap<String, RustItemMetadata>,
    /// The resolved declaration behind each named item. Synthetic lookups have no declaration identity.
    pub declarations: BTreeMap<String, NativeDeclaration>,
    /// Rustc evidence for selecting public type names independently of declarations.
    pub type_names: RustTypeNames,
}

/// One selected path result, including the native declaration provenance of the winning row.
pub struct NativeLookup {
    pub item: RustItemMetadata,
    pub declaration: Option<NativeDeclaration>,
    /// The defining signature, retained for record exports when the checker projection changed it.
    pub(crate) defining_kind: Option<RustItemKind>,
    /// The public carrier this unit selects for the exact native definition, independent of the import spelling. It
    /// may be the spelled path itself; `None` means no public name route of this unit reaches the definition.
    pub(crate) public_type: Option<String>,
}

impl NativeLookup {
    /// Borrow the definition's signature before applying this unit's public name routes.
    pub fn defining_signature(&self) -> &RustItemKind {
        self.defining_kind.as_ref().unwrap_or(&self.item.kind)
    }

    /// Encode the stable signature of the selected declaration independently of its build spelling.
    pub fn signature_row(&self) -> Result<Option<LibraryDeclarationRow>, serde_json::Error> {
        self.declaration
            .as_ref()
            .map(|declaration| {
                signature_row(
                    declaration,
                    self.item.visibility == RustVisibility::Public,
                    self.defining_kind.as_ref().unwrap_or(&self.item.kind),
                )
            })
            .transpose()
    }
}

impl From<RustItemMetadata> for NativeLookup {
    /// A legacy or synthetic projection carries no defining-crate witness.
    fn from(item: RustItemMetadata) -> Self {
        Self {
            item,
            declaration: None,
            defining_kind: None,
            public_type: None,
        }
    }
}

impl NativeFacts {
    /// Begin an extraction with no resolved native definitions or path projections.
    pub fn new() -> Self {
        Self::default()
    }

    /// Seal each selected signature once before exporting both the ABI and the graph rows.
    pub fn seal_signatures(&mut self) -> Result<(), RustAbiCacheError> {
        let mut definitions = BTreeMap::new();
        for (path, declaration) in &self.declarations {
            if rust_thread_safety_owner(path).is_none()
                && let Some(item) = self.items.get(path)
            {
                select_definition(&mut definitions, declaration, item);
            }
        }
        let digests = definitions
            .into_iter()
            .map(|(key, (declaration, item))| {
                let digest = declaration.digest_signature(item.visibility == RustVisibility::Public, &item.kind)?;
                Ok((key.clone(), digest))
            })
            .collect::<Result<BTreeMap<_, _>, RustAbiCacheError>>()?;
        for declaration in self.declarations.values_mut() {
            declaration.signature_digest = digests.get(&declaration.definition).copied();
        }
        Ok(())
    }
}

/// Project the checked signature of a resolved definition into the shared declaration model.
/// Native body and storage evidence have independent readers and cannot invalidate a signature read.
pub fn rust_signature_row(
    declaration: &NativeDeclaration,
    item: &RustItemMetadata,
) -> Result<LibraryDeclarationRow, serde_json::Error> {
    signature_row(declaration, item.visibility == RustVisibility::Public, &item.kind)
}

/// Keep the declaration's signature projection distinct from its selected name and visibility.
fn signature_row(
    declaration: &NativeDeclaration,
    exported: bool,
    kind: &RustItemKind,
) -> Result<LibraryDeclarationRow, serde_json::Error> {
    Ok(LibraryDeclarationRow {
        language: "rust".into(),
        library: declaration.defining_library.clone(),
        exported,
        signature: serde_json::to_vec(kind)?,
        signature_positions: None,
        references: Vec::new(),
        storage: None,
        body_digest: None,
    })
}

/// A defining spelling takes precedence over any alias projection of that definition.
fn select_definition<'a>(
    definitions: &mut BTreeMap<&'a LibraryDeclarationKey, (&'a NativeDeclaration, &'a RustItemMetadata)>,
    declaration: &'a NativeDeclaration,
    item: &'a RustItemMetadata,
) {
    let selected = definitions
        .entry(&declaration.definition)
        .or_insert((declaration, item));
    if declaration.alias.is_none() {
        *selected = (declaration, item);
    }
}

impl<const N: usize> From<[(String, RustItemMetadata); N]> for NativeFacts {
    /// Admit already projected entries without asserting any native origin for them.
    fn from(items: [(String, RustItemMetadata); N]) -> Self {
        Self {
            items: BTreeMap::from(items),
            ..Self::default()
        }
    }
}

/// Key prefix for reference targets in the cache's index. Rust imports cannot spell these keys.
const RECORD_KEY_PREFIX: char = '\0';
const SYNTHETIC_IMPLEMENTATION_PREFIX: &str = "synthetic::fixture::";

/// The indexed key of a declaration referenced by another record.
pub(super) fn record_address(key: &LibraryDeclarationKey) -> String {
    format!("{RECORD_KEY_PREFIX}{}:{}", key.kind.name(), key.identity)
}

/// Whether an indexed key names a declaration instead of a source-visible lookup.
pub(super) fn is_record_address(key: &str) -> bool {
    key.starts_with(RECORD_KEY_PREFIX)
}

/// The selected path's small projection over the declaration row. A public binding may use another visible
/// spelling for the same definition or expose a macro through a different namespace.
#[derive(Deserialize, Serialize)]
pub(super) struct PathRecord {
    pub(super) key: LibraryDeclarationKey,
    pub(super) definition_path: Option<String>,
}

/// One storage row and the source path projections that lead to it.
pub(super) struct PreparedRows {
    pub(super) lookups: BTreeMap<String, PathRecord>,
    pub(super) rows: BTreeMap<LibraryDeclarationKey, InternedDeclarationCell>,
}

/// Prepare the indexed records from the selected facts. Re-export and storage lookups share their definition row.
pub(super) fn prepare_rows(
    items: &[(&str, &RustItemMetadata)],
    declarations: &BTreeMap<String, NativeDeclaration>,
    table: &RefCell<strings::StringTable>,
) -> Result<PreparedRows, RustAbiCacheError> {
    let mut lookups = BTreeMap::new();
    let mut rows = BTreeMap::new();
    let mut definitions = BTreeMap::new();
    for (path, item) in items.iter().copied() {
        let Some(declaration) = declarations.get(path) else {
            continue;
        };
        let inputs = definitions.entry(&declaration.definition).or_insert((
            declaration,
            None::<&RustItemMetadata>,
            None::<&RustItemMetadata>,
        ));
        if rust_thread_safety_owner(path).is_some() {
            inputs.0 = declaration;
            inputs.2 = Some(item);
        } else if inputs.1.is_none() || declaration.alias.is_none() {
            inputs.1 = Some(item);
        }
        let key = declaration.alias.as_ref().unwrap_or(&declaration.definition);
        if let Some(alias) = &declaration.alias {
            rows.insert(alias.clone(), encode_alias(alias, declaration, item, table)?);
        }
        if !is_record_address(path) {
            lookups.insert(
                path.to_owned(),
                PathRecord {
                    key: key.clone(),
                    definition_path: item.definition_path.clone(),
                },
            );
        }
    }
    let mut implementations = Implementations::default();
    for (key, (declaration, signature, storage)) in definitions {
        let row = encode_definition(declaration, signature, storage, table, &mut implementations)?;
        rows.insert(key.clone(), row);
    }
    for (key, template) in implementations.0 {
        let row = encode_implementation(&key, template, table)?;
        rows.insert(key, row);
    }
    Ok(PreparedRows { lookups, rows })
}

/// Encode one definition without putting its lookup path or body into the checker-facing signature.
fn encode_definition<'a>(
    declaration: &NativeDeclaration,
    item: Option<&'a RustItemMetadata>,
    storage: Option<&'a RustItemMetadata>,
    table: &RefCell<strings::StringTable>,
    implementations: &mut Implementations<'a>,
) -> Result<InternedDeclarationCell, RustAbiCacheError> {
    let signature = item
        .map(|item| {
            let digest = match declaration.signature_digest {
                Some(digest) => digest,
                None => declaration.digest_signature(item.visibility == RustVisibility::Public, &item.kind)?,
            };
            encode_signature(&item.kind, &digest, table, implementations)
        })
        .transpose()?
        .unwrap_or_default();
    let storage = storage
        .map(|item| encode_storage(&item.kind, &declaration.fields, table, implementations))
        .transpose()?;
    let references = strings::encode(&declaration.references, table).map_err(RustAbiCacheError::Record)?;
    let mut table = table.borrow_mut();
    let mut intern = |text| table.intern(text).map_err(RustAbiCacheError::Record);
    Ok(InternedDeclarationCell {
        identity: intern(&declaration.definition.identity)?,
        language: intern("rust")?,
        library: intern(&declaration.defining_library)?,
        exported: item.is_some_and(|item| item.visibility == RustVisibility::Public),
        signature,
        references,
        storage,
        body_digest: declaration.body_digest.clone(),
    })
}

/// Encode the signature with a separate ordered list of implementation keys. Local keys are decoded without the
/// consumer's public spelling projection.
fn encode_signature<'a>(
    kind: &'a RustItemKind,
    digest: &[u8; 32],
    table: &RefCell<strings::StringTable>,
    implementations: &mut Implementations<'a>,
) -> Result<Vec<u8>, RustAbiCacheError> {
    let keys = implementations.select(implementation_templates(kind))?;
    let signature = strings::encode_signature(kind, table).map_err(RustAbiCacheError::Record)?;
    let references = strings::encode(&keys, table).map_err(RustAbiCacheError::Record)?;
    let mut encoded =
        Vec::with_capacity(SIGNATURE_DIGEST_TAG.len() + digest.len() + 4 + signature.len() + references.len());
    encoded.extend_from_slice(&SIGNATURE_DIGEST_TAG);
    encoded.extend_from_slice(digest);
    encoded.extend_from_slice(&super::narrow(signature.len())?.to_le_bytes());
    encoded.extend(signature);
    encoded.extend(references);
    Ok(encoded)
}

/// This length cannot name a signature in a bounded ABI record block. It introduces the digest in layout 21.
const SIGNATURE_DIGEST_TAG: [u8; 4] = u32::MAX.to_le_bytes();

/// Borrow the exact signature payload and its stored digest. Layout 20 contains only the payload.
pub(super) fn split_signature(bytes: &[u8]) -> Result<(Option<[u8; 32]>, &[u8]), RustAbiCacheError> {
    let Some(tagged) = bytes.strip_prefix(&SIGNATURE_DIGEST_TAG) else {
        return Ok((None, bytes));
    };
    let (digest, signature) = tagged.split_first_chunk().ok_or(RustAbiCacheError::Malformed)?;
    Ok((Some(*digest), signature))
}

/// The extractor supplies native identity. Synthetic checker fixtures identify their structural proof by content.
fn implementation_key(template: &RustImplementedTrait) -> Result<LibraryDeclarationKey, RustAbiCacheError> {
    let identity = match &template.definition {
        Some(identity) => identity.clone(),
        None => {
            let bytes = serde_json::to_vec(template).map_err(|error| RustAbiCacheError::Record(error.to_string()))?;
            format!("{SYNTHETIC_IMPLEMENTATION_PREFIX}{:x}", Sha256::digest(bytes))
        }
    };
    Ok(LibraryDeclarationKey {
        kind: LibraryDeclarationKind::TraitImplementation,
        identity,
    })
}

/// Recover a native address from its authenticated key without affecting the serialized checker projection.
pub(crate) fn address_implementation(
    mut template: RustImplementedTrait,
    key: &LibraryDeclarationKey,
) -> RustImplementedTrait {
    if !key.identity.starts_with(SYNTHETIC_IMPLEMENTATION_PREFIX) {
        template.make_mut().definition = Some(key.identity.clone());
    }
    template
}

/// Encode the implementing crate and template once, regardless of the number of types or traits that reference it.
fn encode_implementation(
    key: &LibraryDeclarationKey,
    template: &RustImplementedTrait,
    table: &RefCell<strings::StringTable>,
) -> Result<InternedDeclarationCell, RustAbiCacheError> {
    let signature = strings::encode(template, table).map_err(RustAbiCacheError::Record)?;
    let references = strings::encode(&Vec::<LibraryDeclarationKey>::new(), table).map_err(RustAbiCacheError::Record)?;
    let (library, _) = key.identity.split_once("::").ok_or(RustAbiCacheError::Malformed)?;
    let mut table = table.borrow_mut();
    let mut intern = |text| table.intern(text).map_err(RustAbiCacheError::Record);
    Ok(InternedDeclarationCell {
        identity: intern(&key.identity)?,
        language: intern("rust")?,
        library: intern(library)?,
        exported: false,
        signature,
        references,
        storage: None,
        body_digest: None,
    })
}

/// Rebuild the checker projection from the type's or trait's signature and independently addressed Rust items.
pub(super) fn restore_signature(
    bytes: &[u8],
    symbols: &[String],
    project: Option<&strings::PathProjection>,
    mut implementation: impl FnMut(&LibraryDeclarationKey) -> Result<RustImplementedTrait, RustAbiCacheError>,
) -> Result<RustItemKind, RustAbiCacheError> {
    let (prefix, rest) = bytes.split_at_checked(4).ok_or(RustAbiCacheError::Malformed)?;
    let length = super::position(u32::from_le_bytes(
        prefix.try_into().map_err(|_| RustAbiCacheError::Malformed)?,
    ))?;
    let (signature, references) = rest.split_at_checked(length).ok_or(RustAbiCacheError::Malformed)?;
    let kind = strings::decode_projected(signature, symbols, project).map_err(RustAbiCacheError::Record)?;
    let keys: Vec<LibraryDeclarationKey> = strings::decode(references, symbols).map_err(RustAbiCacheError::Record)?;
    let templates = keys.iter().map(&mut implementation).collect::<Result<Vec<_>, _>>()?;
    attach_implementations(kind, templates)
}

/// Store named slots once. Declarations with compiler-defined structural carriers also retain their implicit inputs.
fn encode_storage<'a>(
    kind: &'a RustItemKind,
    fields: &[NativeStoredField],
    table: &RefCell<strings::StringTable>,
    implementations: &mut Implementations<'a>,
) -> Result<Vec<u8>, RustAbiCacheError> {
    let RustItemKind::ThreadSafety(evidence) = kind else {
        return Err(RustAbiCacheError::Malformed);
    };
    let recorded = StructuralStorage {
        fields: fields.to_vec(),
        type_params: evidence.type_params.clone(),
        type_param_defaults: evidence.type_param_defaults.clone(),
        structural: evidence.parts.is_some(),
        implicit_parts: if fields.is_empty() {
            evidence.parts.clone().unwrap_or_default()
        } else {
            Vec::new()
        },
        implementations: evidence
            .implementations
            .iter()
            .map(|implementation| {
                Ok(DeclarationImplementation {
                    key: implementations.insert(&implementation.template)?,
                    negative: implementation.negative,
                    complete: implementation.complete,
                })
            })
            .collect::<Result<Vec<_>, RustAbiCacheError>>()?,
    };
    strings::encode(&recorded, table).map_err(RustAbiCacheError::Record)
}

/// Project the stored layout into the existing structural proof inputs, retaining the fields for publication.
pub(super) fn restore_storage(
    data: &[u8],
    symbols: &[String],
    project: Option<&strings::PathProjection>,
    mut template: impl FnMut(&LibraryDeclarationKey) -> Result<RustImplementedTrait, RustAbiCacheError>,
) -> Result<(RustItemKind, Vec<NativeStoredField>), RustAbiCacheError> {
    let mut recorded: StructuralStorage = strings::decode(data, symbols).map_err(RustAbiCacheError::Record)?;
    if let Some(project) = project {
        for field in &mut recorded.fields {
            if let Some(display) = project(&field.field.type_display) {
                field.field.type_display = display;
            }
        }
        for display in recorded
            .type_param_defaults
            .iter_mut()
            .flatten()
            .chain(&mut recorded.implicit_parts)
        {
            if let Some(selected) = project(display) {
                *display = selected;
            }
        }
    }
    let parts = recorded.structural.then(|| {
        if recorded.fields.is_empty() {
            recorded.implicit_parts
        } else {
            recorded
                .fields
                .iter()
                .map(|slot| slot.field.type_display.clone())
                .collect()
        }
    });
    let implementations = recorded
        .implementations
        .into_iter()
        .map(|implementation| {
            Ok(RustAutoTraitImpl {
                template: template(&implementation.key)?,
                negative: implementation.negative,
                complete: implementation.complete,
            })
        })
        .collect::<Result<Vec<_>, RustAbiCacheError>>()?;
    Ok((
        RustItemKind::ThreadSafety(RustThreadSafety {
            type_params: recorded.type_params,
            type_param_defaults: recorded.type_param_defaults,
            parts,
            implementations,
        }),
        recorded.fields,
    ))
}

/// Encode a re-export of an existing definition. Its checker metadata is reached by the declaration key.
fn encode_alias(
    alias: &LibraryDeclarationKey,
    declaration: &NativeDeclaration,
    item: &RustItemMetadata,
    table: &RefCell<strings::StringTable>,
) -> Result<InternedDeclarationCell, RustAbiCacheError> {
    let references =
        strings::encode(std::slice::from_ref(&declaration.definition), table).map_err(RustAbiCacheError::Record)?;
    let mut table = table.borrow_mut();
    let mut intern = |text| table.intern(text).map_err(RustAbiCacheError::Record);
    Ok(InternedDeclarationCell {
        identity: intern(&alias.identity)?,
        language: intern("rust")?,
        library: intern(
            declaration
                .exporting_library
                .as_deref()
                .unwrap_or(&declaration.defining_library),
        )?,
        exported: item.visibility == RustVisibility::Public,
        signature: Vec::new(),
        references,
        storage: None,
        body_digest: None,
    })
}
