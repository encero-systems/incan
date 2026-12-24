//! Compact witnesses of Rust lookups. The selected native archive retains the declaration bytes.

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::sync::{Arc, Mutex};

use incan_lang::interop::RustItemMetadata;
use incan_lang::interop::metadata::rust_thread_safety_owner;
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::rust_abi_cache::{LibraryDeclarationKey, NativeDeclaration, RustTypeAliasLookup};

/// Shared compact results for the current native selection, or the exact refusal from encoding a winner.
pub(super) type RustLookupWitnesses = BTreeMap<String, Result<Arc<RustLookupWitness>, RustWitnessError>>;

/// Failure to describe an admitted Rust lookup in a compact witness.
#[derive(Clone, Debug, thiserror::Error)]
pub enum RustWitnessError {
    /// A selected declaration has no admitted signature digest.
    #[error("Rust declaration {identity} has no signature digest")]
    MissingSignatureDigest {
        /// The selected native declaration.
        identity: String,
    },
    /// The selected projection could not be encoded for observation.
    #[error("cannot encode the Rust lookup witness: {0}")]
    Encode(#[source] Arc<serde_json::Error>),
}

impl From<serde_json::Error> for RustWitnessError {
    /// Share the encoder diagnostic with later readers of the same captured observation.
    fn from(error: serde_json::Error) -> Self {
        Self::Encode(Arc::new(error))
    }
}

/// Refusal at the boundary between the checked Rust lookup and its replay observation.
#[derive(Clone, Debug, thiserror::Error)]
pub enum RustLookupError {
    /// The current activation's captured witness set was poisoned.
    #[error("Rust lookup witness set is unavailable for {selector}")]
    Unavailable {
        /// The lookup requested by the caller.
        selector: String,
    },
    /// The checked result exists but its witness could not be produced.
    #[error("Rust lookup witness for {selector}: {source}")]
    Witness {
        /// The lookup whose witness failed.
        selector: String,
        /// The original typed witness failure.
        source: RustWitnessError,
    },
    /// Replay did not obtain a mutable witness for the selected lookup.
    #[error("no mutable Rust witness for {selector}")]
    Missing {
        /// The selector from the checked dependency graph.
        selector: String,
    },
}

impl From<RustLookupError> for String {
    /// Render a typed refusal at a caller's string diagnostic boundary.
    fn from(error: RustLookupError) -> Self {
        error.to_string()
    }
}

/// One compilation's lookup evidence. A checking retry shares it only while the selected Rust inputs stay fixed.
#[derive(Clone, Debug, Default)]
pub struct RustLookupCapture(pub(super) Arc<Mutex<RustLookupWitnesses>>);

impl RustLookupCapture {
    /// Retain the exact selected witnesses of a memoized query without decoding its metadata again.
    pub(super) fn select<'a>(&self, selectors: impl Iterator<Item = &'a str>) -> Option<Self> {
        let captured = self.0.lock().ok()?;
        let selected = selectors
            .filter_map(|path| captured.get_key_value(path))
            .map(|(path, witness)| (path.clone(), witness.clone()))
            .collect::<RustLookupWitnesses>();
        (!selected.is_empty()).then(|| Self(Arc::new(Mutex::new(selected))))
    }

    /// Reattach memoized witness handles to the active read sink.
    pub(super) fn replay(&self, selected: &Self) {
        let Ok(found) = selected.0.lock() else {
            return;
        };
        let Ok(mut retained) = self.0.lock() else {
            return;
        };
        for (selector, witness) in found.iter() {
            if !retained.contains_key(selector) {
                retained.insert(selector.clone(), witness.clone());
            }
        }
    }

    /// Publish a selected trial's witnesses while preserving the first observation of each selector.
    pub(super) fn append(&self, selected: Self) {
        let Ok(mut selected) = selected.0.lock() else {
            return;
        };
        let Ok(mut retained) = self.0.lock() else {
            return;
        };
        for (selector, witness) in std::mem::take(&mut *selected) {
            retained.entry(selector).or_insert(witness);
        }
    }
}

/// One lookup's semantic value and the independently addressed declaration and alias that supply it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct RustLookupWitness {
    /// Digest of the checked projection. Absence is an explicit result with no digest.
    pub item_digest: Option<String>,
    /// The defining declaration family, if the projection has a native definition.
    pub kind: Option<String>,
    /// The address of the authenticated signature selected for this definition.
    pub identity: Option<String>,
    /// The address of the authenticated public alias, when the defining spelling differs.
    pub alias: Option<String>,
    /// The crate that owns the definition.
    pub defining_library: Option<String>,
    /// The unprojected signature's digest. Storage lookups attest their own projection instead.
    pub definition_digest: Option<String>,
    /// The public binding's digest, independent of the defining signature.
    pub alias_digest: Option<String>,
}

impl RustLookupWitness {
    /// Fingerprint the winner and its native authority without a second resolution or encoded item copy.
    pub(super) fn item(
        path: &str,
        item: &RustItemMetadata,
        declaration: Option<&NativeDeclaration>,
        projected_signature: bool,
    ) -> Result<Self, RustWitnessError> {
        let definition = declaration.filter(|_| rust_thread_safety_owner(path).is_none());
        let alias = definition.and_then(|record| record.alias.as_ref());
        let definition_digest = definition
            .map(|record| {
                record
                    .signature_digest
                    .map(hex::encode)
                    .ok_or_else(|| RustWitnessError::MissingSignatureDigest {
                        identity: record.definition.identity.clone(),
                    })
            })
            .transpose()?;
        let alias_digest = definition
            .zip(alias)
            .map(|(record, alias)| signature_digest(&(alias, &record.exporting_library, &record.definition)))
            .transpose()?;
        let item_digest = match &definition_digest {
            Some(digest) if !projected_signature => {
                signature_digest(&(&item.canonical_path, &item.definition_path, &item.visibility, digest))
            }
            _ => signature_digest(item),
        }?;
        Ok(Self {
            item_digest: Some(item_digest),
            kind: definition.map(|record| record.definition.kind.name().to_owned()),
            identity: definition
                .zip(definition_digest.as_deref())
                .map(|(record, digest)| witness_address(&record.definition, digest)),
            alias: alias
                .zip(alias_digest.as_deref())
                .map(|(key, digest)| witness_address(key, digest)),
            defining_library: declaration.map(|record| record.defining_library.clone()),
            definition_digest,
            alias_digest,
        })
    }

    /// Witness just the alias query result, whose reader does not open the full declaration.
    pub(super) fn alias(alias: Option<&RustTypeAliasLookup>) -> Result<Self, RustWitnessError> {
        Ok(Self {
            item_digest: alias.map(signature_digest).transpose()?,
            ..Self::default()
        })
    }
}

/// Distinct admitted projections can have the same native identity. Equal signatures share an address, while a
/// changed signature retires the exact graph input read by its previous consumers.
fn witness_address(key: &LibraryDeclarationKey, digest: &str) -> String {
    format!("{}::[rust-value:{digest}]", key.identity)
}

/// Hash one canonical semantic projection without allocating a temporary serialization.
fn signature_digest(value: &impl Serialize) -> Result<String, serde_json::Error> {
    struct DigestWriter(Sha256);

    impl Write for DigestWriter {
        /// Feed the serializer's exact bytes into the digest.
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.update(bytes);
            Ok(bytes.len())
        }

        /// A digest holds no pending writes.
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let mut writer = DigestWriter(Sha256::new());
    serde_json::to_writer(&mut writer, value)?;
    Ok(hex::encode(writer.0.finalize()))
}

#[cfg(test)]
mod tests {
    use super::RustLookupWitness;
    use crate::rust_abi_cache::{LibraryDeclarationKey, LibraryDeclarationKind, NativeDeclaration};
    use incan_lang::interop::{RustItemKind, RustItemMetadata, RustTraitAssoc, RustTraitInfo, RustVisibility};

    #[test]
    /// Different spellings of the same proof share a slot. A different proof of the same definition has its own slot.
    fn a_rust_witness_addresses_the_selected_signature() -> Result<(), Box<dyn std::error::Error>> {
        let declaration = NativeDeclaration {
            definition: LibraryDeclarationKey {
                kind: LibraryDeclarationKind::Trait,
                identity: "provider::Trait".into(),
            },
            defining_library: "provider".into(),
            exporting_library: None,
            alias: None,
            signature_digest: None,
            body_digest: None,
            references: Vec::new(),
            fields: Vec::new(),
        };
        let mut trait_info = RustTraitInfo {
            is_in_prelude: false,
            is_auto_trait: Some(false),
            compiler_provided: false,
            implementation_templates_complete: true,
            type_params: Vec::new(),
            bounds: Vec::new(),
            items: Vec::new(),
            implementations: Vec::new(),
            derive_macro: None,
        };
        let observe = |path: &str, info| -> Result<_, Box<dyn std::error::Error>> {
            let item = RustItemMetadata {
                canonical_path: path.into(),
                definition_path: None,
                visibility: RustVisibility::Public,
                kind: RustItemKind::Trait(info),
            };
            let mut declaration = declaration.clone();
            assert!(matches!(
                RustLookupWitness::item(&item.canonical_path, &item, Some(&declaration), false),
                Err(super::RustWitnessError::MissingSignatureDigest { identity }) if identity == declaration.definition.identity
            ));
            declaration.signature_digest = Some(declaration.digest_signature(true, &item.kind)?);
            Ok(RustLookupWitness::item(
                &item.canonical_path,
                &item,
                Some(&declaration),
                false,
            )?)
        };
        let original = observe("provider::Trait", trait_info.clone())?;
        let alias = observe("facade::Trait", trait_info.clone())?;
        assert_eq!(original.identity, alias.identity);
        assert_ne!(original.item_digest, alias.item_digest);
        trait_info.implementation_templates_complete = false;
        let partial = observe("provider::reexport::Trait", trait_info.clone())?;
        assert_ne!(original.identity, partial.identity);
        trait_info.items.push(RustTraitAssoc::Constant {
            name: "VALUE".into(),
            type_display: "i64".into(),
        });
        let changed = observe("facade::Trait", trait_info)?;
        assert_ne!(partial.identity, changed.identity);
        Ok(())
    }
}
