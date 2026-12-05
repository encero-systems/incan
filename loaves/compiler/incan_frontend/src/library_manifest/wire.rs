//! Raw transport structs and conversions for `.incnlib` payloads.
//!
//! These types mirror the serialized JSON shape. They stay private to the module so the rest of the compiler deals in
//! validated semantic types instead of transport details.

use serde::{Deserialize, Serialize};

use super::{
    AliasExport, ClassExport, ConstExport, DslSurface, EnumExport, FunctionExport, LibraryContractMetadata,
    LibraryExports, LibraryManifest, LibraryManifestError, LibraryRustAbi, MadePrivateTypeExport, ModelExport,
    NewtypeExport, PackageInternalExports, PartialExport, SoftKeywordActivation, SoftKeywordExports, StaticExport,
    TraitExport, TypeAliasExport, VocabDesugarerArtifact, VocabExports, VocabKeywordRegistration, VocabProvenance,
    VocabProviderManifest, legacy_library_contract_metadata,
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawLibraryManifest {
    pub(super) name: String,
    pub(super) version: String,
    pub(super) incan_version: String,
    pub(super) manifest_format: u32,
    pub(super) exports: RawLibraryExports,
    #[serde(default)]
    pub(super) made_private_types: Vec<MadePrivateTypeExport>,
    #[serde(default)]
    pub(super) vocab: Option<RawVocabExports>,
    pub(super) soft_keywords: RawSoftKeywordExports,
    #[serde(default = "legacy_library_contract_metadata")]
    pub(super) contract_metadata: LibraryContractMetadata,
    #[serde(default)]
    pub(super) rust_abi: Option<LibraryRustAbi>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) package_internal: Option<PackageInternalExports>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub(super) struct RawLibraryExports {
    #[serde(default)]
    pub(super) aliases: Vec<AliasExport>,
    #[serde(default)]
    pub(super) partials: Vec<PartialExport>,
    #[serde(default)]
    pub(super) models: Vec<ModelExport>,
    #[serde(default)]
    pub(super) classes: Vec<ClassExport>,
    #[serde(default)]
    pub(super) functions: Vec<FunctionExport>,
    #[serde(default)]
    pub(super) traits: Vec<TraitExport>,
    #[serde(default)]
    pub(super) enums: Vec<EnumExport>,
    #[serde(default)]
    pub(super) type_aliases: Vec<TypeAliasExport>,
    #[serde(default)]
    pub(super) newtypes: Vec<NewtypeExport>,
    #[serde(default)]
    pub(super) consts: Vec<ConstExport>,
    #[serde(default)]
    pub(super) statics: Vec<StaticExport>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub(super) struct RawSoftKeywordExports {
    #[serde(default)]
    pub(super) activations: Vec<SoftKeywordActivation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct RawVocabExports {
    pub(super) metadata_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) unit_identity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) checked_source: Option<RawCheckedSourceVocab>,
    pub(super) crate_path: String,
    pub(super) package_name: String,
    #[serde(default)]
    pub(super) keyword_registrations: Vec<VocabKeywordRegistration>,
    #[serde(default)]
    pub(super) dsl_surfaces: Vec<DslSurface>,
    #[serde(default)]
    pub(super) provider_manifest: VocabProviderManifest,
    #[serde(default)]
    pub(super) desugarer_artifact: Option<VocabDesugarerArtifact>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct RawCheckedSourceVocab {
    pub(super) export_digest: String,
}

impl RawVocabExports {
    /// Preserve the single vocabulary wire shape for library publication and producer identity encoding.
    pub(super) fn from_semantic(vocab: &VocabExports) -> Self {
        let (unit_identity, checked_source) = match &vocab.provenance {
            VocabProvenance::Native { unit_identity } => (Some(unit_identity.clone()), None),
            VocabProvenance::CheckedSource { export_digest } => (
                None,
                Some(RawCheckedSourceVocab {
                    export_digest: export_digest.clone(),
                }),
            ),
        };
        Self {
            metadata_version: vocab.metadata_version,
            unit_identity,
            checked_source,
            crate_path: vocab.crate_path.clone(),
            package_name: vocab.package_name.clone(),
            keyword_registrations: vocab.keyword_registrations.clone(),
            dsl_surfaces: vocab.dsl_surfaces.clone(),
            provider_manifest: vocab.provider_manifest.clone(),
            desugarer_artifact: vocab.desugarer_artifact.clone(),
        }
    }

    /// Move the private vocabulary transport into the public semantic value used by compiler consumers.
    pub(super) fn into_semantic(self) -> Result<VocabExports, LibraryManifestError> {
        let provenance = match (self.unit_identity, self.checked_source) {
            (Some(unit_identity), None) => VocabProvenance::Native { unit_identity },
            (None, Some(checked_source)) => VocabProvenance::CheckedSource {
                export_digest: checked_source.export_digest,
            },
            _ => return Err(invalid_vocabulary_provenance()),
        };
        Ok(VocabExports {
            metadata_version: self.metadata_version,
            provenance,
            crate_path: self.crate_path,
            package_name: self.package_name,
            keyword_registrations: self.keyword_registrations,
            dsl_surfaces: self.dsl_surfaces,
            provider_manifest: self.provider_manifest,
            desugarer_artifact: self.desugarer_artifact,
        })
    }
}

/// The refusal for a vocabulary with no provenance, or with both a native and a checked-source one.
pub(super) fn invalid_vocabulary_provenance() -> LibraryManifestError {
    LibraryManifestError::Invalid("vocabulary must have exactly one native or checked-source provenance".into())
}

impl RawLibraryManifest {
    /// Convert the compiler-facing manifest model into the serialized manifest transport shape.
    pub fn from_semantic(semantic: &LibraryManifest) -> Self {
        Self {
            name: semantic.name.clone(),
            version: semantic.version.clone(),
            incan_version: semantic.incan_version.clone(),
            manifest_format: if semantic.manifest_format == super::LIBRARY_MANIFEST_FORMAT
                && semantic.has_explicit_ownership_contracts()
            {
                super::OWNERSHIP_MANIFEST_FORMAT
            } else {
                semantic.manifest_format
            },
            exports: RawLibraryExports {
                aliases: semantic.exports.aliases.clone(),
                partials: semantic.exports.partials.clone(),
                models: semantic.exports.models.clone(),
                classes: semantic.exports.classes.clone(),
                functions: semantic.exports.functions.clone(),
                traits: semantic.exports.traits.clone(),
                enums: semantic.exports.enums.clone(),
                type_aliases: semantic.exports.type_aliases.clone(),
                newtypes: semantic.exports.newtypes.clone(),
                consts: semantic.exports.consts.clone(),
                statics: semantic.exports.statics.clone(),
            },
            made_private_types: semantic.made_private_types.clone(),
            vocab: semantic.vocab.as_ref().map(RawVocabExports::from_semantic),
            soft_keywords: RawSoftKeywordExports {
                activations: semantic.soft_keywords.activations.clone(),
            },
            contract_metadata: semantic.contract_metadata.clone(),
            rust_abi: semantic.rust_abi.clone(),
            package_internal: semantic.package_internal.clone(),
        }
    }

    /// Decode a validated raw manifest into the compiler-facing manifest model.
    pub(super) fn into_semantic(self) -> Result<LibraryManifest, LibraryManifestError> {
        Ok(LibraryManifest {
            name: self.name,
            version: self.version,
            incan_version: self.incan_version,
            manifest_format: self.manifest_format,
            exports: LibraryExports {
                aliases: self.exports.aliases,
                partials: self.exports.partials,
                models: self.exports.models,
                classes: self.exports.classes,
                functions: self.exports.functions,
                traits: self.exports.traits,
                enums: self.exports.enums,
                type_aliases: self.exports.type_aliases,
                newtypes: self.exports.newtypes,
                consts: self.exports.consts,
                statics: self.exports.statics,
            },
            made_private_types: self.made_private_types,
            vocab: self.vocab.map(RawVocabExports::into_semantic).transpose()?,
            soft_keywords: SoftKeywordExports {
                activations: self.soft_keywords.activations,
            },
            contract_metadata: self.contract_metadata,
            rust_abi: self.rust_abi,
            package_internal: self.package_internal,
        })
    }
}
