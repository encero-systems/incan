//! The checked library facts a consumer's frontend resolves against.
//!
//! The compiler's semantic model holds checked exports, resolved types and source anchors. A Loaf bake persists the
//! independently addressed record set and its publication marker, and the Loaf index selects the needed records.

pub mod capabilities;
mod checked_replay;
mod checked_signature;
pub mod compiler_records;
mod declaration_facts;
pub mod declaration_records;
pub mod executable_ranges;
pub mod executable_surface;
pub mod fact_set;
pub(crate) mod fact_value;
pub mod install_record;
mod model;
mod native_publication;
pub(crate) use native_publication::{NATIVE_RECORD_REVISION, prepare_mixed_records};
pub(crate) mod ownership;
pub mod package_internal;
pub mod public_identities;
mod publication_marker;
pub mod record_scope;
mod root_signature;
mod signature_positions;
mod type_projection;
mod type_refs;
pub mod type_scope;
mod validation;
pub mod wire;

use incan_vocab::{
    DslSurface, KeywordRegistration as VocabKeywordRegistration, LibraryManifest as VocabProviderManifest,
};

pub use checked_replay::CheckedExportReplay;
pub(crate) use declaration_facts::declaration_key;
use model::legacy_library_contract_metadata;
pub use model::{
    AliasExport, CanonicalIdentityExport, CanonicalIdentityNamespaceExport, CanonicalIdentityOriginExport,
    CanonicalIdentitySpanExport, ClassExport, ClassReceiverSectionExport, CompiledProviderMetadata, ConstExport,
    EnumExport, EnumValueExport, EnumValueTypeExport, EnumVariantAliasExport, EnumVariantExport,
    ExecutableRepresentationExport, ExportIdentities, ExportIdentity, ExportIdentityKind, ExportIdentityProjection,
    FieldExport, FieldRequirementExport, FunctionExport, ImplementationAssociatedTypeExport,
    ImplementationTraitBoundExport, ImplementationTraitBoundOriginExport, ImplementationTypeParamExport,
    LEGACY_LIBRARY_IDENTITY_GRAPH_SCHEMA_VERSION, LIBRARY_IDENTITY_GRAPH_SCHEMA_VERSION, LibraryContractMetadata,
    LibraryExports, LibraryIdentityGraph, LibraryManifest, LibraryManifestError, LibraryRustAbi, MadePrivateExport,
    MadePrivateTypeExport, MemberVisibilityExport, MethodExport, MethodReadDecoratorExport, ModelExport,
    NativeUnionExport, NativeUnionOwnerExport, NativeUnionProjection, NewtypeConstraintExport,
    NewtypeConstraintKeyExport, NewtypeExport, NominalTypeOriginExport, ParamDefaultCallArgExport,
    ParamDefaultCallSignatureExport, ParamDefaultDictEntryExport, ParamDefaultExport, ParamExport, ParamKindExport,
    PartialExport, PartialPresetExport, PartialTargetKindExport, PresetDictEntryExport, PresetModelFieldExport,
    PresetValueExport, PropertyExport, ProviderDependencyKind, ProviderDependencyMetadata, ProviderFactKind,
    ProviderFactRequirement, ProviderFeatureMetadata, ProviderModuleClaim, ProviderOperationMetadata, ReceiverExport,
    SoftKeywordActivation, SoftKeywordExports, StaticExport, StoredCallableWitnessExport, TraitExport, TypeAliasExport,
    TypeBoundExport, TypeParamExport, TypeRef, VocabDesugarerArtifact, VocabExports, VocabProvenance,
    param_default_from_checked, params_from_checked,
};
pub(crate) use model::{
    ParameterDefaults, function_export_from_checked, partial_export_from_checked, type_bound_from_checked,
    type_param_from_checked, validate_source_signature,
};
pub(crate) use native_publication::NativeLibraryReader;
pub use native_publication::{
    RustFactSetFiles, prepare_rust_fact_set, select_rust_declaration, write_rust_fact_set, write_rust_library_records,
};
pub use ownership::OwnershipExport;
pub use package_internal::{MemberPartialExport, PackageInternalExports, ProgramEntryExport, SourceDefaultExport};
pub use type_projection::{
    TypeOriginLookup, VisitTypeRefs, contains_native_union, visit_copied_type_refs, with_checked_type_origins,
    with_checked_type_routes, with_native_nominal_origins, with_self_owned_native_unions,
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
