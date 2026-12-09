//! The library manifest (`.incnlib`): the vocabulary a checked library publishes and a consumer's frontend resolves
//! against.
//!
//! The manifest model embeds the checked exports, resolved types and source anchors the typechecker produces. A library
//! unit's publication writes it and the Loaf index reads it (DD-0007). JSON is the on-disk encoding, behind typed read
//! and write APIs.

pub mod capabilities;
mod checked_replay;
pub mod compiler_records;
pub mod declaration_records;
pub mod executable_ranges;
pub mod executable_surface;
pub mod fact_set;
pub mod install_record;
mod model;
pub(crate) mod ownership;
pub mod package_internal;
pub mod public_identities;
mod retained;
mod type_projection;
mod type_refs;
pub mod type_scope;
mod validation;
pub mod wire;

use incan_vocab::{
    DslSurface, KeywordRegistration as VocabKeywordRegistration, LibraryManifest as VocabProviderManifest,
};

pub use checked_replay::CheckedExportReplay;
use model::legacy_library_contract_metadata;
pub use model::{
    AliasExport, CanonicalIdentityExport, CanonicalIdentityNamespaceExport, CanonicalIdentityOriginExport,
    CanonicalIdentitySpanExport, ClassExport, ClassReceiverSectionExport, CompiledProviderMetadata, ConstExport,
    EnumExport, EnumValueExport, EnumValueTypeExport, EnumVariantAliasExport, EnumVariantExport,
    ExecutableRepresentationExport, ExportIdentity, ExportIdentityKind, ExportIdentityProjection, FieldExport,
    FieldRequirementExport, FunctionExport, ImplementationAssociatedTypeExport, ImplementationTraitBoundExport,
    ImplementationTraitBoundOriginExport, ImplementationTypeParamExport, LEGACY_LIBRARY_IDENTITY_GRAPH_SCHEMA_VERSION,
    LIBRARY_IDENTITY_GRAPH_SCHEMA_VERSION, LibraryContractMetadata, LibraryExports, LibraryIdentityGraph,
    LibraryManifest, LibraryManifestError, LibraryRustAbi, MadePrivateExport, MadePrivateTypeExport,
    MemberVisibilityExport, MethodExport, ModelExport, NativeUnionExport, NativeUnionOwnerExport,
    NativeUnionProjection, NewtypeConstraintExport, NewtypeConstraintKeyExport, NewtypeExport, NominalTypeOriginExport,
    ParamDefaultCallArgExport, ParamDefaultCallSignatureExport, ParamDefaultDictEntryExport, ParamDefaultExport,
    ParamExport, ParamKindExport, PartialExport, PartialPresetExport, PartialTargetKindExport, PresetDictEntryExport,
    PresetModelFieldExport, PresetValueExport, PropertyExport, ProviderDependencyKind, ProviderDependencyMetadata,
    ProviderFactKind, ProviderFactRequirement, ProviderFeatureMetadata, ProviderModuleClaim, ProviderOperationMetadata,
    ReceiverExport, SoftKeywordActivation, SoftKeywordExports, StaticExport, TraitExport, TypeAliasExport,
    TypeBoundExport, TypeParamExport, TypeRef, VocabDesugarerArtifact, VocabExports, VocabProvenance,
    param_default_from_checked, params_from_checked,
};
pub(crate) use model::{function_export_from_checked, validate_source_signature};
pub use ownership::OwnershipExport;
pub use package_internal::{MemberPartialExport, PackageInternalExports, SourceDefaultExport};
pub use type_projection::{
    VisitTypeRefs, contains_native_union, visit_copied_type_refs, with_checked_type_origins, with_checked_type_routes,
    with_native_nominal_origins, with_self_owned_native_unions,
};
pub use type_refs::resolved_type_from_manifest_type_ref;
pub use type_refs::type_ref_from_resolved;

/// Stable on-disk format version for `.incnlib` manifests.
///
/// Format 6 dropped the vocabulary helper bindings, Cargo dependency and stdlib feature lists, the desugarer
/// artifact's target, profile and entry point, and provider implementation facets.
pub const LIBRARY_MANIFEST_FORMAT: u32 = 6;

/// Providers carrying explicit ownership require this capability so older readers cannot erase a source-only contract.
pub const OWNERSHIP_MANIFEST_FORMAT: u32 = 7;

/// Stable schema version for generic provider metadata embedded in `.incnlib` manifests.
pub const COMPILED_PROVIDER_METADATA_SCHEMA_VERSION: u32 = 1;

/// Stable schema version for Rust ABI metadata embedded in `.incnlib` manifests.
pub const RUST_ABI_SCHEMA_VERSION: u32 = 2;
