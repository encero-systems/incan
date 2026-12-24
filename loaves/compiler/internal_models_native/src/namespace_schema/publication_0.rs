//! Typed checked publication descriptions.
use super::{Description, ModelField, enum_schema, publication_description, variant_schema};

/// Return the typed descriptions owned by this publication field group.
pub(super) fn descriptions() -> Vec<Description> {
    vec![
        publication_description(
            b"\xc5\x7c\x07\x8a\x0a\x5c\x00",
            "incan.checked-publication.ModulePublication",
            &[
                ModelField::new(b"\xbc\x4a\x71\x18\x08\x70", "package", "string"),
                ModelField::new(b"\x81\x51\x94\x99\x5b\xb8", "module_path", "list<string>"),
                ModelField::new(b"\x4b\x4e\x49\xdd\x2d\xe5", "exports", "list<record@5bf92d2f8f9d>"),
                ModelField::new(
                    b"\xa6\x46\x7f\xc0\xcf\xa8",
                    "export_origins",
                    "map<string,record@4b2b68504951>",
                ),
                ModelField::new(b"\x14\xc2\x52\x9e\xb4\x49", "api", "record@3ba324839c88"),
                ModelField::new(b"\x19\x45\x9a\x61\xf7\xd5", "aliases", "record@3ba324839c88"),
                ModelField::new(b"\x06\x40\x2a\xfa\xb8\x8b", "registries", "record@4f29713147c9"),
                ModelField::new(
                    b"\x99\x12\x8b\x65\x50\x9b",
                    "registry_types",
                    "list<option<record@42b2229ad83a>>",
                ),
                ModelField::new(
                    b"\x06\x8e\x4a\xd8\xee\x35",
                    "made_private_types",
                    "list<record@5c7adddd9635>",
                ),
                ModelField::new(b"\x74\xde\x07\xc4\xe9\x19", "operations", "list<record@0865a1326106>"),
                ModelField::new(b"\x3f\xc0\xe5\xc4\xc4\x84", "capabilities", "list<record@70228a026449>"),
                ModelField::new(b"\x81\xfd\xe8\x73\xdd\xf1", "native_queries", "list<string>"),
                ModelField::new(
                    b"\xe9\xe9\xc2\xfa\xc3\x71",
                    "native_meanings",
                    "list<tuple<record@41a226c6cdc1,record@a223a78e8167>>",
                ),
                ModelField::new(b"\x54\x0e\xb0\xcd\xc3\x26", "public_native", "list<string>"),
                ModelField::new(
                    b"\x5f\x5c\xbd\xfc\xfd\xbd",
                    "program_entry",
                    "option<record@53f0590663a0>",
                ),
            ],
        ),
        publication_description(
            b"\x53\xf0\x59\x06\x63\xa0\x00",
            "incan.checked-publication.ProgramEntryExport",
            &[
                ModelField::new(b"\x81\x51\x94\x99\x5b\xb8", "module_path", "list<string>"),
                ModelField::new(b"\x68\x9f\x6a\x62\x73\x84", "identity", "record@f1bb070a87e5"),
                ModelField::new(b"\x78\xf9\xac\x01\x8e\x55", "function", "record@e1b4063da2e5"),
            ],
        ),
        publication_description(
            b"\x5b\xf9\x2d\x2f\x8f\x9d\x00",
            "incan.checked-publication.CheckedNamedExport",
            &[
                ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "string"),
                ModelField::new(b"\x68\x9f\x6a\x62\x73\x84", "identity", "record@d7126dbe13a7"),
                ModelField::new(b"\x0b\x27\xc1\x58\xfe\xb3", "kind", "enum@65b02f406db2"),
            ],
        ),
        publication_description(
            b"\x4f\x29\x71\x31\x47\xc9\x00",
            "incan.checked-publication.CheckedRegistryMetadataModule",
            &[
                ModelField::new(b"\x81\x51\x94\x99\x5b\xb8", "module_path", "list<string>"),
                ModelField::new(b"\x06\x40\x2a\xfa\xb8\x8b", "registries", "list<record@5ec43a934086>"),
                ModelField::new(b"\x87\xd0\x5c\xd0\x88\x17", "entries", "list<record@b67392575503>"),
            ],
        ),
        publication_description(
            b"\x08\x65\xa1\x32\x61\x06\x00",
            "incan.checked-publication.ProviderOperationDeclarationInfo",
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
                    "list<enum@3eda74fce3c1>",
                ),
            ],
        ),
        publication_description(
            b"\x70\x22\x8a\x02\x64\x49\x00",
            "incan.checked-publication.CapabilityDeclarationInfo",
            &[
                ModelField::new(b"\x38\xa5\xbe\x91\xaf\x79", "capability", "record@28cdd429f7ec"),
                ModelField::new(b"\xc9\x04\x6f\x7a\x37\xad", "description", "option<string>"),
                ModelField::new(
                    b"\x5f\x16\x1c\x91\x49\x88",
                    "scope",
                    "list<tuple<string,enum@c77fefaea66d>>",
                ),
                ModelField::new(b"\xb9\x01\x4e\xaa\xb6\x26", "requires", "list<record@28cdd429f7ec>"),
                ModelField::new(b"\x2a\x56\xe0\x44\x58\x75", "is_public", "boolean"),
            ],
        ),
        publication_description(
            b"\xd7\x12\x6d\xbe\x13\xa7\x00",
            "incan.checked-publication.CheckedExportIdentity",
            &[
                ModelField::new(b"\x85\x7d\xc6\xeb\xc7\xd2", "source_path", "list<string>"),
                ModelField::new(b"\x1b\x25\x0e\xa1\x99\xbe", "projection", "enum@e17c8684701b"),
                ModelField::new(b"\x0d\xee\xb8\xfa\x1d\xbb", "canonical", "option<record@28cdd429f7ec>"),
                ModelField::new(b"\x01\xb4\xfe\x29\x85\xfb", "source_signature", "option<string>"),
            ],
        ),
        enum_schema(
            b"\x65\xb0\x2f\x40\x6d\xb2\x00",
            "incan.checked-publication.CheckedExportKind",
            vec![
                variant_schema(
                    b"\xc8\x03\x71\x03\x02\xd5",
                    "Function",
                    &[ModelField::new(
                        b"\xcc\x1d\x0d\xe5\xa7\x73",
                        "arg0",
                        "record@4a48b91cc78f",
                    )],
                ),
                variant_schema(
                    b"\xa4\xd5\x0f\xb8\x54\x03",
                    "Partial",
                    &[ModelField::new(
                        b"\xcc\x1d\x0d\xe5\xa7\x73",
                        "arg0",
                        "record@361303f08299",
                    )],
                ),
                variant_schema(
                    b"\xb1\x9e\x02\xe9\x50\x2b",
                    "Alias",
                    &[ModelField::new(
                        b"\xcc\x1d\x0d\xe5\xa7\x73",
                        "arg0",
                        "record@a099da09ce82",
                    )],
                ),
                variant_schema(
                    b"\x6b\x9d\x65\x54\x6f\xf3",
                    "TypeAlias",
                    &[ModelField::new(
                        b"\xcc\x1d\x0d\xe5\xa7\x73",
                        "arg0",
                        "record@21b6da58b31a",
                    )],
                ),
                variant_schema(
                    b"\x5e\x2c\x61\x4c\x23\xf0",
                    "Model",
                    &[ModelField::new(
                        b"\xcc\x1d\x0d\xe5\xa7\x73",
                        "arg0",
                        "record@13ab83fac74f",
                    )],
                ),
                variant_schema(
                    b"\x4f\x3a\x9b\xd0\x03\x97",
                    "Class",
                    &[ModelField::new(
                        b"\xcc\x1d\x0d\xe5\xa7\x73",
                        "arg0",
                        "record@708ce0d2fb2a",
                    )],
                ),
                variant_schema(
                    b"\x28\xe3\xe4\x79\xe0\x87",
                    "Trait",
                    &[ModelField::new(
                        b"\xcc\x1d\x0d\xe5\xa7\x73",
                        "arg0",
                        "record@a2600579c2dd",
                    )],
                ),
                variant_schema(
                    b"\x54\x10\x8d\xaf\xaa\xc5",
                    "Enum",
                    &[ModelField::new(
                        b"\xcc\x1d\x0d\xe5\xa7\x73",
                        "arg0",
                        "record@cd14bce92056",
                    )],
                ),
                variant_schema(
                    b"\x2e\x7e\x82\x4e\x59\x50",
                    "Newtype",
                    &[ModelField::new(
                        b"\xcc\x1d\x0d\xe5\xa7\x73",
                        "arg0",
                        "record@a5a2f57d125c",
                    )],
                ),
                variant_schema(
                    b"\x10\x71\xe7\xae\x66\xc8",
                    "Const",
                    &[ModelField::new(
                        b"\xcc\x1d\x0d\xe5\xa7\x73",
                        "arg0",
                        "record@badfcbcc1bba",
                    )],
                ),
                variant_schema(
                    b"\x1d\x2c\x73\xdc\x01\xf2",
                    "Static",
                    &[ModelField::new(
                        b"\xcc\x1d\x0d\xe5\xa7\x73",
                        "arg0",
                        "record@1c48dc07139c",
                    )],
                ),
            ],
        ),
        publication_description(
            b"\x5e\xc4\x3a\x93\x40\x86\x00",
            "incan.checked-publication.CheckedRegistryDefinition",
            &[
                ModelField::new(b"\x68\x9f\x6a\x62\x73\x84", "identity", "string"),
                ModelField::new(b"\x80\xf7\x0a\xfe\xef\x3c", "binding", "string"),
                ModelField::new(b"\xef\xa1\xf3\x75\xd7\x61", "public", "boolean"),
                ModelField::new(b"\x12\x68\x06\x14\x8c\x67", "key_type", "string"),
                ModelField::new(b"\x06\x22\xa1\x74\xa6\xed", "descriptor_type", "string"),
                ModelField::new(b"\xe2\x23\xd8\xec\x1e\x64", "subjects", "list<enum@b90a58fff6cf>"),
                ModelField::new(
                    b"\x50\x4a\xce\xeb\x2d\xbe",
                    "reexport_paths",
                    "list<record@cb8b30e41adc>",
                ),
            ],
        ),
        publication_description(
            b"\xb6\x73\x92\x57\x55\x03\x00",
            "incan.checked-publication.CheckedRegistryEntry",
            &[
                ModelField::new(b"\x31\xaa\xae\xf5\x5a\xa2", "registry_identity", "string"),
                ModelField::new(b"\x8b\x49\x40\x8f\x12\x58", "registry_public", "boolean"),
                ModelField::new(b"\x2c\x70\xe1\x2b\x7a\x06", "key", "enum@4e7a59276159"),
                ModelField::new(b"\x19\x4b\x52\x0d\xc3\x03", "descriptor", "enum@4e7a59276159"),
                ModelField::new(b"\x13\x43\x70\xf2\x38\xec", "subject_kind", "enum@b90a58fff6cf"),
                ModelField::new(b"\xf5\x1f\xdd\xc6\x5b\x81", "subject_identity", "string"),
                ModelField::new(
                    b"\x50\x55\x4b\x88\x43\xbf",
                    "registration_anchor",
                    "record@b60812b54e4c",
                ),
                ModelField::new(b"\x2a\x2a\xe6\x96\x93\x51", "subject_anchor", "record@b60812b54e4c"),
                ModelField::new(b"\x96\xd8\x15\x32\x8a\x42", "provenance", "enum@1d32f62891ff"),
                ModelField::new(
                    b"\x50\x4a\xce\xeb\x2d\xbe",
                    "reexport_paths",
                    "list<record@cb8b30e41adc>",
                ),
            ],
        ),
        enum_schema(
            b"\xc7\x7f\xef\xae\xa6\x6d\x00",
            "incan.checked-publication.ResolvedType",
            vec![
                variant_schema(b"\x63\x00\xef\x80\x0b\xb8", "Never", &[]),
                variant_schema(b"\x0b\x5f\x60\x80\x70\xc6", "Int", &[]),
                variant_schema(b"\x1a\x69\x3c\x00\xc4\x0c", "Float", &[]),
                variant_schema(
                    b"\x36\x75\x2d\x6c\xd1\x47",
                    "Numeric",
                    &[ModelField::new(
                        b"\xcc\x1d\x0d\xe5\xa7\x73",
                        "arg0",
                        "enum@6c502ac236f1",
                    )],
                ),
                variant_schema(b"\x49\xf4\x11\xf0\xa1\xa7", "Bool", &[]),
                variant_schema(b"\x80\x84\xa5\x1b\x3c\x64", "Str", &[]),
                variant_schema(b"\x4d\x80\x00\x30\x1f\xcc", "Bytes", &[]),
                variant_schema(b"\x4f\xab\xe1\x57\xe8\xf9", "FrozenStr", &[]),
                variant_schema(b"\xa5\x1a\x55\xd1\x3b\xee", "FrozenBytes", &[]),
                variant_schema(
                    b"\x2a\x97\x35\xe0\xe1\x31",
                    "FrozenList",
                    &[ModelField::new(
                        b"\xcc\x1d\x0d\xe5\xa7\x73",
                        "arg0",
                        "enum@c77fefaea66d",
                    )],
                ),
                variant_schema(
                    b"\xe5\x77\x02\x03\x78\xdd",
                    "FrozenDict",
                    &[
                        ModelField::new(b"\xcc\x1d\x0d\xe5\xa7\x73", "arg0", "enum@c77fefaea66d"),
                        ModelField::new(b"\x84\xff\x87\x3b\xc5\x1d", "arg1", "enum@c77fefaea66d"),
                    ],
                ),
                variant_schema(
                    b"\x7e\x4b\xc6\x63\x85\x60",
                    "FrozenSet",
                    &[ModelField::new(
                        b"\xcc\x1d\x0d\xe5\xa7\x73",
                        "arg0",
                        "enum@c77fefaea66d",
                    )],
                ),
                variant_schema(b"\x4e\x54\x59\x60\xf1\xbf", "Unit", &[]),
                variant_schema(
                    b"\x86\x05\x60\x5a\xe0\x26",
                    "Named",
                    &[ModelField::new(b"\xcc\x1d\x0d\xe5\xa7\x73", "arg0", "string")],
                ),
                variant_schema(
                    b"\x28\xe3\xe4\x79\xe0\x87",
                    "Trait",
                    &[ModelField::new(
                        b"\xcc\x1d\x0d\xe5\xa7\x73",
                        "arg0",
                        "record@28cdd429f7ec",
                    )],
                ),
                variant_schema(
                    b"\x02\x28\xc6\xd4\x8e\xcf",
                    "Generic",
                    &[
                        ModelField::new(b"\xcc\x1d\x0d\xe5\xa7\x73", "arg0", "string"),
                        ModelField::new(b"\x84\xff\x87\x3b\xc5\x1d", "arg1", "list<enum@c77fefaea66d>"),
                    ],
                ),
                variant_schema(
                    b"\xc8\x03\x71\x03\x02\xd5",
                    "Function",
                    &[
                        ModelField::new(b"\xcc\x1d\x0d\xe5\xa7\x73", "arg0", "list<record@b01e83de1e85>"),
                        ModelField::new(b"\x84\xff\x87\x3b\xc5\x1d", "arg1", "enum@c77fefaea66d"),
                    ],
                ),
                variant_schema(
                    b"\xeb\x90\x0d\x77\x64\xd0",
                    "TypeToken",
                    &[ModelField::new(
                        b"\xcc\x1d\x0d\xe5\xa7\x73",
                        "arg0",
                        "enum@c77fefaea66d",
                    )],
                ),
                variant_schema(
                    b"\xf1\x36\xee\x78\xc3\x3b",
                    "Tuple",
                    &[ModelField::new(
                        b"\xcc\x1d\x0d\xe5\xa7\x73",
                        "arg0",
                        "list<enum@c77fefaea66d>",
                    )],
                ),
                variant_schema(
                    b"\xc7\xa4\xa1\x41\x4b\xe4",
                    "TypeVar",
                    &[ModelField::new(b"\xcc\x1d\x0d\xe5\xa7\x73", "arg0", "string")],
                ),
                variant_schema(b"\x80\x30\x24\x93\xf2\xd4", "SelfType", &[]),
                variant_schema(
                    b"\x9b\x6e\x88\xe8\x94\x3a",
                    "Ref",
                    &[ModelField::new(
                        b"\xcc\x1d\x0d\xe5\xa7\x73",
                        "arg0",
                        "enum@c77fefaea66d",
                    )],
                ),
                variant_schema(
                    b"\xff\xc4\x90\xa6\xa7\xb3",
                    "RefMut",
                    &[ModelField::new(
                        b"\xcc\x1d\x0d\xe5\xa7\x73",
                        "arg0",
                        "enum@c77fefaea66d",
                    )],
                ),
                variant_schema(
                    b"\x44\x2d\xe1\x4c\xd6\x78",
                    "RustPath",
                    &[ModelField::new(b"\xcc\x1d\x0d\xe5\xa7\x73", "arg0", "string")],
                ),
                variant_schema(b"\x44\x8b\xaa\xd3\xb3\xda", "CallSiteInfer", &[]),
                variant_schema(b"\xb7\x64\xcd\xc0\xea\xb7", "Unknown", &[]),
            ],
        ),
        enum_schema(
            b"\xe1\x7c\x86\x84\x70\x1b\x00",
            "incan.checked-publication.CheckedExportProjection",
            vec![
                variant_schema(b"\x00\x2c\x7c\x68\x46\x8b", "Direct", &[]),
                variant_schema(
                    b"\xb1\x9e\x02\xe9\x50\x2b",
                    "Alias",
                    &[ModelField::new(
                        b"\xab\x80\x1b\xe6\x56\xe0",
                        "target_path",
                        "list<string>",
                    )],
                ),
                variant_schema(
                    b"\xbb\xb4\x8e\x76\x93\x3c",
                    "Reexport",
                    &[ModelField::new(
                        b"\xab\x80\x1b\xe6\x56\xe0",
                        "target_path",
                        "list<string>",
                    )],
                ),
                variant_schema(
                    b"\xa4\xd5\x0f\xb8\x54\x03",
                    "Partial",
                    &[
                        ModelField::new(b"\xab\x80\x1b\xe6\x56\xe0", "target_path", "list<string>"),
                        ModelField::new(b"\xc6\x63\xf7\xf6\x0c\x47", "target_kind", "enum@38c9a98458b1"),
                    ],
                ),
            ],
        ),
        publication_description(
            b"\x4a\x48\xb9\x1c\xc7\x8f\x00",
            "incan.checked-publication.CheckedFunctionExport",
            &[
                ModelField::new(b"\x90\x45\xae\xd7\xe1\x9c", "result_dependency", "list<option<u64>>"),
                ModelField::new(b"\x01\xb8\x01\x6f\xdc\xe4", "ownership", "option<record@fc9714e531a2>"),
                ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "string"),
                ModelField::new(b"\xd4\x1a\x29\xea\x21\x71", "emitted_name", "option<string>"),
                ModelField::new(b"\x75\xe7\xe9\xde\xad\x7e", "type_params", "list<record@161e7365b4f5>"),
                ModelField::new(b"\xa2\x0b\x52\xfa\xe5\x7c", "params", "list<record@b01e83de1e85>"),
                ModelField::new(
                    b"\x8b\x48\x0a\x8f\x3d\x52",
                    "param_defaults",
                    "list<option<enum@d3a9f9d76018>>",
                ),
                ModelField::new(b"\x40\x7d\xdf\x95\xec\x74", "return_type", "enum@c77fefaea66d"),
                ModelField::new(b"\x4e\x13\xcb\x86\xec\x33", "is_async", "boolean"),
            ],
        ),
        publication_description(
            b"\x36\x13\x03\xf0\x82\x99\x00",
            "incan.checked-publication.CheckedPartialExport",
            &[
                ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "string"),
                ModelField::new(b"\xab\x80\x1b\xe6\x56\xe0", "target_path", "list<string>"),
                ModelField::new(b"\xc6\x63\xf7\xf6\x0c\x47", "target_kind", "enum@38c9a98458b1"),
                ModelField::new(b"\x47\x00\x15\x3d\x9b\xe6", "presets", "list<record@c5767e58a1c2>"),
                ModelField::new(b"\x75\xe7\xe9\xde\xad\x7e", "type_params", "list<record@161e7365b4f5>"),
                ModelField::new(b"\xa2\x0b\x52\xfa\xe5\x7c", "params", "list<record@b01e83de1e85>"),
                ModelField::new(b"\x40\x7d\xdf\x95\xec\x74", "return_type", "enum@c77fefaea66d"),
                ModelField::new(b"\x4e\x13\xcb\x86\xec\x33", "is_async", "boolean"),
            ],
        ),
        publication_description(
            b"\xa0\x99\xda\x09\xce\x82\x00",
            "incan.checked-publication.CheckedAliasExport",
            &[
                ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "string"),
                ModelField::new(b"\xab\x80\x1b\xe6\x56\xe0", "target_path", "list<string>"),
                ModelField::new(
                    b"\x99\x5c\x29\x0c\xb5\x9e",
                    "projected_function",
                    "option<record@4a48b91cc78f>",
                ),
                ModelField::new(
                    b"\xf7\xea\x57\x60\x4f\x28",
                    "projected_type",
                    "option<enum@c77fefaea66d>",
                ),
            ],
        ),
        publication_description(
            b"\x21\xb6\xda\x58\xb3\x1a\x00",
            "incan.checked-publication.CheckedTypeAliasExport",
            &[
                ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "string"),
                ModelField::new(b"\x75\xe7\xe9\xde\xad\x7e", "type_params", "list<record@161e7365b4f5>"),
                ModelField::new(b"\x34\xa0\x40\x05\xbc\xaf", "target", "enum@c77fefaea66d"),
            ],
        ),
        publication_description(
            b"\x13\xab\x83\xfa\xc7\x4f\x00",
            "incan.checked-publication.CheckedModelExport",
            &[
                ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "string"),
                ModelField::new(b"\x75\xe7\xe9\xde\xad\x7e", "type_params", "list<record@161e7365b4f5>"),
                ModelField::new(b"\x9e\x27\x94\x08\x61\xd7", "traits", "list<string>"),
                ModelField::new(
                    b"\x81\x2f\xff\x9c\x3c\xf4",
                    "trait_adoptions",
                    "list<record@a6586149e947>",
                ),
                ModelField::new(b"\xa8\x8f\xe6\xec\x61\x15", "derives", "list<string>"),
                ModelField::new(
                    b"\x2b\x59\x65\xbf\x72\x73",
                    "stored_borrows",
                    "option<record@468af221f671>",
                ),
                ModelField::new(b"\x26\x27\x27\x72\x2d\xdd", "builtin_derives", "list<string>"),
                ModelField::new(b"\xe2\x6e\x78\xf2\x9e\xae", "derive_list_complete", "boolean"),
                ModelField::new(b"\xbf\xe5\xd6\x97\x16\x2d", "fields", "list<record@5a3225c18d5e>"),
                ModelField::new(b"\x96\xad\xb9\x24\x52\x86", "properties", "list<record@00ee329cf294>"),
                ModelField::new(b"\x3f\x38\x67\x31\x3a\x9d", "methods", "list<record@0e20ad3a6df5>"),
            ],
        ),
    ]
}
