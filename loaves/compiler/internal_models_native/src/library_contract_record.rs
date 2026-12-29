//! The typed contract and package-internal facts published by one Loaf.

use std::sync::LazyLock;

use internal_models_bindings::Description;

use crate::crumb_rows::{ModelField, model_description};
use crate::library_typed_row::{TypedArchiveRow, TypedLibraryProjection};
use crate::namespace_rows::NamespaceAtom;
use crate::plan_wire_rows::{enum_schema, variant_schema};

static ARCHIVE: LazyLock<Result<TypedArchiveRow, String>> =
    LazyLock::new(|| TypedArchiveRow::prepare(b"libcon\0", b"contra", "compiler.library.contract/1", "contract"));
static PROJECTED_MODULES: LazyLock<Result<TypedLibraryProjection, String>> =
    LazyLock::new(|| contract_projection(true));
static WHOLE_API: LazyLock<Result<TypedLibraryProjection, String>> = LazyLock::new(|| contract_projection(false));
static API_MODULES: [LazyLock<Result<TypedLibraryProjection, String>>; 2] = [
    LazyLock::new(|| module_projection(false)),
    LazyLock::new(|| module_projection(true)),
];

/// Bind each checked module to its declared current profile without changing ordinary package dictionaries.
fn module_projection(properties: bool) -> Result<TypedLibraryProjection, String> {
    let schemas = crate::namespace_schema::library_signature_descriptions(properties);
    TypedLibraryProjection::prepare(API_MODULE_ROOT, &schemas, "Loaf contract API module")
}

/// The same checked entry fields cross both a package manifest and its namespace publication capsule. Sharing
/// this boundary keeps literal-status evidence present in both dictionaries while their root selectors stay distinct.
pub(crate) fn program_entry_fields() -> [ModelField; 4] {
    [
        ModelField::new(b"\xa5\x30\xf0\x94\x01\x12", "invalid_exit_status", "option<i64>"),
        ModelField::new(b"\x81\x51\x94\x99\x5b\xb8", "module_path", "list<string>"),
        ModelField::new(b"\x68\x9f\x6a\x62\x73\x84", "identity", "record@f1bb070a87e5"),
        ModelField::new(b"\x78\xf9\xac\x01\x8e\x55", "function", "record@e1b4063da2e5"),
    ]
}

/// Prepare the exact package dictionary for its selected checked-API representation.
fn contract_projection(projected_modules: bool) -> Result<TypedLibraryProjection, String> {
    let mut schemas = crate::namespace_schema::library_signature_descriptions(false);
    schemas.extend(crate::library_install_record::identity_graph_descriptions());
    schemas.extend(descriptions(projected_modules));
    TypedLibraryProjection::prepare(ROOT, &schemas, "Loaf contract metadata")
}

/// The one authored contract model selected by the library directory.
pub fn schema() -> Result<(&'static [u8], &'static [u8]), String> {
    Ok(ARCHIVE.as_ref().map_err(Clone::clone)?.schema())
}

/// Write the contract once, with each checked API module under its own bounded typed projection.
pub fn encode(mut value: NamespaceAtom) -> Result<Vec<u8>, String> {
    for module in api_modules(&mut value)? {
        let properties = crate::property_signature_projection::module_extended(module);
        crate::property_signature_projection::module_fields(module, properties, false)?;
        let fields = API_MODULES[usize::from(properties)]
            .as_ref()
            .map_err(Clone::clone)?
            .encode_checked(module)
            .map_err(|why| format!("Loaf contract API module: {why}"))?;
        let body = if properties {
            let mut body = PROPERTY_MODULE.to_vec();
            body.extend(fields);
            body
        } else {
            fields
        };
        *module = NamespaceAtom::Binary(body);
    }
    let fields = PROJECTED_MODULES
        .as_ref()
        .map_err(Clone::clone)?
        .encode_checked(&value)
        .map_err(|why| format!("Loaf contract fields: {why}"))?;
    let mut body = MODULE_FRAMES.to_vec();
    body.extend(fields);
    ARCHIVE.as_ref().map_err(Clone::clone)?.encode(body)
}

/// Restore a selected typed contract. Predecessor contracts retain their original admission route.
pub fn decode(bytes: &[u8]) -> Result<Option<NamespaceAtom>, String> {
    ARCHIVE
        .as_ref()
        .map_err(Clone::clone)?
        .decode(bytes)?
        .map(|body| {
            let (projection, body, projected) = select_projection(&body)?;
            let mut value = projection.decode(body)?;
            if projected {
                for module in api_modules(&mut value)? {
                    let NamespaceAtom::Binary(body) = std::mem::replace(module, NamespaceAtom::Missing) else {
                        return Err("Loaf contract API module is not a typed frame".into());
                    };
                    let (properties, body) = match body.strip_prefix(PROPERTY_MODULE) {
                        Some(body) => (true, body),
                        None => (false, body.as_slice()),
                    };
                    *module = API_MODULES[usize::from(properties)]
                        .as_ref()
                        .map_err(Clone::clone)?
                        .decode(body)?;
                    crate::property_signature_projection::module_fields(module, properties, true)?;
                }
            } else {
                for module in api_modules(&mut value)? {
                    crate::property_signature_projection::module_fields(module, false, true)?;
                }
            }
            Ok(value)
        })
        .transpose()
}

/// Open only the selected typed registry field, including its explicit absence.
pub fn registry(bytes: &[u8]) -> Result<Option<NamespaceAtom>, String> {
    ARCHIVE
        .as_ref()
        .map_err(Clone::clone)?
        .decode(bytes)?
        .map(|body| {
            let (projection, body, _) = select_projection(&body)?;
            projection.select(body, REGISTRY)
        })
        .transpose()
}

const ROOT: &[u8] = b"\x41\xce\x6e\x8c\x8d\xe6\x00";
const REGISTRY: &[u8] = b"\x87\x24\x91\xa3\x0d\x60";
const MODULE_FRAMES: &[u8] = b"LOAFAPI\x02";
const PROPERTY_MODULE: &[u8] = b"LOAFPROP\x01";
const API_MODULE_ROOT: &[u8] = b"\x3b\xa3\x24\x83\x9c\x88\x00";
const API: u64 = 0x14c2529eb449;
const MODULES: u64 = 0xfbc6c1d4c3b6;

/// Fence the whole-API predecessor from the new compact checked module frames without a second file read.
fn select_projection(body: &[u8]) -> Result<(&'static TypedLibraryProjection, &[u8], bool), String> {
    if let Some(body) = body.strip_prefix(MODULE_FRAMES) {
        Ok((PROJECTED_MODULES.as_ref().map_err(Clone::clone)?, body, true))
    } else {
        Ok((WHOLE_API.as_ref().map_err(Clone::clone)?, body, false))
    }
}

/// Borrow the already selected module inventory without visiting the other contract fields.
fn api_modules(value: &mut NamespaceAtom) -> Result<&mut [NamespaceAtom], String> {
    let NamespaceAtom::Fields(fields) = value else {
        return Err("Loaf contract value is not a record".into());
    };
    let api = fields
        .iter_mut()
        .find(|field| field.identity == API)
        .ok_or("Loaf contract has no API field")?;
    let package = match &mut api.value {
        NamespaceAtom::Missing => return Ok(&mut []),
        NamespaceAtom::Present(values) => values.as_mut_slice(),
        _ => return Err("Loaf contract has an invalid API option".into()),
    };
    let [NamespaceAtom::Fields(package)] = package else {
        return Err("Loaf contract has an invalid checked API package".into());
    };
    let modules = package
        .iter_mut()
        .find(|field| field.identity == MODULES)
        .ok_or("checked API package has no modules field")?;
    match &mut modules.value {
        NamespaceAtom::Items(items) => Ok(items),
        _ => Err("checked API package has an invalid module inventory".into()),
    }
}

/// Close the published contract model over its checked API, identities, registry, and package-only values.
fn descriptions(projected_modules: bool) -> Vec<Description> {
    contract_descriptions()
        .into_iter()
        .chain(api_descriptions(projected_modules))
        .chain(registry_descriptions())
        .chain(executable_provider_descriptions())
        .chain(provider_descriptions())
        .chain(internal_export_descriptions())
        .chain(registry_value_descriptions())
        .chain(kind_descriptions())
        .collect()
}

/// The published contract, package identity and canonical model vocabulary.
fn contract_descriptions() -> [Description; 6] {
    [
        model_description(
            ROOT,
            "library_contract.PublishedContract",
            &[
                ModelField::new(
                    b"\x2b\xb5\x38\xa5\xe9\x85",
                    "stored_callable_witnesses",
                    "list<record@0975f0725f3c>",
                ),
                ModelField::new(
                    b"\x3b\x90\x57\x9d\x7b\xd0",
                    "record_package",
                    "option<record@00b9fb52f5b8>",
                ),
                ModelField::new(b"\x8e\xdc\xc2\x6c\x0f\x6c", "models", "record@599d7e48c9e3"),
                ModelField::new(b"\x14\xc2\x52\x9e\xb4\x49", "api", "option<record@4f295009d93d>"),
                ModelField::new(
                    b"\x50\x57\x3c\x7e\xeb\x8a",
                    "caller_default_docs",
                    "map<string,list<string>>",
                ),
                ModelField::new(b"\x87\x24\x91\xa3\x0d\x60", "registry", "option<record@dc24ffb54901>"),
                ModelField::new(b"\x85\x6a\xfa\xb6\xa1\x53", "identity_graph", "record@b5d583804947"),
                ModelField::new(
                    b"\x10\x7a\x27\xf4\x8b\xf7",
                    "executable_representation",
                    "option<record@83ca49d33f9d>",
                ),
                ModelField::new(b"\x17\x38\xf2\xd4\x63\x25", "install_record_digest", "option<string>"),
                ModelField::new(
                    b"\x35\x2e\x2a\x4c\x7d\x0d",
                    "native_unions",
                    "list<record@5aab40c5d837>",
                ),
                ModelField::new(b"\x5c\x4c\x19\x64\x34\x0a", "provider", "record@8fae78216677"),
                ModelField::new(
                    b"\xbf\xbc\xfc\x7d\x5a\xcf",
                    "package_internal",
                    "option<record@384086d79df5>",
                ),
            ],
        ),
        model_description(
            b"\x09\x75\xf0\x72\x5f\x3c\x00",
            "library_contract.StoredCallableWitnessExport",
            &[
                ModelField::new(b"\x1d\xa8\x05\xf3\xd0\x3b", "mutable", "boolean"),
                ModelField::new(b"\x65\x58\x83\x83\x31\xb7", "slot", "record@f1bb070a87e5"),
                ModelField::new(b"\x61\xde\x55\xba\x33\x88", "caller", "record@f1bb070a87e5"),
                ModelField::new(b"\x37\xa0\x02\x5a\xa1\xf2", "span", "record@74a6fa8e9339"),
            ],
        ),
        model_description(
            b"\x00\xb9\xfb\x52\xf5\xb8\x00",
            "library_contract.RecordPackageIdentity",
            &[
                ModelField::new(b"\x81\xb7\x02\x76\x70\xfb", "registry_id", "string"),
                ModelField::new(b"\x72\xa9\x7b\x1c\x23\x36", "scoped_name", "string"),
            ],
        ),
        model_description(
            b"\x59\x9d\x7e\x48\xc9\xe3\x00",
            "library_contract.ContractMetadataPackage",
            &[
                ModelField::new(b"\x8c\x08\xb3\xc1\xc9\x90", "schema_version", "u32"),
                ModelField::new(
                    b"\x35\xfb\x14\xb7\x40\x82",
                    "model_bundles",
                    "list<record@43aadc7cb460>",
                ),
            ],
        ),
        model_description(
            b"\x43\xaa\xdc\x7c\xb4\x60\x00",
            "library_contract.CanonicalModelBundle",
            &[
                ModelField::new(b"\x8c\x08\xb3\xc1\xc9\x90", "schema_version", "u32"),
                ModelField::new(b"\x9c\xf5\x76\x88\xa6\xe0", "stable_model_id", "option<string>"),
                ModelField::new(b"\x3e\xef\xc5\xba\xeb\xa0", "logical_type_name", "string"),
                ModelField::new(b"\xbf\xe5\xd6\x97\x16\x2d", "fields", "list<record@0e9c71038431>"),
                ModelField::new(b"\x4e\x28\x7f\x57\x73\x53", "publishable", "boolean"),
                ModelField::new(b"\x96\xd8\x15\x32\x8a\x42", "provenance", "map<string,string>"),
            ],
        ),
        model_description(
            b"\x0e\x9c\x71\x03\x84\x31\x00",
            "library_contract.CanonicalModelField",
            &[
                ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "string"),
                ModelField::new(b"\x4f\x9d\xb7\xf8\xe5\x06", "ty", "string"),
                ModelField::new(b"\xe3\x1d\xe1\xad\x14\x30", "nullable", "boolean"),
                ModelField::new(b"\x1a\x0a\x6a\x36\xca\x0a", "alias", "option<string>"),
                ModelField::new(b"\xc9\x04\x6f\x7a\x37\xad", "description", "option<string>"),
                ModelField::new(b"\x45\x44\x7b\x7a\xfb\xd5", "metadata", "map<string,string>"),
            ],
        ),
    ]
}

/// The checked API package and its public namespaces.
fn api_descriptions(projected_modules: bool) -> [Description; 4] {
    [
        model_description(
            b"\x4f\x29\x50\x09\xd9\x3d\x00",
            "library_contract.CheckedApiMetadataPackage",
            &[
                ModelField::new(b"\x8c\x08\xb3\xc1\xc9\x90", "schema_version", "u32"),
                ModelField::new(b"\xbc\x4a\x71\x18\x08\x70", "package", "option<record@6de7ead595f4>"),
                ModelField::new(
                    b"\xfb\xc6\xc1\xd4\xc3\xb6",
                    "modules",
                    if projected_modules {
                        "list<binary>"
                    } else {
                        "list<record@3ba324839c88>"
                    },
                ),
                ModelField::new(
                    b"\x75\x0b\xd1\x87\xcc\xa7",
                    "public_namespaces",
                    "list<record@f0fe81c69eab>",
                ),
            ],
        ),
        model_description(
            b"\x6d\xe7\xea\xd5\x95\xf4\x00",
            "library_contract.CheckedApiPackageIdentity",
            &[
                ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "string"),
                ModelField::new(b"\x5c\xa4\xf3\x85\x0c\xcc", "version", "option<string>"),
            ],
        ),
        model_description(
            b"\xf0\xfe\x81\xc6\x9e\xab\x00",
            "library_contract.CheckedApiPublicNamespace",
            &[
                ModelField::new(b"\xa0\xaf\x9f\x86\x5b\xf6", "path", "list<string>"),
                ModelField::new(b"\x17\x37\x3c\xa1\xc7\x63", "members", "list<record@77fa641b870c>"),
                ModelField::new(b"\x73\x21\xeb\x88\x5f\x34", "child_modules", "list<string>"),
            ],
        ),
        model_description(
            b"\x77\xfa\x64\x1b\x87\x0c\x00",
            "library_contract.CheckedApiPublicNamespaceMember",
            &[
                ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "string"),
                ModelField::new(b"\x85\x7d\xc6\xeb\xc7\xd2", "source_path", "list<string>"),
            ],
        ),
    ]
}

/// The checked registry package, entries and their source anchors.
fn registry_descriptions() -> [Description; 9] {
    [
        model_description(
            b"\xdc\x24\xff\xb5\x49\x01\x00",
            "library_contract.CheckedRegistryMetadataPackage",
            &[
                ModelField::new(b"\x8c\x08\xb3\xc1\xc9\x90", "schema_version", "u32"),
                ModelField::new(b"\xbc\x4a\x71\x18\x08\x70", "package", "option<record@85a32dbe13ff>"),
                ModelField::new(b"\xfb\xc6\xc1\xd4\xc3\xb6", "modules", "list<record@47fbbfc77b06>"),
            ],
        ),
        model_description(
            b"\x85\xa3\x2d\xbe\x13\xff\x00",
            "library_contract.CheckedRegistryPackageIdentity",
            &[
                ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "string"),
                ModelField::new(b"\x5c\xa4\xf3\x85\x0c\xcc", "version", "option<string>"),
            ],
        ),
        model_description(
            b"\x47\xfb\xbf\xc7\x7b\x06\x00",
            "library_contract.CheckedRegistryMetadataModule",
            &[
                ModelField::new(b"\x81\x51\x94\x99\x5b\xb8", "module_path", "list<string>"),
                ModelField::new(b"\x06\x40\x2a\xfa\xb8\x8b", "registries", "list<record@b0a2e414942e>"),
                ModelField::new(b"\x87\xd0\x5c\xd0\x88\x17", "entries", "list<record@bcaed8eced33>"),
            ],
        ),
        model_description(
            b"\xb0\xa2\xe4\x14\x94\x2e\x00",
            "library_contract.CheckedRegistryDefinition",
            &[
                ModelField::new(b"\x68\x9f\x6a\x62\x73\x84", "identity", "string"),
                ModelField::new(b"\x80\xf7\x0a\xfe\xef\x3c", "binding", "string"),
                ModelField::new(b"\xef\xa1\xf3\x75\xd7\x61", "public", "boolean"),
                ModelField::new(b"\x12\x68\x06\x14\x8c\x67", "key_type", "string"),
                ModelField::new(b"\x06\x22\xa1\x74\xa6\xed", "descriptor_type", "string"),
                ModelField::new(b"\xe2\x23\xd8\xec\x1e\x64", "subjects", "list<enum@29cddf709fdc>"),
                ModelField::new(
                    b"\x50\x4a\xce\xeb\x2d\xbe",
                    "reexport_paths",
                    "list<record@07fc0c323eb1>",
                ),
            ],
        ),
        model_description(
            b"\xbc\xae\xd8\xec\xed\x33\x00",
            "library_contract.CheckedRegistryEntry",
            &[
                ModelField::new(b"\x31\xaa\xae\xf5\x5a\xa2", "registry_identity", "string"),
                ModelField::new(b"\x8b\x49\x40\x8f\x12\x58", "registry_public", "boolean"),
                ModelField::new(b"\x2c\x70\xe1\x2b\x7a\x06", "key", "enum@c678d9511ac3"),
                ModelField::new(b"\x19\x4b\x52\x0d\xc3\x03", "descriptor", "enum@c678d9511ac3"),
                ModelField::new(b"\x13\x43\x70\xf2\x38\xec", "subject_kind", "enum@29cddf709fdc"),
                ModelField::new(b"\xf5\x1f\xdd\xc6\x5b\x81", "subject_identity", "string"),
                ModelField::new(
                    b"\x50\x55\x4b\x88\x43\xbf",
                    "registration_anchor",
                    "record@c186e98c51c0",
                ),
                ModelField::new(b"\x2a\x2a\xe6\x96\x93\x51", "subject_anchor", "record@c186e98c51c0"),
                ModelField::new(b"\x96\xd8\x15\x32\x8a\x42", "provenance", "enum@ec091f5fe13a"),
                ModelField::new(
                    b"\x50\x4a\xce\xeb\x2d\xbe",
                    "reexport_paths",
                    "list<record@07fc0c323eb1>",
                ),
            ],
        ),
        model_description(
            b"\x07\xfc\x0c\x32\x3e\xb1\x00",
            "library_contract.CheckedRegistryReexport",
            &[
                ModelField::new(b"\xa0\xaf\x9f\x86\x5b\xf6", "path", "list<string>"),
                ModelField::new(b"\x79\xbf\xb0\xe2\xba\x76", "anchor", "record@c186e98c51c0"),
            ],
        ),
        model_description(
            b"\xc1\x86\xe9\x8c\x51\xc0\x00",
            "library_contract.CheckedRegistrySourceAnchor",
            &[
                ModelField::new(b"\xa5\x61\x45\x27\x0c\xe6", "id", "string"),
                ModelField::non_canonical(b"\xa2\xf1\xbb\x14\xfa\xae", "start", "u64"),
                ModelField::non_canonical(b"\xe6\xb7\xae\xff\x05\xe2", "end", "u64"),
            ],
        ),
        model_description(
            b"\xe2\xd6\xee\x15\xb3\x1e\x00",
            "library_contract.CheckedRegistryDictEntry",
            &[
                ModelField::new(b"\x2c\x70\xe1\x2b\x7a\x06", "key", "enum@c678d9511ac3"),
                ModelField::new(b"\xcd\x42\x40\x4d\x52\xad", "value", "enum@c678d9511ac3"),
            ],
        ),
        model_description(
            b"\xcb\x06\x03\x0c\x13\x97\x00",
            "library_contract.CheckedRegistryModelField",
            &[
                ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "string"),
                ModelField::new(b"\xcd\x42\x40\x4d\x52\xad", "value", "enum@c678d9511ac3"),
            ],
        ),
    ]
}

/// The executable representation and compiled provider identity.
fn executable_provider_descriptions() -> [Description; 3] {
    [
        model_description(
            b"\x83\xca\x49\xd3\x3f\x9d\x00",
            "library_contract.ExecutableRepresentationExport",
            &[
                ModelField::new(b"\x31\x5b\xd2\x13\x77\x6f", "representation_version", "u32"),
                ModelField::new(b"\x05\x4f\x81\x26\xd1\x41", "content_digest", "string"),
                ModelField::new(
                    b"\x03\x04\x37\x2c\x68\x7a",
                    "receiver_section",
                    "option<record@c85b3af6e87f>",
                ),
            ],
        ),
        model_description(
            b"\xc8\x5b\x3a\xf6\xe8\x7f\x00",
            "library_contract.ClassReceiverSectionExport",
            &[
                ModelField::new(b"\xc1\xd6\x0f\xe5\x81\x5f", "offset", "u64"),
                ModelField::new(b"\x3c\xa7\xb7\x4d\x1f\x63", "declaration_digest", "string"),
                ModelField::new(b"\x8b\xc0\xf0\x8e\x9c\xb4", "receiver_digest", "string"),
            ],
        ),
        model_description(
            b"\x8f\xae\x78\x21\x66\x77\x00",
            "library_contract.CompiledProviderMetadata",
            &[
                ModelField::new(b"\x8c\x08\xb3\xc1\xc9\x90", "schema_version", "u32"),
                ModelField::new(b"\xa0\x0f\x1a\xc6\x61\xea", "semantic_source_digest", "option<string>"),
                ModelField::new(
                    b"\x13\xb7\x86\x08\x93\xf7",
                    "namespace_claims",
                    "list<record@c17f79d2b4e0>",
                ),
                ModelField::new(
                    b"\xd4\x4a\xdd\x7d\x99\x59",
                    "public_features",
                    "map<string,record@98372f230b84>",
                ),
                ModelField::new(b"\x6a\x2e\x13\xd5\x40\x75", "active_features", "list<string>"),
                ModelField::new(
                    b"\x30\xfe\x91\x67\x0a\xe8",
                    "provider_dependencies",
                    "list<record@01bf2eaabc68>",
                ),
                ModelField::new(
                    b"\xf4\x23\x6b\xb8\xd6\x00",
                    "fact_requirements",
                    "list<record@0887c8812f87>",
                ),
                ModelField::new(b"\x64\x04\x6a\x35\x4f\x2b", "required_sdk_components", "list<string>"),
                ModelField::new(
                    b"\xfe\xce\xee\xf3\x6b\x84",
                    "operation_descriptors",
                    "list<record@8eea06e0237d>",
                ),
                ModelField::new(
                    b"\x0f\xdb\x50\xbb\x3a\x83",
                    "capability_declarations",
                    "list<record@359bbf63ec74>",
                ),
                ModelField::new(
                    b"\x09\xc5\x32\x4d\x4d\xf8",
                    "open_native_callables",
                    "map<string,string>",
                ),
            ],
        ),
    ]
}

/// The provider's checked modules, features, dependencies, operations and grants.
fn provider_descriptions() -> [Description; 6] {
    [
        model_description(
            b"\xc1\x7f\x79\xd2\xb4\xe0\x00",
            "library_contract.ProviderModuleClaim",
            &[
                ModelField::new(b"\x81\x51\x94\x99\x5b\xb8", "module_path", "list<string>"),
                ModelField::new(b"\xd2\xb6\x2a\x17\x19\x39", "required_features", "list<string>"),
            ],
        ),
        model_description(
            b"\x98\x37\x2f\x23\x0b\x84\x00",
            "library_contract.ProviderFeatureMetadata",
            &[
                ModelField::new(b"\x94\x72\xf2\x2c\x1c\x33", "includes", "list<string>"),
                ModelField::new(b"\x69\x44\x00\x95\xc0\xf9", "optional_dependencies", "list<string>"),
                ModelField::new(
                    b"\xa6\x05\xff\x1f\x85\x14",
                    "dependency_features",
                    "map<string,list<string>>",
                ),
                ModelField::new(b"\x64\x04\x6a\x35\x4f\x2b", "required_sdk_components", "list<string>"),
            ],
        ),
        model_description(
            b"\x01\xbf\x2e\xaa\xbc\x68\x00",
            "library_contract.ProviderDependencyMetadata",
            &[
                ModelField::new(b"\x0b\x27\xc1\x58\xfe\xb3", "kind", "enum@17208db63222"),
                ModelField::new(b"\xed\x93\x6e\x25\x5c\x4b", "dependency_key", "string"),
                ModelField::new(b"\x63\x46\x0a\xe8\x4f\x27", "provider_name", "string"),
                ModelField::new(b"\xed\x63\x60\x40\x89\xbb", "provider_version", "string"),
                ModelField::new(b"\x55\xd0\xff\xf0\xf4\x96", "artifact_digest", "string"),
                ModelField::new(b"\x13\xb6\xb9\x52\x92\xe5", "relative_artifact_path", "string"),
                ModelField::new(b"\xe1\x12\xcd\x58\xf0\x92", "requested_features", "list<string>"),
                ModelField::new(b"\x89\x48\x4d\x9a\x3e\x00", "default_features", "boolean"),
                ModelField::new(b"\xec\x91\xfd\xd9\x25\x6c", "optional", "boolean"),
            ],
        ),
        model_description(
            b"\x08\x87\xc8\x81\x2f\x87\x00",
            "library_contract.ProviderFactRequirement",
            &[
                ModelField::new(b"\x0b\x27\xc1\x58\xfe\xb3", "kind", "enum@eae1f5a48282"),
                ModelField::new(b"\x68\x9f\x6a\x62\x73\x84", "identity", "string"),
                ModelField::new(b"\xd2\xb6\x2a\x17\x19\x39", "required_features", "list<string>"),
            ],
        ),
        model_description(
            b"\x8e\xea\x06\xe0\x23\x7d\x00",
            "library_contract.ProviderOperationMetadata",
            &[
                ModelField::new(b"\x9b\xf5\xa2\x4e\x4a\xa7", "operation", "record@28cdd429f7ec"),
                ModelField::new(
                    b"\x55\xfb\x6d\x52\x18\xfe",
                    "required_capability",
                    "record@28cdd429f7ec",
                ),
                ModelField::new(
                    b"\x67\x97\x51\xf4\x39\x80",
                    "runtime_requirements",
                    "list<enum@f7e32fb1e984>",
                ),
            ],
        ),
        model_description(
            b"\x35\x9b\xbf\x63\xec\x74\x00",
            "library_contract.CapabilityGrantDeclaration",
            &[
                ModelField::new(b"\x68\x9f\x6a\x62\x73\x84", "identity", "record@28cdd429f7ec"),
                ModelField::new(b"\x5f\x16\x1c\x91\x49\x88", "scope", "map<string,enum@ec0e384f5d41>"),
            ],
        ),
    ]
}

/// Checked package-only exports and their declaration-owned defaults.
fn internal_export_descriptions() -> [Description; 4] {
    [
        model_description(
            b"\x38\x40\x86\xd7\x9d\xf5\x00",
            "library_contract.PackageInternalExports",
            &[
                ModelField::new(b"\x8c\x08\xb3\xc1\xc9\x90", "schema_version", "u32"),
                ModelField::new(
                    b"\x6c\xa9\x63\x20\xf5\x1d",
                    "source_defaults",
                    "list<record@c4f10ff054f9>",
                ),
                ModelField::new(
                    b"\x6c\x62\x25\x23\xb6\xdd",
                    "member_partials",
                    "list<record@d78225b96ee6>",
                ),
                ModelField::new(
                    b"\xb2\x4c\x0b\x2f\x6a\x38",
                    "program_entries",
                    "list<record@c2c324d39287>",
                ),
            ],
        ),
        model_description(
            b"\xc2\xc3\x24\xd3\x92\x87\x00",
            "library_contract.ProgramEntryExport",
            &program_entry_fields(),
        ),
        model_description(
            b"\xc4\xf1\x0f\xf0\x54\xf9\x00",
            "library_contract.SourceDefaultExport",
            &[
                ModelField::new(b"\xc1\x58\x49\xab\x11\xdd", "callable", "record@f1bb070a87e5"),
                ModelField::new(b"\x63\x90\x36\x1d\xfd\xff", "parameter", "u32"),
            ],
        ),
        model_description(
            b"\xd7\x82\x25\xb9\x6e\xe6\x00",
            "library_contract.MemberPartialExport",
            &[
                ModelField::new(b"\x4c\x10\x29\x69\x7e\xe3", "owner", "record@f1bb070a87e5"),
                ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "string"),
                ModelField::new(b"\x68\x9f\x6a\x62\x73\x84", "identity", "option<record@f1bb070a87e5>"),
                ModelField::new(b"\x34\xa0\x40\x05\xbc\xaf", "target", "string"),
                ModelField::new(b"\x47\x00\x15\x3d\x9b\xe6", "presets", "list<u32>"),
            ],
        ),
    ]
}

/// The stored alternatives for a checked registry value.
fn registry_value_descriptions() -> [Description; 1] {
    [enum_schema(
        b"\xc6\x78\xd9\x51\x1a\xc3\x00",
        "library_contract.CheckedRegistryValue",
        vec![
            variant_schema(
                b"\x0b\x5f\x60\x80\x70\xc6",
                "Int",
                &[ModelField::new(b"\xcc\x1d\x0d\xe5\xa7\x73", "arg0", "i64")],
            ),
            variant_schema(
                b"\x1a\x69\x3c\x00\xc4\x0c",
                "Float",
                &[ModelField::new(b"\xcc\x1d\x0d\xe5\xa7\x73", "arg0", "string")],
            ),
            variant_schema(
                b"\x49\xf4\x11\xf0\xa1\xa7",
                "Bool",
                &[ModelField::new(b"\xcc\x1d\x0d\xe5\xa7\x73", "arg0", "boolean")],
            ),
            variant_schema(
                b"\xb2\xef\x23\x0e\x7f\x4f",
                "String",
                &[ModelField::new(b"\xcc\x1d\x0d\xe5\xa7\x73", "arg0", "string")],
            ),
            variant_schema(
                b"\x4d\x80\x00\x30\x1f\xcc",
                "Bytes",
                &[ModelField::new(b"\xcc\x1d\x0d\xe5\xa7\x73", "arg0", "binary")],
            ),
            variant_schema(b"\xdc\x93\x7b\x59\x89\x26", "None", &[]),
            variant_schema(
                b"\xba\xad\xdf\x70\xfb\x5d",
                "Type",
                &[ModelField::new(b"\xcc\x1d\x0d\xe5\xa7\x73", "arg0", "string")],
            ),
            variant_schema(
                b"\x45\xaa\xac\xba\x7e\xa1",
                "Option",
                &[ModelField::new(
                    b"\xcc\x1d\x0d\xe5\xa7\x73",
                    "arg0",
                    "enum@c678d9511ac3",
                )],
            ),
            variant_schema(
                b"\x6f\x20\x2f\x54\xa7\xb2",
                "List",
                &[ModelField::new(
                    b"\xcc\x1d\x0d\xe5\xa7\x73",
                    "arg0",
                    "list<enum@c678d9511ac3>",
                )],
            ),
            variant_schema(
                b"\x96\x11\xd3\xd8\x00\xfc",
                "Dict",
                &[ModelField::new(
                    b"\xcc\x1d\x0d\xe5\xa7\x73",
                    "arg0",
                    "list<record@e2d6ee15b31e>",
                )],
            ),
            variant_schema(
                b"\x4f\x04\x11\xeb\xaa\xd2",
                "ConstRef",
                &[ModelField::new(b"\xcc\x1d\x0d\xe5\xa7\x73", "arg0", "list<string>")],
            ),
            variant_schema(
                b"\x2e\x7e\x82\x4e\x59\x50",
                "Newtype",
                &[
                    ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "string"),
                    ModelField::new(b"\xcd\x42\x40\x4d\x52\xad", "value", "enum@c678d9511ac3"),
                ],
            ),
            variant_schema(
                b"\x5e\x2c\x61\x4c\x23\xf0",
                "Model",
                &[
                    ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "string"),
                    ModelField::new(b"\xbf\xe5\xd6\x97\x16\x2d", "fields", "list<record@cb06030c1397>"),
                ],
            ),
        ],
    )]
}

/// The registry, provider and runtime vocabulary alternatives.
fn kind_descriptions() -> [Description; 6] {
    [
        enum_schema(
            b"\x29\xcd\xdf\x70\x9f\xdc\x00",
            "library_contract.CheckedRegistrySubjectKind",
            vec![
                variant_schema(b"\xc8\x03\x71\x03\x02\xd5", "Function", &[]),
                variant_schema(b"\x52\xa0\xf9\xb6\x5b\x27", "Method", &[]),
                variant_schema(b"\x49\xd5\xe3\x6a\x6f\x6a", "CompilationUnit", &[]),
                variant_schema(b"\x59\xde\x12\x1d\xb1\xb8", "Package", &[]),
            ],
        ),
        enum_schema(
            b"\xec\x09\x1f\x5f\xe1\x3a\x00",
            "library_contract.CheckedRegistryProvenance",
            vec![
                variant_schema(b"\x73\x08\x70\x23\xce\xf6", "CheckedDeclaration", &[]),
                variant_schema(b"\xd4\x9b\x4d\x94\x4b\xa9", "CheckedCompilationUnitEntry", &[]),
                variant_schema(b"\xa7\x29\x66\xa4\x1f\xe6", "CheckedPackageEntry", &[]),
            ],
        ),
        enum_schema(
            b"\x17\x20\x8d\xb6\x32\x22\x00",
            "library_contract.ProviderDependencyKind",
            vec![
                variant_schema(b"\x73\x51\xed\x43\x79\x3a", "PublicPackage", &[]),
                variant_schema(b"\x43\x7f\x9d\x5a\x4c\x28", "PrivateImplementation", &[]),
            ],
        ),
        enum_schema(
            b"\xea\xe1\xf5\xa4\x82\x82\x00",
            "library_contract.ProviderFactKind",
            vec![
                variant_schema(b"\xf1\x48\x22\x4a\xe4\x4f", "Module", &[]),
                variant_schema(b"\x36\x64\x89\x55\x79\xf0", "Export", &[]),
                variant_schema(b"\x25\x26\x83\x35\x0e\xde", "ProviderDependency", &[]),
                variant_schema(b"\xd7\x7e\xb5\x0e\xde\x15", "ComponentRequirement", &[]),
                variant_schema(b"\x5c\x60\x24\x74\x34\xe7", "SoftSyntax", &[]),
                variant_schema(b"\xad\x6d\x87\x1c\x98\x54", "RegistryEntry", &[]),
                variant_schema(b"\xc2\x05\x92\x4d\xe0\xfe", "Documentation", &[]),
                variant_schema(b"\xdb\xc7\xf3\x92\xc2\x1c", "ImplementationFacet", &[]),
            ],
        ),
        enum_schema(
            b"\xec\x0e\x38\x4f\x5d\x41\x00",
            "library_contract.ScopeValueKind",
            vec![
                variant_schema(b"\x71\x98\x8c\x4d\x8e\x08", "Text", &[]),
                variant_schema(b"\x28\x76\x81\x4b\xd7\x3a", "Integer", &[]),
                variant_schema(b"\xa0\x66\xff\x92\x10\x96", "Boolean", &[]),
                variant_schema(b"\x16\xce\x3a\xcc\x73\xa4", "PhysicalPath", &[]),
            ],
        ),
        enum_schema(
            b"\xf7\xe3\x2f\xb1\xe9\x84\x00",
            "library_contract.AbiV0RuntimeRequirement",
            vec![
                variant_schema(
                    b"\x0f\x63\xea\x09\xb0\xe0",
                    "RuntimeHelper",
                    &[ModelField::new(b"\xcc\x1d\x0d\xe5\xa7\x73", "arg0", "string")],
                ),
                variant_schema(b"\x24\x83\x79\xe3\xde\x07", "HostedStd", &[]),
                variant_schema(b"\xca\x24\xe0\x9f\xc6\x9e", "Allocator", &[]),
                variant_schema(b"\x0c\x70\x6f\x51\x24\x2d", "PanicStrategy", &[]),
                variant_schema(b"\x76\x62\x2a\x9a\xf8\xb9", "AsyncRuntime", &[]),
            ],
        ),
    ]
}
