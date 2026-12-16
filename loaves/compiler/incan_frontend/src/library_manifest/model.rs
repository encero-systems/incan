use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::type_refs::type_ref_from_resolved;
use super::validation::validate_raw_manifest;
use super::wire::{RawLibraryManifest, RawVocabExports};
use super::{
    COMPILED_PROVIDER_METADATA_SCHEMA_VERSION, DslSurface, LIBRARY_MANIFEST_FORMAT, RUST_ABI_SCHEMA_VERSION,
    VocabKeywordRegistration, VocabProviderManifest,
};
pub use internal_models_native::library_callable_api::{CallableApiExport, ReturnMapping};

/// Type-directed metadata associated with a source callable in the checked API's declaration order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallableApiEntry {
    /// Position among package functions and methods, in checked declaration order.
    pub position: usize,
    /// Source anchor of that slot. Same-name overloads have distinct positions.
    pub anchor: String,
    /// Checked type-directed or decorator facts.
    #[serde(flatten)]
    pub facts: CallableApiExport,
}

use crate::api_metadata::CheckedApiMetadataPackage;
use crate::contract_metadata::ContractMetadataPackage as ModelContractMetadataPackage;
use crate::library_exports::{
    CheckedAliasExport, CheckedClassExport, CheckedConstExport, CheckedEnumExport, CheckedExportIdentity,
    CheckedExportKind, CheckedExportProjection, CheckedFunctionExport, CheckedModelExport, CheckedNamedExport,
    CheckedNewtypeExport, CheckedParamDefault, CheckedParamDefaultCallSignature, CheckedPartialExport,
    CheckedPartialTargetKind, CheckedPresetValue, CheckedProperty, CheckedStaticExport, CheckedTraitExport,
    CheckedTypeAliasExport, CheckedTypeBound, CheckedTypeParam,
};
use crate::registry_metadata::CheckedRegistryMetadataPackage;
use crate::symbols::{
    CallableParam, ImplementationTraitBoundInfo, ImplementationTraitBoundOriginInfo, ImplementationTypeParamInfo,
    NewtypePrimitiveConstraint, ValueEnumBacking, ValueEnumValue,
};
use incan_lang::interop::RustItemMetadata;
use incan_semantics_core::{
    AbiV0RuntimeRequirement, CanonicalSymbolId, HirSourceSpan, SemanticSourceTargetKind, SymbolNamespace, SymbolOrigin,
};

use super::{OWNERSHIP_MANIFEST_FORMAT, ownership, type_projection, with_checked_type_origins};

mod checked_conversion;
mod declaration_exports;
mod identity_graph;
mod manifest_impls;
mod provider_metadata;
mod type_exports;

pub(crate) use checked_conversion::{ParameterDefaults, function_export_from_checked};
use checked_conversion::{
    alias_export_from_checked, class_export_from_checked, const_export_from_checked, enum_export_from_checked,
    export_identity_from_checked, model_export_from_checked, newtype_export_from_checked, partial_export_from_checked,
    rewrite_type_ref_names, static_export_from_checked, trait_export_from_checked, type_alias_export_from_checked,
};
pub use checked_conversion::{param_default_from_checked, params_from_checked};
pub use declaration_exports::{
    ClassExport, ConstExport, EnumExport, EnumValueExport, EnumValueTypeExport, EnumVariantAliasExport,
    EnumVariantExport, FieldRequirementExport, FunctionExport, MethodExport, MethodReadDecoratorExport, ModelExport,
    NewtypeConstraintExport, NewtypeConstraintKeyExport, NewtypeExport, ParamDefaultCallArgExport,
    ParamDefaultCallSignatureExport, ParamDefaultDictEntryExport, ParamDefaultExport, ParamExport, ParamKindExport,
    StaticExport, TraitExport, TypeAliasExport,
};
pub(in crate::library_manifest) use identity_graph::legacy_library_contract_metadata;
use identity_graph::legacy_library_identity_graph;
pub(crate) use identity_graph::validate_source_signature;
pub use identity_graph::{
    CanonicalIdentityExport, CanonicalIdentityNamespaceExport, CanonicalIdentityOriginExport,
    CanonicalIdentitySpanExport, ExportIdentity, ExportIdentityKind, ExportIdentityProjection,
    LEGACY_LIBRARY_IDENTITY_GRAPH_SCHEMA_VERSION, LIBRARY_IDENTITY_GRAPH_SCHEMA_VERSION, LibraryIdentityGraph,
    LibraryRustAbi,
};
pub use provider_metadata::{
    ClassReceiverSectionExport, CompiledProviderMetadata, ExecutableRepresentationExport, LibraryContractMetadata,
    ProviderDependencyKind, ProviderDependencyMetadata, ProviderFactKind, ProviderFactRequirement,
    ProviderFeatureMetadata, ProviderModuleClaim, ProviderOperationMetadata, StoredCallableWitnessExport,
};
pub use type_exports::{
    FieldExport, ImplementationAssociatedTypeExport, ImplementationTraitBoundExport,
    ImplementationTraitBoundOriginExport, ImplementationTypeParamExport, MadePrivateExport, MemberVisibilityExport,
    NativeUnionExport, NativeUnionOwnerExport, NativeUnionProjection, NominalTypeOriginExport, PropertyExport,
    ReceiverExport, TypeBoundExport, TypeParamExport, TypeRef,
};

/// Errors surfaced while reading, parsing, serializing, or validating `.incnlib` manifests.
#[derive(Debug, thiserror::Error)]
pub enum LibraryManifestError {
    /// Reading manifest contents from disk failed.
    #[error("failed to read {path}: {source}")]
    Read { path: PathBuf, source: std::io::Error },
    /// The manifest payload could not be decoded from its transport format.
    #[error("failed to parse library manifest: {0}")]
    Parse(String),
    /// The manifest payload could not be encoded into its transport format.
    #[error("failed to serialize library manifest: {0}")]
    Serialize(String),
    /// The manifest decoded successfully but violated semantic validation rules.
    #[error("invalid library manifest: {0}")]
    Invalid(String),
}

/// Semantic representation of one library manifest (`.incnlib`).
///
/// This is the compiler-facing form used after the raw transport payload has been validated and decoded. It captures
/// the exported library surface, optional vocab metadata, and optional soft-keyword activations in a transport-agnostic
/// shape.
#[derive(Debug, Clone, PartialEq)]
pub struct LibraryManifest {
    /// Published library name.
    pub name: String,
    /// Published library version.
    pub version: String,
    /// Minimum compiler version expected by the manifest payload.
    pub incan_version: String,
    /// Stable manifest-format discriminator for on-disk compatibility.
    pub manifest_format: u32,
    /// Public exports visible to consumers of the library.
    pub exports: LibraryExports,
    /// Private nominal declarations that retain an RFC 150 migration refusal for compiled consumers.
    pub made_private_types: Vec<MadePrivateTypeExport>,
    /// Optional vocab-provider metadata for DSL registration and desugaring.
    pub vocab: Option<VocabExports>,
    /// Optional soft-keyword activations exported by this library.
    pub soft_keywords: SoftKeywordExports,
    /// Optional RFC 048 checked metadata embedded in the manifest.
    pub contract_metadata: LibraryContractMetadata,
    /// Optional Rust-backed ABI metadata captured at library publication time.
    pub rust_abi: Option<LibraryRustAbi>,
    /// What a project's shared library publishes for its own package alone (DD-0007); absent for every other Loaf.
    pub package_internal: Option<super::PackageInternalExports>,
}

/// Public library exports grouped by declaration kind.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct LibraryExports {
    pub aliases: Vec<AliasExport>,
    pub partials: Vec<PartialExport>,
    pub models: Vec<ModelExport>,
    pub classes: Vec<ClassExport>,
    pub functions: Vec<FunctionExport>,
    pub traits: Vec<TraitExport>,
    pub enums: Vec<EnumExport>,
    pub type_aliases: Vec<TypeAliasExport>,
    pub newtypes: Vec<NewtypeExport>,
    pub consts: Vec<ConstExport>,
    pub statics: Vec<StaticExport>,
}

/// Published refusal metadata for a nominal type that used to be public.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MadePrivateTypeExport {
    pub module_path: Vec<String>,
    pub name: String,
    pub facts: MadePrivateExport,
}

/// Exported declaration-level alias metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AliasExport {
    pub name: String,
    pub target_path: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projected_function: Option<FunctionExport>,
    /// Checked nominal target retained by a public type re-export.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projected_type: Option<TypeRef>,
}

/// Exported partial callable preset metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartialExport {
    pub name: String,
    pub target_path: Vec<String>,
    pub target_kind: PartialTargetKindExport,
    pub presets: Vec<PartialPresetExport>,
    pub type_params: Vec<TypeParamExport>,
    pub params: Vec<ParamExport>,
    pub return_type: TypeRef,
    pub is_async: bool,
}

/// Semantic kind of the callable target projected by a public partial.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartialTargetKindExport {
    Function,
    ModelConstructor,
    ClassConstructor,
    NewtypeConstructor,
    Partial,
    Unknown,
}

/// One preset keyword published by a partial callable preset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartialPresetExport {
    pub name: String,
    pub ty: TypeRef,
    pub value: PresetValueExport,
}

/// Metadata-safe preset expression value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum PresetValueExport {
    Int(i64),
    Float(String),
    Bool(bool),
    String(String),
    Bytes(Vec<u8>),
    None,
    List(Vec<PresetValueExport>),
    Set(Vec<PresetValueExport>),
    Tuple(Vec<PresetValueExport>),
    Dict(Vec<PresetDictEntryExport>),
    ConstRef(Vec<String>),
    ModelLiteral {
        name: String,
        fields: Vec<PresetModelFieldExport>,
    },
    Unsupported,
}

/// One metadata-safe dict preset entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresetDictEntryExport {
    pub key: PresetValueExport,
    pub value: PresetValueExport,
}

/// One metadata-safe model-literal preset field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresetModelFieldExport {
    pub name: String,
    pub value: PresetValueExport,
}

/// Soft keywords that become active when the library is imported.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SoftKeywordExports {
    pub activations: Vec<SoftKeywordActivation>,
}

/// Published producer vocabulary descriptors packaged with the ordinary library manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VocabExports {
    /// The schema of the Incan registration that produced these descriptors.
    pub metadata_version: u32,
    /// The native registration or the checked source export that supplied this grammar.
    pub provenance: VocabProvenance,
    /// Project-relative Incan entry path, retained under the historical descriptor field spelling.
    pub crate_path: String,
    /// The Loaf that registered these descriptors.
    pub package_name: String,
    /// Keywords registered by the vocab provider.
    pub keyword_registrations: Vec<VocabKeywordRegistration>,
    /// Declarative surface descriptions exported by the vocab provider.
    pub dsl_surfaces: Vec<DslSurface>,
    /// Provider-side manifest used by desugarers and helper binding resolution.
    pub provider_manifest: VocabProviderManifest,
    /// Optional packaged desugarer artifact used at compile time.
    pub desugarer_artifact: Option<VocabDesugarerArtifact>,
}

/// Exclusive producer evidence for a vocabulary's grammar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VocabProvenance {
    /// Identity of the native registration unit, including its imports and compiled inputs.
    Native { unit_identity: String },
    /// Identity of the strict checked export for this vocabulary's canonical entry and provider.
    CheckedSource { export_digest: String },
}

impl VocabExports {
    /// Validate the grammar of a prepared registration using the same rules as manifest admission.
    pub fn validate_descriptors(&self) -> Result<(), LibraryManifestError> {
        super::validation::validate_vocabulary_descriptors(&self.dsl_surfaces)
    }

    /// Encode one vocabulary record through the private wire shape shared with complete library manifests.
    pub fn encode_fact_value(&self) -> Result<Vec<u8>, LibraryManifestError> {
        crate::library_manifest::fact_value::encode(&RawVocabExports::from_semantic(self))
    }

    /// Decode one authenticated vocabulary record without exposing the private manifest wire type.
    pub(crate) fn decode_fact_value(content: &[u8], provider: &str) -> Result<Self, LibraryManifestError> {
        let raw = crate::library_manifest::fact_value::decode::<RawVocabExports>(content)?;
        super::validation::validate_vocabulary(&raw, provider)?;
        raw.into_semantic()
    }
}

/// Packaged compile-time desugarer artifact metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VocabDesugarerArtifact {
    /// RFC 124 identity of the compiled native vocabulary unit.
    #[serde(default)]
    pub unit_identity: String,
    /// Artifact representation understood by the compiler.
    pub artifact_kind: incan_vocab::DesugarerArtifactKind,
    /// Public syntax version of the worker protocol the artifact speaks.
    pub abi_version: u32,
    /// Normalized relative path from the packaged Loaf root to the artifact file.
    pub relative_path: String,
    /// SHA-256 digest used to verify the packaged artifact on the consumer side.
    pub sha256: String,
}

/// One import-activated soft keyword exported by a library.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SoftKeywordActivation {
    /// Namespace whose import activates the keyword.
    pub namespace: String,
    /// Soft keyword lexeme activated by that namespace.
    pub keyword: String,
}
