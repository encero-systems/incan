//! Facts whose exact origin is known at extraction. A lookup spelling and its definition have different identities.

use std::collections::BTreeMap;

use incan_lang::interop::metadata::RustStoredField;
use incan_lang::interop::metadata::rust_thread_safety_owner;
use incan_lang::interop::{RustImplementedTrait, RustItemKind, RustItemMetadata, RustVisibility};
pub use internal_models_native::library_declaration_rows::{LibraryDeclarationKey, LibraryDeclarationKind};
use internal_models_native::library_declaration_rows::{LibraryDeclarationRow, library_declaration_semantic_digest};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{RustAbiCacheError, RustTypeNames};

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
    /// Public paths whose definition another library's fact set holds; each is written as a pointer the reader
    /// follows there.
    pub forwards: BTreeMap<String, RustForward>,
    /// The compiled crate this set describes, when the extractor names it. A pointer into it must name the same build.
    pub producer: Option<RustCrateIdentity>,
}

/// One compiled crate: its name and rustc's stable crate id, which differs between builds with other metadata.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct RustCrateIdentity {
    pub library: String,
    /// The stable crate id in hexadecimal.
    pub crate_id: String,
}

/// The target of a pointer: the definition, in the fact set of the library that defines the item. The defining library
/// is the first segment of the definition key, as `defining_library` reads it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RustForward {
    /// The item's path in that fact set.
    pub path: String,
    /// The stable crate id of the defining crate this set was compiled against, in hexadecimal.
    pub crate_id: String,
    /// The key of the item's definition in that fact set.
    pub definition: LibraryDeclarationKey,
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

impl From<BTreeMap<String, RustItemMetadata>> for NativeFacts {
    /// Admit already projected entries without asserting any native origin for them.
    fn from(items: BTreeMap<String, RustItemMetadata>) -> Self {
        Self {
            items,
            ..Self::default()
        }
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

/// The identity prefix of a synthetic checker fixture's implementation, which has no native address.
const SYNTHETIC_IMPLEMENTATION_PREFIX: &str = "synthetic::fixture::";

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
