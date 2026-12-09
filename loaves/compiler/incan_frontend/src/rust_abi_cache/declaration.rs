//! Facts whose exact origin is known at extraction. A lookup spelling and its definition have different identities.

use std::cell::RefCell;
use std::collections::BTreeMap;

use incan_lang::interop::metadata::rust_thread_safety_owner;
use incan_lang::interop::metadata::{RustImplPolarity, RustStoredField};
use incan_lang::interop::{
    RustAutoTraitImpl, RustImplementedTrait, RustItemKind, RustItemMetadata, RustThreadSafety, RustVisibility,
};
use internal_models_native::library_declaration_cells::InternedDeclarationCell;
use internal_models_native::library_declaration_rows::LibraryDeclarationRow;
pub use internal_models_native::library_declaration_rows::{LibraryDeclarationKey, LibraryDeclarationKind};
use serde::{Deserialize, Serialize};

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
    /// Digest of the body available to downstream native compilation, when supplied by rustc.
    pub body_digest: Option<Vec<u8>>,
    /// Signature and storage dependencies named by their declaration keys.
    pub references: Vec<LibraryDeclarationKey>,
    /// Layout slots and their referenced declaration identities.
    pub fields: Vec<NativeStoredField>,
}

impl NativeDeclaration {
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

/// One implementation's native template and explicit polarity. An implementation without polarity has no Rust
/// opt-in or opt-out marker.
#[derive(Deserialize, Serialize)]
struct DeclarationImplementation {
    template: RustImplementedTrait,
    polarity: Option<RustImplPolarity>,
    complete: bool,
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
}

impl NativeLookup {
    /// Encode the stable signature of the selected declaration independently of its build spelling.
    pub fn signature_row(&self) -> Result<Option<LibraryDeclarationRow>, serde_json::Error> {
        self.declaration
            .as_ref()
            .map(|declaration| {
                signature_row(
                    declaration,
                    &self.item,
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
        }
    }
}

impl NativeFacts {
    /// Begin an extraction with no resolved native definitions or path projections.
    pub fn new() -> Self {
        Self::default()
    }
}

/// Project the checked signature of a resolved definition into the shared declaration model.
/// Native body and storage evidence have independent readers and cannot invalidate a signature read.
pub fn rust_signature_row(
    declaration: &NativeDeclaration,
    item: &RustItemMetadata,
) -> Result<LibraryDeclarationRow, serde_json::Error> {
    signature_row(declaration, item, &item.kind)
}

/// Keep the declaration's signature projection distinct from its selected name and visibility.
fn signature_row(
    declaration: &NativeDeclaration,
    item: &RustItemMetadata,
    kind: &RustItemKind,
) -> Result<LibraryDeclarationRow, serde_json::Error> {
    Ok(LibraryDeclarationRow {
        language: "rust".into(),
        library: declaration.defining_library.clone(),
        exported: item.visibility == RustVisibility::Public,
        signature: serde_json::to_vec(kind)?,
        signature_positions: None,
        references: Vec::new(),
        storage: None,
        body_digest: None,
    })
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
    for (key, (declaration, signature, storage)) in definitions {
        rows.insert(key.clone(), encode_definition(declaration, signature, storage, table)?);
    }
    Ok(PreparedRows { lookups, rows })
}

/// Encode one definition without putting its lookup path or body into the checker-facing signature.
fn encode_definition(
    declaration: &NativeDeclaration,
    item: Option<&RustItemMetadata>,
    storage: Option<&RustItemMetadata>,
    table: &RefCell<strings::StringTable>,
) -> Result<InternedDeclarationCell, RustAbiCacheError> {
    let signature = item
        .map(|item| strings::encode(&item.kind, table))
        .transpose()
        .map_err(RustAbiCacheError::Record)?
        .unwrap_or_default();
    let storage = storage
        .map(|item| encode_storage(&item.kind, &declaration.fields, table))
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

/// Store named slots once. Declarations with compiler-defined structural carriers also retain their implicit inputs.
fn encode_storage(
    kind: &RustItemKind,
    fields: &[NativeStoredField],
    table: &RefCell<strings::StringTable>,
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
            .map(|implementation| DeclarationImplementation {
                template: implementation.template.clone(),
                polarity: Some(if implementation.negative {
                    RustImplPolarity::Negative
                } else {
                    RustImplPolarity::Positive
                }),
                complete: implementation.complete,
            })
            .collect(),
    };
    strings::encode(&recorded, table).map_err(RustAbiCacheError::Record)
}

/// Project the stored layout into the existing structural proof inputs, retaining the fields for publication.
pub(super) fn restore_storage(
    data: &[u8],
    symbols: &[String],
    project: Option<&strings::PathProjection>,
) -> Result<(RustItemKind, Vec<NativeStoredField>), RustAbiCacheError> {
    let recorded: StructuralStorage =
        strings::decode_projected(data, symbols, project).map_err(RustAbiCacheError::Record)?;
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
            let polarity = implementation.polarity.ok_or(RustAbiCacheError::Malformed)?;
            Ok(RustAutoTraitImpl {
                template: implementation.template,
                negative: polarity == RustImplPolarity::Negative,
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
