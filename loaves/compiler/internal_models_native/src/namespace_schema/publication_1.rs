//! Typed checked publication descriptions.
use super::{Description, ModelField, enum_schema, publication_description, variant_schema};

/// Return the typed descriptions owned by this publication field group.
pub(super) fn descriptions() -> Vec<Description> {
    vec![
        publication_description(
            b"\x70\x8c\xe0\xd2\xfb\x2a\x00",
            "incan.checked-publication.CheckedClassExport",
            &[
                ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "string"),
                ModelField::new(b"\x75\xe7\xe9\xde\xad\x7e", "type_params", "list<record@161e7365b4f5>"),
                ModelField::new(b"\x8e\x7c\xe7\x6b\x88\xcc", "extends", "option<string>"),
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
        publication_description(
            b"\xa2\x60\x05\x79\xc2\xdd\x00",
            "incan.checked-publication.CheckedTraitExport",
            &[
                ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "string"),
                ModelField::new(b"\x2a\x12\xf5\x01\x68\xc9", "source_name", "string"),
                ModelField::new(b"\x75\xe7\xe9\xde\xad\x7e", "type_params", "list<record@161e7365b4f5>"),
                ModelField::new(b"\x4b\x4a\x86\x41\x6d\x45", "supertraits", "list<record@a6586149e947>"),
                ModelField::new(
                    b"\xb9\x01\x4e\xaa\xb6\x26",
                    "requires",
                    "list<tuple<string,enum@c77fefaea66d>>",
                ),
                ModelField::new(b"\x96\xad\xb9\x24\x52\x86", "properties", "list<record@00ee329cf294>"),
                ModelField::new(b"\x3f\x38\x67\x31\x3a\x9d", "methods", "list<record@0e20ad3a6df5>"),
            ],
        ),
        publication_description(
            b"\xcd\x14\xbc\xe9\x20\x56\x00",
            "incan.checked-publication.CheckedEnumExport",
            &[
                ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "string"),
                ModelField::new(b"\x75\xe7\xe9\xde\xad\x7e", "type_params", "list<record@161e7365b4f5>"),
                ModelField::new(b"\x9e\x27\x94\x08\x61\xd7", "traits", "list<string>"),
                ModelField::new(
                    b"\x81\x2f\xff\x9c\x3c\xf4",
                    "trait_adoptions",
                    "list<record@a6586149e947>",
                ),
                ModelField::new(b"\x21\xf5\x02\x67\xa8\xad", "value_type", "option<enum@6aca44d3b1c9>"),
                ModelField::new(b"\xda\xd5\x69\xe1\x01\xad", "variants", "list<record@a7c8e5d026b9>"),
                ModelField::new(
                    b"\x39\xce\x61\x5d\xb6\x80",
                    "variant_aliases",
                    "list<record@d5d9fe1f19da>",
                ),
                ModelField::new(b"\x3f\x38\x67\x31\x3a\x9d", "methods", "list<record@0e20ad3a6df5>"),
                ModelField::new(b"\xa8\x8f\xe6\xec\x61\x15", "derives", "list<string>"),
                ModelField::new(
                    b"\x2b\x59\x65\xbf\x72\x73",
                    "stored_borrows",
                    "option<record@468af221f671>",
                ),
                ModelField::new(b"\x26\x27\x27\x72\x2d\xdd", "builtin_derives", "list<string>"),
                ModelField::new(b"\xe2\x6e\x78\xf2\x9e\xae", "derive_list_complete", "boolean"),
            ],
        ),
        publication_description(
            b"\xa5\xa2\xf5\x7d\x12\x5c\x00",
            "incan.checked-publication.CheckedNewtypeExport",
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
                ModelField::new(b"\x29\x09\xd5\xc5\x14\x27", "automatic_derives_listed", "boolean"),
                ModelField::new(b"\x46\xc9\x03\x9d\x0e\x71", "is_rusttype", "boolean"),
                ModelField::new(b"\x34\x2c\x8c\x61\xe6\x79", "underlying", "enum@c77fefaea66d"),
                ModelField::new(b"\x98\x43\xd5\x51\x67\xfc", "checked_constructor", "option<string>"),
                ModelField::new(b"\xe2\x25\x06\x3b\x94\x4e", "constraints", "list<record@a1b4689ad2cd>"),
                ModelField::new(b"\x49\xb1\x73\x28\x06\x31", "implicit_coercion_enabled", "boolean"),
                ModelField::new(b"\x3f\x38\x67\x31\x3a\x9d", "methods", "list<record@0e20ad3a6df5>"),
            ],
        ),
        publication_description(
            b"\xba\xdf\xcb\xcc\x1b\xba\x00",
            "incan.checked-publication.CheckedConstExport",
            &[
                ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "string"),
                ModelField::new(b"\x4f\x9d\xb7\xf8\xe5\x06", "ty", "enum@c77fefaea66d"),
            ],
        ),
        publication_description(
            b"\x1c\x48\xdc\x07\x13\x9c\x00",
            "incan.checked-publication.CheckedStaticExport",
            &[
                ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "string"),
                ModelField::new(b"\x4f\x9d\xb7\xf8\xe5\x06", "ty", "enum@c77fefaea66d"),
            ],
        ),
        enum_schema(
            b"\xb9\x0a\x58\xff\xf6\xcf\x00",
            "incan.checked-publication.CheckedRegistrySubjectKind",
            vec![
                variant_schema(b"\xc8\x03\x71\x03\x02\xd5", "Function", &[]),
                variant_schema(b"\x52\xa0\xf9\xb6\x5b\x27", "Method", &[]),
                variant_schema(b"\x49\xd5\xe3\x6a\x6f\x6a", "CompilationUnit", &[]),
                variant_schema(b"\x59\xde\x12\x1d\xb1\xb8", "Package", &[]),
            ],
        ),
        publication_description(
            b"\xcb\x8b\x30\xe4\x1a\xdc\x00",
            "incan.checked-publication.CheckedRegistryReexport",
            &[
                ModelField::new(b"\xa0\xaf\x9f\x86\x5b\xf6", "path", "list<string>"),
                ModelField::new(b"\x79\xbf\xb0\xe2\xba\x76", "anchor", "record@b60812b54e4c"),
            ],
        ),
        enum_schema(
            b"\x4e\x7a\x59\x27\x61\x59\x00",
            "incan.checked-publication.CheckedRegistryValue",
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
                        "enum@4e7a59276159",
                    )],
                ),
                variant_schema(
                    b"\x6f\x20\x2f\x54\xa7\xb2",
                    "List",
                    &[ModelField::new(
                        b"\xcc\x1d\x0d\xe5\xa7\x73",
                        "arg0",
                        "list<enum@4e7a59276159>",
                    )],
                ),
                variant_schema(
                    b"\x96\x11\xd3\xd8\x00\xfc",
                    "Dict",
                    &[ModelField::new(
                        b"\xcc\x1d\x0d\xe5\xa7\x73",
                        "arg0",
                        "list<record@3c31eb59865c>",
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
                        ModelField::new(b"\xcd\x42\x40\x4d\x52\xad", "value", "enum@4e7a59276159"),
                    ],
                ),
                variant_schema(
                    b"\x5e\x2c\x61\x4c\x23\xf0",
                    "Model",
                    &[
                        ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "string"),
                        ModelField::new(b"\xbf\xe5\xd6\x97\x16\x2d", "fields", "list<record@3d706f87c231>"),
                    ],
                ),
            ],
        ),
        publication_description(
            b"\x42\xb2\x22\x9a\xd8\x3a\x00",
            "incan.checked-publication.RegistryValueTypes",
            &[
                ModelField::new(b"\x2c\x70\xe1\x2b\x7a\x06", "key", "enum@7369ecb9baaf"),
                ModelField::new(b"\x19\x4b\x52\x0d\xc3\x03", "descriptor", "enum@7369ecb9baaf"),
            ],
        ),
        publication_description(
            b"\xb6\x08\x12\xb5\x4e\x4c\x00",
            "incan.checked-publication.CheckedRegistrySourceAnchor",
            &[
                ModelField::new(b"\xa5\x61\x45\x27\x0c\xe6", "id", "string"),
                ModelField::new(b"\xa2\xf1\xbb\x14\xfa\xae", "start", "u64"),
                ModelField::new(b"\xe6\xb7\xae\xff\x05\xe2", "end", "u64"),
            ],
        ),
        enum_schema(
            b"\x1d\x32\xf6\x28\x91\xff\x00",
            "incan.checked-publication.CheckedRegistryProvenance",
            vec![
                variant_schema(b"\x73\x08\x70\x23\xce\xf6", "CheckedDeclaration", &[]),
                variant_schema(b"\xd4\x9b\x4d\x94\x4b\xa9", "CheckedCompilationUnitEntry", &[]),
                variant_schema(b"\xa7\x29\x66\xa4\x1f\xe6", "CheckedPackageEntry", &[]),
            ],
        ),
        publication_description(
            b"\xb0\x1e\x83\xde\x1e\x85\x00",
            "incan.checked-publication.CallableParam",
            &[
                ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "option<string>"),
                ModelField::new(b"\x4f\x9d\xb7\xf8\xe5\x06", "ty", "enum@c77fefaea66d"),
                ModelField::new(b"\xb0\x68\x00\x7f\x7f\x6b", "surface_type_name", "option<string>"),
                ModelField::new(b"\x0b\x27\xc1\x58\xfe\xb3", "kind", "enum@0586c0d43bda"),
                ModelField::new(b"\x68\x2a\x77\x7c\x23\x28", "has_default", "boolean"),
                ModelField::new(b"\xc2\xea\x35\x38\x56\xa6", "is_partial_preset", "boolean"),
                ModelField::new(b"\xc5\x7d\x21\xc0\xf9\x5b", "is_mut", "boolean"),
            ],
        ),
        enum_schema(
            b"\x38\xc9\xa9\x84\x58\xb1\x00",
            "incan.checked-publication.CheckedPartialTargetKind",
            vec![
                variant_schema(b"\xc8\x03\x71\x03\x02\xd5", "Function", &[]),
                variant_schema(b"\x7d\x5e\x92\x8d\x2e\xe0", "ModelConstructor", &[]),
                variant_schema(b"\xfd\x19\x84\xcc\x16\xfb", "ClassConstructor", &[]),
                variant_schema(b"\x72\x4d\xfd\x19\xe1\x0b", "NewtypeConstructor", &[]),
                variant_schema(b"\xa4\xd5\x0f\xb8\x54\x03", "Partial", &[]),
                variant_schema(b"\xb7\x64\xcd\xc0\xea\xb7", "Unknown", &[]),
            ],
        ),
        publication_description(
            b"\xfc\x97\x14\xe5\x31\xa2\x00",
            "incan.checked-publication.CheckedOwnershipContract",
            &[
                ModelField::new(b"\x8c\x08\xb3\xc1\xc9\x90", "schema_version", "u32"),
                ModelField::new(b"\x00\xc2\x5d\x63\x01\xa7", "modes", "list<record@8142f42bfa91>"),
                ModelField::new(
                    b"\x30\xaf\xfa\x51\x78\x4a",
                    "result_source",
                    "option<record@7e2a5367d3d7>",
                ),
            ],
        ),
        publication_description(
            b"\x16\x1e\x73\x65\xb4\xf5\x00",
            "incan.checked-publication.CheckedTypeParam",
            &[
                ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "string"),
                ModelField::new(b"\x6b\xa9\x23\x48\x98\xef", "bounds", "list<record@a6586149e947>"),
            ],
        ),
    ]
}
