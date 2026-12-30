//! Typed declaration inputs retained without running a library projection.
use super::publication::publication_description;
use super::{Description, ModelField, enum_schema, variant_schema};

/// The exact raw facts required beside the ordinary namespace API, including the private entry's producer identity.
pub(super) fn descriptions() -> Vec<Description> {
    let mut descriptions = source_descriptions();
    descriptions.extend(crate::callable_schema::stable_declaration_descriptions());
    descriptions.extend(binding_descriptions());
    descriptions.extend(registry_descriptions());
    descriptions.extend(value_descriptions());
    descriptions.extend(entry_binding_descriptions());
    descriptions
}

/// Typed source facts retained under the namespace receipt.
fn source_descriptions() -> Vec<Description> {
    vec![
        publication_description(
            b"\x00\xcf\xd3\x60\x7d\x6a\x00",
            "incan.namespace-publication-inputs.NamespacePublicationInputs",
            &[
                ModelField::new(
                    b"\x65\xb6\x7d\x04\x0d\xde",
                    "private_aliases",
                    "list<tuple<u64,record@3896edb4160b>>",
                ),
                ModelField::new(b"\x4b\x4e\x49\xdd\x2d\xe5", "exports", "list<record@5bf92d2f8f9d>"),
                ModelField::new(
                    b"\xa6\x46\x7f\xc0\xcf\xa8",
                    "export_origins",
                    "map<string,record@4b2b68504951>",
                ),
                ModelField::new(b"\x87\x24\x91\xa3\x0d\x60", "registry", "record@dccfeb587602"),
                ModelField::new(
                    b"\x74\xde\x07\xc4\xe9\x19",
                    "operations",
                    "map<record@28cdd429f7ec,record@0865a1326106>",
                ),
                ModelField::new(
                    b"\xd0\x6b\xc2\x80\x4a\xfa",
                    "generated_members",
                    "list<record@28cdd429f7ec>",
                ),
                ModelField::new(b"\x81\xfd\xe8\x73\xdd\xf1", "native_queries", "list<string>"),
                ModelField::new(b"\x92\x3f\xe5\x39\x66\xc6", "entry", "option<record@efd70dad876f>"),
            ],
        ),
        publication_description(
            b"\xef\xd7\x0d\xad\x87\x6f\x00",
            "incan.namespace-publication-inputs.NamespaceEntryInputs",
            &[
                ModelField::new(b"\x01\xb8\x01\x6f\xdc\xe4", "ownership", "option<record@fc9714e531a2>"),
                ModelField::new(b"\x80\xf7\x0a\xfe\xef\x3c", "binding", "record@d3d60313a65b"),
                ModelField::new(b"\x78\xf9\xac\x01\x8e\x55", "function", "enum@9b4ef77dfd4f"),
                ModelField::new(b"srcid_", "source_identity", "option<record@cc1467c513c3>"),
                ModelField::new(b"\x37\xa0\x02\x5a\xa1\xf2", "span", "record@74a6fa8e9339"),
                ModelField::new(b"\xa5\x30\xf0\x94\x01\x12", "invalid_exit_status", "option<i64>"),
            ],
        ),
        publication_description(
            b"\xd3\xd6\x03\x13\xa6\x5b\x00",
            "incan.namespace-publication-inputs.FunctionBindingInfo",
            &[
                ModelField::new(b"\x4e\x13\xcb\x86\xec\x33", "is_async", "boolean"),
                ModelField::new(b"\xa2\x0b\x52\xfa\xe5\x7c", "params", "list<record@b01e83de1e85>"),
                ModelField::new(b"\x40\x7d\xdf\x95\xec\x74", "return_type", "enum@c77fefaea66d"),
                ModelField::new(b"\x68\x9f\x6a\x62\x73\x84", "identity", "option<record@28cdd429f7ec>"),
            ],
        ),
    ]
}

/// Typed binding facts retained under the namespace receipt.
fn binding_descriptions() -> Vec<Description> {
    vec![
        publication_description(
            b"\x23\xd7\x59\x7c\xfc\x00\x00",
            "incan.namespace-publication-inputs.FunctionInfo",
            &[
                ModelField::new(b"\x90\x45\xae\xd7\xe1\x9c", "result_dependency", "list<option<u64>>"),
                ModelField::new(b"\xa2\x0b\x52\xfa\xe5\x7c", "params", "list<record@b01e83de1e85>"),
                ModelField::new(b"\x40\x7d\xdf\x95\xec\x74", "return_type", "enum@c77fefaea66d"),
                ModelField::new(b"\x4e\x13\xcb\x86\xec\x33", "is_async", "boolean"),
                ModelField::new(b"\x75\xe7\xe9\xde\xad\x7e", "type_params", "list<string>"),
                ModelField::new(
                    b"\x5e\x0c\xb4\x5b\x1c\x59",
                    "type_param_bounds",
                    "map<string,list<string>>",
                ),
                ModelField::new(
                    b"\x5e\xc9\x86\x56\xbf\xb7",
                    "type_param_bound_details",
                    "map<string,list<record@88fcc7a2666a>>",
                ),
                ModelField::new(b"\xd4\x1a\x29\xea\x21\x71", "emitted_name", "option<string>"),
            ],
        ),
        publication_description(
            b"\x88\xfc\xc7\xa2\x66\x6a\x00",
            "incan.namespace-publication-inputs.TypeBoundInfo",
            &[
                ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "string"),
                ModelField::new(b"\x2a\x12\xf5\x01\x68\xc9", "source_name", "option<string>"),
                ModelField::new(b"\xb0\x6b\xd0\xa0\xbb\xa8", "type_args", "list<enum@c77fefaea66d>"),
                ModelField::new(b"\x81\x51\x94\x99\x5b\xb8", "module_path", "option<list<string>>"),
                ModelField::new(
                    b"\xb5\x5b\x6a\x25\xc2\xa7",
                    "implementation_type_params",
                    "list<record@7affb8ba07af>",
                ),
                ModelField::new(b"\x20\x4e\xd5\x5e\x1a\xf9", "inferred", "boolean"),
            ],
        ),
        publication_description(
            b"\xdc\xcf\xeb\x58\x76\x02\x00",
            "incan.namespace-publication-inputs.RegistryArtifacts",
            &[
                ModelField::new(
                    b"\x02\xf0\x86\xeb\x77\x50",
                    "definitions",
                    "map<string,record@aabf3d1cec77>",
                ),
                ModelField::new(b"\xa2\x0a\x74\x96\x58\x93", "descriptions", "list<record@9d2c64b67cac>"),
                ModelField::new(
                    b"\xaf\x73\x94\xd5\x8d\x69",
                    "explicit_entries",
                    "list<record@82b7bb666315>",
                ),
            ],
        ),
    ]
}

/// Typed registry facts retained under the namespace receipt.
fn registry_descriptions() -> Vec<Description> {
    vec![
        publication_description(
            b"\xaa\xbf\x3d\x1c\xec\x77\x00",
            "incan.namespace-publication-inputs.RegistryDefinitionInfo",
            &[
                ModelField::new(b"\x12\x68\x06\x14\x8c\x67", "key_type", "enum@c77fefaea66d"),
                ModelField::new(b"\x06\x22\xa1\x74\xa6\xed", "descriptor_type", "enum@c77fefaea66d"),
                ModelField::new(b"\xe2\x23\xd8\xec\x1e\x64", "subjects", "list<u64>"),
                ModelField::new(b"\x2a\x56\xe0\x44\x58\x75", "is_public", "boolean"),
            ],
        ),
        publication_description(
            b"\x9d\x2c\x64\xb6\x7c\xac\x00",
            "incan.namespace-publication-inputs.RegistryDescriptionInfo",
            &[
                ModelField::new(b"\x45\x14\x88\x4f\x83\xc4", "registry_name", "string"),
                ModelField::new(b"\x87\x24\x91\xa3\x0d\x60", "registry", "enum@a13d86cd3c65"),
                ModelField::new(
                    b"\xae\x13\x71\x34\xaf\xf8",
                    "owner_types",
                    "option<record@42b2229ad83a>",
                ),
                ModelField::new(b"\x2c\x70\xe1\x2b\x7a\x06", "key", "enum@96174e8f8bbc"),
                ModelField::new(b"\x19\x4b\x52\x0d\xc3\x03", "descriptor", "enum@96174e8f8bbc"),
                ModelField::new(b"\x13\x43\x70\xf2\x38\xec", "subject_kind", "u64"),
                ModelField::new(b"\xd6\x3b\xda\xbe\x07\xa6", "declaration_name", "string"),
                ModelField::new(b"\xbb\xf0\x73\xbf\x62\xdc", "declaration_span", "record@74a6fa8e9339"),
                ModelField::new(b"\xd7\x4e\xbb\xa3\xff\x37", "decorator_span", "record@74a6fa8e9339"),
                ModelField::new(b"\x39\x91\x52\x8b\x96\x5a", "key_span", "record@74a6fa8e9339"),
                ModelField::new(b"\x6a\x87\x6e\xe6\xa8\x47", "descriptor_span", "record@74a6fa8e9339"),
            ],
        ),
        publication_description(
            b"\x82\xb7\xbb\x66\x63\x15\x00",
            "incan.namespace-publication-inputs.RegistryExplicitEntryInfo",
            &[
                ModelField::new(b"\x45\x14\x88\x4f\x83\xc4", "registry_name", "string"),
                ModelField::new(
                    b"\xae\x13\x71\x34\xaf\xf8",
                    "owner_types",
                    "option<record@42b2229ad83a>",
                ),
                ModelField::new(b"\x2c\x70\xe1\x2b\x7a\x06", "key", "enum@96174e8f8bbc"),
                ModelField::new(b"\x19\x4b\x52\x0d\xc3\x03", "descriptor", "enum@96174e8f8bbc"),
                ModelField::new(b"\x13\x43\x70\xf2\x38\xec", "subject_kind", "u64"),
                ModelField::new(
                    b"\x72\xf2\x83\xa9\xd2\xc5",
                    "entry_method_identity",
                    "record@28cdd429f7ec",
                ),
                ModelField::new(
                    b"\x4b\x14\x4e\x8c\x38\x50",
                    "subject_constructor_identity",
                    "record@28cdd429f7ec",
                ),
                ModelField::new(
                    b"\x21\x87\x3d\x0b\xfd\xe9",
                    "checked_constructor_identity",
                    "record@28cdd429f7ec",
                ),
                ModelField::new(b"\xfb\xb2\x7b\xaf\x1b\x7c", "entry_name", "string"),
                ModelField::new(b"\xbb\xf0\x73\xbf\x62\xdc", "declaration_span", "record@74a6fa8e9339"),
                ModelField::new(b"\x39\x91\x52\x8b\x96\x5a", "key_span", "record@74a6fa8e9339"),
                ModelField::new(b"\xf6\x45\xe1\x86\xf1\xb7", "subject_span", "record@74a6fa8e9339"),
                ModelField::new(b"\x6a\x87\x6e\xe6\xa8\x47", "descriptor_span", "record@74a6fa8e9339"),
            ],
        ),
    ]
}

/// Typed value facts retained under the namespace receipt.
fn value_descriptions() -> Vec<Description> {
    vec![
        enum_schema(
            b"\xa1\x3d\x86\xcd\x3c\x65\x00",
            "incan.namespace-publication-inputs.RegistryDescriptionRegistry",
            vec![
                variant_schema(
                    b"\x8c\x31\xe6\xe7\x22\x30",
                    "Local",
                    &[ModelField::new(b"\x80\xf7\x0a\xfe\xef\x3c", "binding", "string")],
                ),
                variant_schema(
                    b"\x32\x1f\x17\x9c\x80\xba",
                    "Imported",
                    &[
                        ModelField::new(b"\x81\x51\x94\x99\x5b\xb8", "module_path", "list<string>"),
                        ModelField::new(b"\x80\xf7\x0a\xfe\xef\x3c", "binding", "string"),
                        ModelField::new(b"\xef\xa1\xf3\x75\xd7\x61", "public", "boolean"),
                    ],
                ),
            ],
        ),
        enum_schema(
            b"\x96\x17\x4e\x8f\x8b\xbc\x00",
            "incan.namespace-publication-inputs.SemanticRegistryValue",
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
                        "enum@96174e8f8bbc",
                    )],
                ),
                variant_schema(
                    b"\x6f\x20\x2f\x54\xa7\xb2",
                    "List",
                    &[ModelField::new(
                        b"\xcc\x1d\x0d\xe5\xa7\x73",
                        "arg0",
                        "list<enum@96174e8f8bbc>",
                    )],
                ),
                variant_schema(
                    b"\x96\x11\xd3\xd8\x00\xfc",
                    "Dict",
                    &[ModelField::new(
                        b"\xcc\x1d\x0d\xe5\xa7\x73",
                        "arg0",
                        "list<tuple<enum@96174e8f8bbc,enum@96174e8f8bbc>>",
                    )],
                ),
                variant_schema(
                    b"\x4f\x04\x11\xeb\xaa\xd2",
                    "ConstRef",
                    &[ModelField::new(b"\xcc\x1d\x0d\xe5\xa7\x73", "arg0", "list<string>")],
                ),
                variant_schema(b"\xdc\x93\x7b\x59\x89\x26", "None", &[]),
                variant_schema(
                    b"\x2e\x7e\x82\x4e\x59\x50",
                    "Newtype",
                    &[
                        ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "string"),
                        ModelField::new(b"\xcd\x42\x40\x4d\x52\xad", "value", "enum@96174e8f8bbc"),
                    ],
                ),
                variant_schema(
                    b"\x5e\x2c\x61\x4c\x23\xf0",
                    "Model",
                    &[
                        ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "string"),
                        ModelField::new(
                            b"\xbf\xe5\xd6\x97\x16\x2d",
                            "fields",
                            "list<tuple<string,enum@96174e8f8bbc>>",
                        ),
                    ],
                ),
            ],
        ),
    ]
}

/// Ordinary and decorated entries retain the checked binding, with no eager library entry projection.
fn entry_binding_descriptions() -> Vec<Description> {
    vec![
        enum_schema(
            b"\x9b\x4e\xf7\x7d\xfd\x4f\x00",
            "incan.namespace-publication-inputs.NamespaceEntryBinding",
            vec![
                variant_schema(
                    b"\xc8\x03\x71\x03\x02\xd5",
                    "Function",
                    &[ModelField::new(
                        b"\xcc\x1d\x0d\xe5\xa7\x73",
                        "arg0",
                        "record@23d7597cfc00",
                    )],
                ),
                variant_schema(
                    b"\x56\x7b\x02\x9d\x08\x51",
                    "Decorated",
                    &[ModelField::new(
                        b"\xcc\x1d\x0d\xe5\xa7\x73",
                        "arg0",
                        "record@54f30984eeb8",
                    )],
                ),
            ],
        ),
        publication_description(
            b"\x54\xf3\x09\x84\xee\xb8\x00",
            "incan.namespace-publication-inputs.DecoratedFunctionBindingInfo",
            &[
                ModelField::new(b"\x4f\x9d\xb7\xf8\xe5\x06", "ty", "enum@c77fefaea66d"),
                ModelField::new(b"\x21\x6f\x55\xbe\x7b\x8a", "original_ty", "enum@c77fefaea66d"),
                ModelField::new(b"\x75\xe7\xe9\xde\xad\x7e", "type_params", "list<string>"),
                ModelField::new(
                    b"\x5e\x0c\xb4\x5b\x1c\x59",
                    "type_param_bounds",
                    "map<string,list<string>>",
                ),
                ModelField::new(
                    b"\x5e\xc9\x86\x56\xbf\xb7",
                    "type_param_bound_details",
                    "map<string,list<record@88fcc7a2666a>>",
                ),
                ModelField::new(b"\x4e\x13\xcb\x86\xec\x33", "is_async", "boolean"),
            ],
        ),
    ]
}
