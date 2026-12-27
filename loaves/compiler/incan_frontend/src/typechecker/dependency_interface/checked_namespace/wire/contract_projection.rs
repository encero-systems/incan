//! Typed publisher and selected registry reader for a Loaf's checked contract metadata.

use super::{Cell, Project, read_fields, to_atom, to_cell};
use crate::api_metadata::{
    CheckedApiMetadataPackage, CheckedApiPackageIdentity, CheckedApiPublicNamespace, CheckedApiPublicNamespaceMember,
};
use crate::contract_metadata::{CanonicalModelBundle, CanonicalModelField, ContractMetadataPackage};
use crate::library_manifest::{
    ClassReceiverSectionExport, CompiledProviderMetadata, ExecutableRepresentationExport, LibraryContractMetadata,
    MemberPartialExport, PackageInternalExports, ProgramEntryExport, ProviderDependencyKind,
    ProviderDependencyMetadata, ProviderFactKind, ProviderFactRequirement, ProviderFeatureMetadata,
    ProviderModuleClaim, ProviderOperationMetadata, SourceDefaultExport, StoredCallableWitnessExport,
};
use crate::registry_metadata::{
    CheckedRegistryDefinition, CheckedRegistryDictEntry, CheckedRegistryEntry, CheckedRegistryMetadataModule,
    CheckedRegistryMetadataPackage, CheckedRegistryModelField, CheckedRegistryPackageIdentity,
    CheckedRegistryProvenance, CheckedRegistryReexport, CheckedRegistrySourceAnchor, CheckedRegistrySubjectKind,
    CheckedRegistryValue,
};
use incan_semantics_core::authority::{CapabilityGrantDeclaration, ScopeValueKind};
use internal_models_native::library_contract_record;
use serde::{Deserialize, Serialize};

/// The admitted contract view including facts available only to units of this package.
#[derive(Serialize, Deserialize)]
pub(crate) struct PublishedContract {
    #[serde(flatten)]
    pub(crate) metadata: LibraryContractMetadata,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) package_internal: Option<PackageInternalExports>,
}

/// Project borrowed fields. The selected registry remains addressable inside the typed row.
pub(crate) fn encode(
    metadata: &LibraryContractMetadata,
    package_internal: Option<&PackageInternalExports>,
) -> Result<Vec<u8>, String> {
    let LibraryContractMetadata {
        stored_callable_witnesses,
        record_package,
        models,
        api,
        caller_default_docs,
        registry,
        identity_graph,
        executable_representation,
        install_record_digest,
        native_unions,
        provider,
    } = metadata;
    library_contract_record::encode(to_atom(Cell::Record(vec![
        (0x2bb538a5e985, stored_callable_witnesses.project()),
        (0x3b90579d7bd0, record_package.project()),
        (0x8edcc26c0f6c, models.project()),
        (0x14c2529eb449, api.project()),
        (0x50573c7eeb8a, caller_default_docs.project()),
        (0x872491a30d60, registry.project()),
        (0x856afab6a153, identity_graph.project()),
        (0x107a27f48bf7, executable_representation.project()),
        (0x1738f2d46325, install_record_digest.project()),
        (0x352e2a4c7d0d, native_unions.project()),
        (0x5c4c1964340a, provider.project()),
        (
            0xbfbcfc7d5acf,
            package_internal
                .map(Project::project)
                .map_or(Cell::None, |value| Cell::Some(Box::new(value))),
        ),
    ])))
}

/// Restore the selected published view, refusing fields that disagree with the closed contract shape.
pub(crate) fn decode(bytes: &[u8]) -> Result<Option<PublishedContract>, String> {
    library_contract_record::decode(bytes)?
        .map(|value| restore(to_cell(value).map_err(String::from)?))
        .transpose()
}

/// Open the single registry field in the typed row without restoring public API declarations.
pub(crate) fn registry(bytes: &[u8]) -> Result<Option<Option<CheckedRegistryMetadataPackage>>, String> {
    library_contract_record::registry(bytes)?
        .map(|value| Option::restore(to_cell(value).map_err(String::from)?))
        .transpose()
}

/// Restore all fields of the single root using their stable member identities.
fn restore(value: Cell) -> Result<PublishedContract, String> {
    let Cell::Record(fields) = value else {
        return Err("expected typed Loaf contract record".into());
    };

    let [
        stored_callable_witnesses,
        record_package,
        models,
        api,
        caller_default_docs,
        registry,
        identity_graph,
        executable_representation,
        install_record_digest,
        native_unions,
        provider,
        package_internal,
    ] = read_fields(
        fields,
        [
            0x2bb538a5e985,
            0x3b90579d7bd0,
            0x8edcc26c0f6c,
            0x14c2529eb449,
            0x50573c7eeb8a,
            0x872491a30d60,
            0x856afab6a153,
            0x107a27f48bf7,
            0x1738f2d46325,
            0x352e2a4c7d0d,
            0x5c4c1964340a,
            0xbfbcfc7d5acf,
        ],
    )?;
    Ok(PublishedContract {
        metadata: LibraryContractMetadata {
            stored_callable_witnesses: Project::restore(stored_callable_witnesses)?,
            record_package: Project::restore(record_package)?,
            models: Project::restore(models)?,
            api: Project::restore(api)?,
            caller_default_docs: Project::restore(caller_default_docs)?,
            registry: Project::restore(registry)?,
            identity_graph: Project::restore(identity_graph)?,
            executable_representation: Project::restore(executable_representation)?,
            install_record_digest: Project::restore(install_record_digest)?,
            native_unions: Project::restore(native_unions)?,
            provider: Project::restore(provider)?,
        },
        package_internal: Project::restore(package_internal)?,
    })
}

model! { StoredCallableWitnessExport {
    mutable: 0x1da805f3d03b,
    slot: 0x6558838331b7,
    caller: 0x61de55ba3388,
    span: 0x37a0025aa1f2,
} }

model! { ContractMetadataPackage {
    schema_version: 0x8c08b3c1c990,
    model_bundles: 0x35fb14b74082,
} }

model! { CanonicalModelBundle {
    schema_version: 0x8c08b3c1c990,
    stable_model_id: 0x9cf57688a6e0,
    logical_type_name: 0x3eefc5baeba0,
    fields: 0xbfe5d697162d,
    publishable: 0x4e287f577353,
    provenance: 0x96d815328a42,
} }

model! { CanonicalModelField {
    name: 0x82a3537ff0db,
    ty: 0x4f9db7f8e506,
    nullable: 0xe31de1ad1430,
    alias: 0x1a0a6a36ca0a,
    description: 0xc9046f7a37ad,
    metadata: 0x45447b7afbd5,
} }

model! { CheckedApiMetadataPackage {
    schema_version: 0x8c08b3c1c990,
    package: 0xbc4a71180870,
    modules: 0xfbc6c1d4c3b6,
    public_namespaces: 0x750bd187cca7,
} }

model! { CheckedApiPackageIdentity {
    name: 0x82a3537ff0db,
    version: 0x5ca4f3850ccc,
} }

model! { CheckedApiPublicNamespace {
    path: 0xa0af9f865bf6,
    members: 0x17373ca1c763,
    child_modules: 0x7321eb885f34,
} }

model! { CheckedApiPublicNamespaceMember {
    name: 0x82a3537ff0db,
    source_path: 0x857dc6ebc7d2,
} }

model! { CheckedRegistryMetadataPackage {
    schema_version: 0x8c08b3c1c990,
    package: 0xbc4a71180870,
    modules: 0xfbc6c1d4c3b6,
} }

model! { CheckedRegistryPackageIdentity {
    name: 0x82a3537ff0db,
    version: 0x5ca4f3850ccc,
} }

model! { CheckedRegistryMetadataModule {
    module_path: 0x815194995bb8,
    registries: 0x06402afab88b,
    entries: 0x87d05cd08817,
} }

model! { CheckedRegistryDefinition {
    identity: 0x689f6a627384,
    binding: 0x80f70afeef3c,
    public: 0xefa1f375d761,
    key_type: 0x126806148c67,
    descriptor_type: 0x0622a174a6ed,
    subjects: 0xe223d8ec1e64,
    reexport_paths: 0x504aceeb2dbe,
} }

model! { CheckedRegistryEntry {
    registry_identity: 0x31aaaef55aa2,
    registry_public: 0x8b49408f1258,
    key: 0x2c70e12b7a06,
    descriptor: 0x194b520dc303,
    subject_kind: 0x134370f238ec,
    subject_identity: 0xf51fddc65b81,
    registration_anchor: 0x50554b8843bf,
    subject_anchor: 0x2a2ae6969351,
    provenance: 0x96d815328a42,
    reexport_paths: 0x504aceeb2dbe,
} default [owner_types] }

model! { CheckedRegistryReexport {
    path: 0xa0af9f865bf6,
    anchor: 0x79bfb0e2ba76,
} }

model! { CheckedRegistrySourceAnchor {
    id: 0xa56145270ce6,
    start: 0xa2f1bb14faae,
    end: 0xe6b7aeff05e2,
} }

model! { CheckedRegistryDictEntry {
    key: 0x2c70e12b7a06,
    value: 0xcd42404d52ad,
} }

model! { CheckedRegistryModelField {
    name: 0x82a3537ff0db,
    value: 0xcd42404d52ad,
} }

model! { ExecutableRepresentationExport {
    representation_version: 0x315bd213776f,
    content_digest: 0x054f8126d141,
    receiver_section: 0x0304372c687a,
} }

model! { ClassReceiverSectionExport {
    offset: 0xc1d60fe5815f,
    declaration_digest: 0x3ca7b74d1f63,
    receiver_digest: 0x8bc0f08e9cb4,
} }

model! { CompiledProviderMetadata {
    schema_version: 0x8c08b3c1c990,
    semantic_source_digest: 0xa00f1ac661ea,
    namespace_claims: 0x13b7860893f7,
    public_features: 0xd44add7d9959,
    active_features: 0x6a2e13d54075,
    provider_dependencies: 0x30fe91670ae8,
    fact_requirements: 0xf4236bb8d600,
    required_sdk_components: 0x64046a354f2b,
    operation_descriptors: 0xfeceeef36b84,
    capability_declarations: 0x0fdb50bb3a83,
    open_native_callables: 0x09c5324d4df8,
} }

model! { ProviderModuleClaim {
    module_path: 0x815194995bb8,
    required_features: 0xd2b62a171939,
} }

model! { ProviderFeatureMetadata {
    includes: 0x9472f22c1c33,
    optional_dependencies: 0x69440095c0f9,
    dependency_features: 0xa605ff1f8514,
    required_sdk_components: 0x64046a354f2b,
} }

model! { ProviderDependencyMetadata {
    kind: 0x0b27c158feb3,
    dependency_key: 0xed936e255c4b,
    provider_name: 0x63460ae84f27,
    provider_version: 0xed63604089bb,
    artifact_digest: 0x55d0fff0f496,
    relative_artifact_path: 0x13b6b95292e5,
    requested_features: 0xe112cd58f092,
    default_features: 0x89484d9a3e00,
    optional: 0xec91fdd9256c,
} }

model! { ProviderFactRequirement {
    kind: 0x0b27c158feb3,
    identity: 0x689f6a627384,
    required_features: 0xd2b62a171939,
} }

model! { ProviderOperationMetadata {
    operation: 0x9bf5a24e4aa7,
    required_capability: 0x55fb6d5218fe,
    runtime_requirements: 0x679751f43980,
} }

model! { CapabilityGrantDeclaration {
    identity: 0x689f6a627384,
    scope: 0x5f161c914988,
} }

model! { PackageInternalExports {
    schema_version: 0x8c08b3c1c990,
    source_defaults: 0x6ca96320f51d,
    member_partials: 0x6c622523b6dd,
    program_entries: 0xb24c0b2f6a38,
} }

model! { ProgramEntryExport {
    invalid_exit_status: 0xa530f0940112,
    module_path: 0x815194995bb8,
    identity: 0x689f6a627384,
    function: 0x78f9ac018e55,
} }

model! { SourceDefaultExport {
    callable: 0xc15849ab11dd,
    parameter: 0x6390361dfdff,
} }

model! { MemberPartialExport {
    owner: 0x4c1029697ee3,
    name: 0x82a3537ff0db,
    identity: 0x689f6a627384,
    target: 0x34a04005bcaf,
    presets: 0x4700153d9be6,
} }

sum! { CheckedRegistryValue {
    Int = 0x0b5f608070c6 (arg0: 0xcc1d0de5a773),
    Float = 0x1a693c00c40c (arg0: 0xcc1d0de5a773),
    Bool = 0x49f411f0a1a7 (arg0: 0xcc1d0de5a773),
    String = 0xb2ef230e7f4f (arg0: 0xcc1d0de5a773),
    Bytes = 0x4d8000301fcc (arg0: 0xcc1d0de5a773),
    None = 0xdc937b598926,
    Type = 0xbaaddf70fb5d (arg0: 0xcc1d0de5a773),
    Option = 0x45aaacba7ea1 (arg0: 0xcc1d0de5a773),
    List = 0x6f202f54a7b2 (arg0: 0xcc1d0de5a773),
    Dict = 0x9611d3d800fc (arg0: 0xcc1d0de5a773),
    ConstRef = 0x4f0411ebaad2 (arg0: 0xcc1d0de5a773),
    Newtype = 0x2e7e824e5950 { name: 0x82a3537ff0db, value: 0xcd42404d52ad },
    Model = 0x5e2c614c23f0 { name: 0x82a3537ff0db, fields: 0xbfe5d697162d },
} }

sum! { CheckedRegistrySubjectKind {
    Function = 0xc803710302d5,
    Method = 0x52a0f9b65b27,
    CompilationUnit = 0x49d5e36a6f6a,
    Package = 0x59de121db1b8,
} }

sum! { CheckedRegistryProvenance {
    CheckedDeclaration = 0x73087023cef6,
    CheckedCompilationUnitEntry = 0xd49b4d944ba9,
    CheckedPackageEntry = 0xa72966a41fe6,
} }

sum! { ProviderDependencyKind {
    PublicPackage = 0x7351ed43793a,
    PrivateImplementation = 0x437f9d5a4c28,
} }

sum! { ProviderFactKind {
    Module = 0xf148224ae44f,
    Export = 0x3664895579f0,
    ProviderDependency = 0x252683350ede,
    ComponentRequirement = 0xd77eb50ede15,
    SoftSyntax = 0x5c60247434e7,
    RegistryEntry = 0xad6d871c9854,
    Documentation = 0xc205924de0fe,
    ImplementationFacet = 0xdbc7f392c21c,
} }

sum! { ScopeValueKind {
    Text = 0x71988c4d8e08,
    Integer = 0x2876814bd73a,
    Boolean = 0xa066ff921096,
    PhysicalPath = 0x16ce3acc73a4,
} }
