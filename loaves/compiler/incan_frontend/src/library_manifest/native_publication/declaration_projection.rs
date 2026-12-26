//! Project checked Rust declarations into record rows and restore those rows for lookup.

use incan_lang::interop::metadata::rust_thread_safety_owner;
use incan_lang::interop::{RustAutoTraitImpl, RustImplementedTrait, RustItemKind, RustItemMetadata, RustVisibility};
use internal_models_native::library_declaration_rows::{
    LibraryDeclarationKey, LibraryDeclarationKind, LibraryDeclarationRow, encode_library_declaration,
};
use internal_models_native::library_fact_values::{
    Metadata, MetadataEntry, encode_embedded, project as project_metadata, read_embedded, restore, restore_projected,
};
use internal_models_native::library_native_trait;
use internal_models_native::library_native_type::{self, NominalSignature, StructuralSignature};
use internal_models_native::library_trait_implementation;
use serde::{Deserialize, Serialize};

use super::{
    CompilerRecord, ImplementationKeys, LibraryManifestError, NativeAliasBinding, REACHABLE_DECLARATION_ORDINAL,
    declaration_family, defining_library, fact_value, implementation_spellings, invalid,
};
use crate::rust_abi_cache::{
    NameProjection, NativeDeclaration, NativeLookup, RustSignatureView, attach_implementations,
};

const IMPLEMENTATION_SLOTS: &str = "implementation_slots";
const STRUCTURAL_IMPLEMENTATIONS: &str = "structural_implementations";
const THREAD_SAFETY_FIELD: &str = "thread_safety";
const SIGNATURE_DIGEST: &str = "signature_digest";

/// Exact Rust facts selected for a definition while building its library's record set.
pub(super) struct Definition<'a> {
    pub(super) declaration: &'a NativeDeclaration,
    pub(super) item: &'a RustItemMetadata,
}

/// Checked Rust fields shared by a definition and each of its public bindings.
#[derive(Deserialize, Serialize)]
struct NativeSignature<P, K> {
    path: P,
    kind: K,
}

impl Definition<'_> {
    /// Retain the checked signature, its auto-trait evidence, and the body digest that rustc exposes to consumers.
    pub(super) fn definition_row(
        &self,
        evidence: Option<&RustItemMetadata>,
        implementations: &ImplementationKeys,
    ) -> Result<LibraryDeclarationRow, LibraryManifestError> {
        let mut references = self.declaration.references.clone();
        references.extend_from_slice(&implementations.signature);
        references.extend_from_slice(&implementations.structural);
        references.sort_unstable();
        references.dedup();
        if let RustItemKind::Function(signature) = &self.item.kind
            && self.declaration.definition.kind == LibraryDeclarationKind::Function
            && evidence.is_none()
        {
            let signature = internal_models_native::library_native_function::encode(
                self.item.definition_path.as_deref(),
                signature,
                &self.signature_digest()?,
            )
            .map_err(invalid)?;
            return Ok(self.stored_row(signature, self.stored_fields()?, references));
        }
        if let RustItemKind::Macro(signature) = &self.item.kind
            && self.declaration.definition.kind == LibraryDeclarationKind::Function
            && evidence.is_none()
        {
            let signature = internal_models_native::library_native_macro_signature::encode(
                self.item.definition_path.as_deref(),
                signature,
                &self.signature_digest()?,
            )
            .map_err(invalid)?;
            return Ok(self.stored_row(signature, self.stored_fields()?, references));
        }
        if let RustItemKind::Constant { type_display } = &self.item.kind
            && matches!(
                self.declaration.definition.kind,
                LibraryDeclarationKind::Const | LibraryDeclarationKind::Static
            )
            && evidence.is_none()
        {
            let signature = internal_models_native::library_native_constant::encode(
                self.item.definition_path.as_deref(),
                type_display,
                &self.signature_digest()?,
            )
            .map_err(invalid)?;
            return Ok(self.stored_row(signature, self.stored_fields()?, references));
        }
        let signature_slots = reference_slots(&references, &implementations.signature)?;
        let structural_slots = reference_slots(&references, &implementations.structural)?;
        if let RustItemKind::Trait(info) = &self.item.kind
            && self.declaration.definition.kind == LibraryDeclarationKind::Trait
            && structural_slots.is_empty()
            && evidence.is_none()
        {
            let signature = library_native_trait::encode(
                self.item.definition_path.as_deref(),
                info,
                &self.signature_digest()?,
                &signature_slots,
            )
            .map_err(invalid)?;
            return Ok(self.stored_row(signature, self.stored_fields()?, references));
        }
        if matches!(self.item.kind, RustItemKind::Type(_) | RustItemKind::ThreadSafety(_))
            && matches!(
                self.declaration.definition.kind,
                LibraryDeclarationKind::Class | LibraryDeclarationKind::Enum | LibraryDeclarationKind::TypeAlias
            )
        {
            return self.nominal_row(evidence, references, &signature_slots, &structural_slots);
        }
        let signature = NativeSignature {
            path: self.item.definition_path.as_deref(),
            kind: (!matches!(self.item.kind, RustItemKind::ThreadSafety(_))).then_some(&self.item.kind),
        };
        let mut signature = project_metadata(&signature).map_err(invalid)?;
        if !matches!(self.item.kind, RustItemKind::ThreadSafety(_)) {
            let digest = self.signature_digest()?;
            signature_fields(&mut signature)?.push(MetadataEntry {
                key: SIGNATURE_DIGEST.into(),
                value: Metadata::Text(hex::encode(digest)),
            });
        }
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
            self.stored_fields()?
        };
        Ok(self.stored_row(encode_embedded(&signature).map_err(invalid)?, storage, references))
    }

    /// Store the nominal signature and any structural facts linked by this exact declaration's reference slots.
    fn nominal_row(
        &self,
        evidence: Option<&RustItemMetadata>,
        references: Vec<LibraryDeclarationKey>,
        signature_slots: &[u32],
        structural_slots: &[u32],
    ) -> Result<LibraryDeclarationRow, LibraryManifestError> {
        let info = match &self.item.kind {
            RustItemKind::Type(info) => Some(info),
            RustItemKind::ThreadSafety(_) => None,
            _ => return Err(invalid("expected a nominal Rust declaration")),
        };
        let structural = evidence
            .map(|item| {
                let RustItemKind::ThreadSafety(evidence) = &item.kind else {
                    return Err(invalid("expected native structural evidence"));
                };
                Ok(StructuralSignature {
                    path: item.definition_path.as_deref(),
                    evidence,
                    implementations: structural_slots,
                })
            })
            .transpose()?;
        let digest = info.map(|_| self.signature_digest()).transpose()?;
        let alias = self.declaration.definition.kind == LibraryDeclarationKind::TypeAlias;
        let storage = if alias {
            let info = info.ok_or_else(|| invalid("native type alias has no checked type signature"))?;
            let target = info
                .alias_target
                .as_deref()
                .ok_or_else(|| invalid("native type alias has no checked target"))?;
            Some(fact_value::encode_embedded(&NativeAliasTarget {
                type_params: &info.type_params,
                target,
            })?)
        } else {
            self.stored_fields()?
        };
        let signature = library_native_type::encode(NominalSignature {
            path: self.item.definition_path.as_deref(),
            info,
            digest: digest.as_ref(),
            alias,
            implementations: signature_slots,
            structural,
        })
        .map_err(invalid)?;
        Ok(self.stored_row(signature, storage, references))
    }

    /// Reuse a producer-supplied digest or derive it from the original checked native declaration.
    fn signature_digest(&self) -> Result<[u8; 32], LibraryManifestError> {
        match self.declaration.signature_digest {
            Some(digest) => Ok(digest),
            None => self
                .declaration
                .digest_signature(self.item.visibility == RustVisibility::Public, &self.item.kind)
                .map_err(|error| invalid(error.to_string())),
        }
    }

    /// Keep selected storage fields separate from a callable's signature and body digest.
    fn stored_fields(&self) -> Result<Option<Vec<u8>>, LibraryManifestError> {
        (!self.declaration.fields.is_empty())
            .then(|| fact_value::encode_embedded(&self.declaration.fields))
            .transpose()
    }

    /// Apply the definition's exact authority and accessibility to the supplied signature representation.
    fn stored_row(
        &self,
        signature: Vec<u8>,
        storage: Option<Vec<u8>>,
        references: Vec<LibraryDeclarationKey>,
    ) -> LibraryDeclarationRow {
        LibraryDeclarationRow {
            language: "rust".into(),
            library: self.declaration.defining_library.clone(),
            exported: self.item.visibility == RustVisibility::Public,
            signature,
            signature_positions: None,
            references,
            storage,
            body_digest: self.declaration.body_digest.clone(),
        }
    }

    /// Preserve the source binding while naming its definition by key, including cross-library aliases. A re-export
    /// that names no exporting library is exported by its definition's own library.
    pub(super) fn alias_row(&self) -> Result<LibraryDeclarationRow, LibraryManifestError> {
        let owner = self
            .declaration
            .exporting_library
            .as_ref()
            .unwrap_or(&self.declaration.defining_library);
        Ok(LibraryDeclarationRow {
            language: "rust".into(),
            library: owner.clone(),
            exported: self.item.visibility == RustVisibility::Public,
            signature: internal_models_native::library_native_binding::encode(self.item.definition_path.as_deref())
                .map_err(invalid)?,
            signature_positions: None,
            references: vec![self.declaration.definition.clone()],
            storage: None,
            body_digest: None,
        })
    }
}

/// The independently selected native type alias target and positional binders.
#[derive(Serialize)]
struct NativeAliasTarget<'a> {
    type_params: &'a [String],
    target: &'a str,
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
pub(super) fn implementation_row(
    key: &LibraryDeclarationKey,
    template: &RustImplementedTrait,
) -> Result<LibraryDeclarationRow, LibraryManifestError> {
    Ok(LibraryDeclarationRow {
        language: "rust".into(),
        library: defining_library(key)?.to_owned(),
        exported: false,
        signature: library_trait_implementation::encode(template).map_err(invalid)?,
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
pub(super) fn native_record(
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

/// The native signature and the implementation references needed to restore its selected view.
struct SelectedNativeSignature {
    metadata: Metadata,
    signature_digest: Option<[u8; 32]>,
    keys: Vec<LibraryDeclarationKey>,
    flags: Vec<(bool, bool)>,
}

/// Select the authored signature or only its thread-safety evidence, retaining the matching implementation slots.
fn select_native_signature(
    kind: LibraryDeclarationKind,
    signature: Vec<u8>,
    references: &[LibraryDeclarationKey],
    thread_lookup: bool,
) -> Result<SelectedNativeSignature, LibraryManifestError> {
    let mut metadata = match kind {
        LibraryDeclarationKind::Function => internal_models_native::library_native_function::read_metadata(signature),
        LibraryDeclarationKind::Const | LibraryDeclarationKind::Static => {
            internal_models_native::library_native_constant::read_metadata(signature)
        }
        LibraryDeclarationKind::Class | LibraryDeclarationKind::Enum | LibraryDeclarationKind::TypeAlias => {
            library_native_type::read_metadata(signature, kind)
        }
        LibraryDeclarationKind::Trait => library_native_trait::read_metadata(signature),
        _ => read_embedded(signature),
    }
    .map_err(invalid)?;
    let fields = signature_fields(&mut metadata)?;
    let signature_digest = fields
        .iter()
        .position(|field| field.key == SIGNATURE_DIGEST)
        .map(|index| {
            let Metadata::Text(digest) = fields.remove(index).value else {
                return Err(invalid("invalid native signature digest"));
            };
            let mut bytes = [0; 32];
            hex::decode_to_slice(digest, &mut bytes).map_err(|error| invalid(error.to_string()))?;
            Ok(bytes)
        })
        .transpose()?;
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
    let keys = implementation_references(references, &selecting)?;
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
    Ok(SelectedNativeSignature {
        metadata,
        signature_digest,
        keys,
        flags,
    })
}

/// Move the selected signature or thread-safety projection and layout into the checked Rust lookup.
pub(super) fn restore_native(
    path: &str,
    key: LibraryDeclarationKey,
    mut row: LibraryDeclarationRow,
    exported: bool,
    alias: Option<NativeAliasBinding>,
    project: Option<&dyn Fn(&str) -> Option<String>>,
    view: RustSignatureView<'_>,
    read_template: impl Fn(
        &LibraryDeclarationKey,
        Option<&dyn Fn(&str) -> Option<String>>,
    ) -> Result<RustImplementedTrait, LibraryManifestError>,
) -> Result<NativeLookup, LibraryManifestError> {
    let names = NameProjection::new(project);
    let display = |text: &str| names.name(text);
    let keep_signature = view.keeps_definition();
    let thread_lookup = rust_thread_safety_owner(path).is_some();
    let SelectedNativeSignature {
        mut metadata,
        signature_digest,
        keys,
        flags,
    } = select_native_signature(key.kind, row.signature, &row.references, thread_lookup)?;
    row.references.retain(|key| {
        key.kind != LibraryDeclarationKind::TraitImplementation && !implementation_spellings::is_alias(key)
    });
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
    let templates = keys
        .iter()
        .map(|key| view.implementation(key, &names, |names| names.read(|project| read_template(key, project))))
        .collect::<Result<Vec<_>, _>>()?;
    signature.kind = restore_implementations(signature.kind, templates, &flags)?;
    let defining_kind = if keep_signature && names.changed() {
        let defining: NativeSignature<Option<String>, RustItemKind> =
            restore(defining.ok_or_else(|| invalid("native signature projection lost its defining facts"))?)
                .map_err(invalid)?;
        let templates = keys
            .iter()
            .map(|key| read_template(key, None))
            .collect::<Result<Vec<_>, _>>()?;
        Some(restore_implementations(defining.kind, templates, &flags)?)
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
    let mut declaration = NativeDeclaration {
        definition: key,
        defining_library: row.library,
        alias,
        exporting_library,
        body_digest: row.body_digest,
        signature_digest,
        references: row.references,
        fields,
    };
    if keep_signature && !thread_lookup && declaration.signature_digest.is_none() {
        declaration.signature_digest = Some(
            declaration
                .digest_signature(row.exported, defining_kind.as_ref().unwrap_or(&signature.kind))
                .map_err(|error| invalid(error.to_string()))?,
        );
    }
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
        declaration: Some(declaration),
        defining_kind,
        public_type: None,
    })
}
