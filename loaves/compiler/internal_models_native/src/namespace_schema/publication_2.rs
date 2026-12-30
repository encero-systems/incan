//! Typed checked publication descriptions.
use super::{Description, ModelField, enum_schema, publication_description, variant_schema};

/// Return the typed descriptions owned by this publication field group.
pub(super) fn descriptions() -> Vec<Description> {
    vec![
        enum_schema(
            b"\xd3\xa9\xf9\xd7\x60\x18\x00",
            "incan.checked-publication.CheckedParamDefault",
            vec![
                variant_schema(
                    b"\x0b\x5f\x60\x80\x70\xc6",
                    "Int",
                    &[ModelField::new(b"\xcc\x1d\x0d\xe5\xa7\x73", "arg0", "i64")],
                ),
                variant_schema(
                    b"\x1a\x69\x3c\x00\xc4\x0c",
                    "Float",
                    &[ModelField::new(b"\xcc\x1d\x0d\xe5\xa7\x73", "arg0", "fp64")],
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
                    b"\x6f\x20\x2f\x54\xa7\xb2",
                    "List",
                    &[ModelField::new(
                        b"\xcc\x1d\x0d\xe5\xa7\x73",
                        "arg0",
                        "list<enum@d3a9f9d76018>",
                    )],
                ),
                variant_schema(
                    b"\x96\x11\xd3\xd8\x00\xfc",
                    "Dict",
                    &[ModelField::new(
                        b"\xcc\x1d\x0d\xe5\xa7\x73",
                        "arg0",
                        "list<tuple<enum@d3a9f9d76018,enum@d3a9f9d76018>>",
                    )],
                ),
                variant_schema(
                    b"\x4f\x04\x11\xeb\xaa\xd2",
                    "ConstRef",
                    &[ModelField::new(b"\xcc\x1d\x0d\xe5\xa7\x73", "arg0", "list<string>")],
                ),
                variant_schema(
                    b"\xd6\xe6\x45\xb7\xd2\xb2",
                    "Call",
                    &[
                        ModelField::new(b"\xa0\xaf\x9f\x86\x5b\xf6", "path", "list<string>"),
                        ModelField::new(b"\x09\x07\x72\xcf\x40\x68", "args", "list<record@ed109f284858>"),
                        ModelField::new(b"\x1a\x2f\xc2\x6d\xc7\xea", "signature", "option<record@03c861b2e7aa>"),
                    ],
                ),
                variant_schema(
                    b"\x5b\x36\x60\xd0\x20\x9a",
                    "MethodCall",
                    &[
                        ModelField::new(b"\xee\x88\x23\xd9\xd4\xb2", "receiver_path", "list<string>"),
                        ModelField::new(b"\x5b\x7e\x6b\xf2\xdc\x4a", "method", "string"),
                        ModelField::new(b"\x09\x07\x72\xcf\x40\x68", "args", "list<record@ed109f284858>"),
                    ],
                ),
                variant_schema(b"\x54\x32\x46\x58\xe2\xeb", "Unsupported", &[]),
            ],
        ),
        publication_description(
            b"\xc5\x76\x7e\x58\xa1\xc2\x00",
            "incan.checked-publication.CheckedPartialPreset",
            &[
                ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "string"),
                ModelField::new(b"\x4f\x9d\xb7\xf8\xe5\x06", "ty", "enum@c77fefaea66d"),
                ModelField::new(b"\xcd\x42\x40\x4d\x52\xad", "value", "enum@00fae73b73d5"),
            ],
        ),
        publication_description(
            b"\xa6\x58\x61\x49\xe9\x47\x00",
            "incan.checked-publication.CheckedTypeBound",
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
            b"\x5a\x32\x25\xc1\x8d\x5e\x00",
            "incan.checked-publication.CheckedField",
            &[
                ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "string"),
                ModelField::new(b"\x0d\xee\xb8\xfa\x1d\xbb", "canonical", "option<record@28cdd429f7ec>"),
                ModelField::new(b"\x45\xb0\x66\xb7\x9a\x4d", "record_identity", "binary"),
                ModelField::new(b"\xbd\xeb\x90\xf5\x50\x61", "record_canonical", "boolean"),
                ModelField::new(b"\xcd\x45\x7f\x2e\x58\x1d", "renamed_from", "list<string>"),
                ModelField::new(
                    b"\xcf\x5a\x34\xb4\x37\x09",
                    "renamed_from_lifecycle",
                    "option<record@7f6dccb134b0>",
                ),
                ModelField::new(b"\xda\xd0\x8f\x79\x38\xe2", "default_is_empty", "boolean"),
                ModelField::new(b"\x4f\x9d\xb7\xf8\xe5\x06", "ty", "enum@c77fefaea66d"),
                ModelField::new(b"\xb0\x68\x00\x7f\x7f\x6b", "surface_type_name", "option<string>"),
                ModelField::new(b"\x7d\x2f\xb3\xda\x93\xa0", "visibility", "enum@21d0d1615a77"),
                ModelField::new(b"\x68\x2a\x77\x7c\x23\x28", "has_default", "boolean"),
                ModelField::new(b"\x37\xa8\xee\xc1\xce\x19", "default", "option<enum@d3a9f9d76018>"),
                ModelField::new(b"\x1a\x0a\x6a\x36\xca\x0a", "alias", "option<string>"),
                ModelField::new(b"\xc9\x04\x6f\x7a\x37\xad", "description", "option<string>"),
                ModelField::new(
                    b"\x74\x5f\x56\x2a\xc4\x0d",
                    "made_private",
                    "option<record@944708a95b12>",
                ),
            ],
        ),
        publication_description(
            b"\x00\xee\x32\x9c\xf2\x94\x00",
            "incan.checked-publication.CheckedProperty",
            &[
                ModelField::new(b"\x01\xb8\x01\x6f\xdc\xe4", "ownership", "option<record@fc9714e531a2>"),
                ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "string"),
                ModelField::new(b"\x0d\xee\xb8\xfa\x1d\xbb", "canonical", "option<record@28cdd429f7ec>"),
                ModelField::new(b"\x40\x7d\xdf\x95\xec\x74", "return_type", "enum@c77fefaea66d"),
            ],
        ),
        publication_description(
            b"\x0e\x20\xad\x3a\x6d\xf5\x00",
            "incan.checked-publication.CheckedMethod",
            &[
                ModelField::new(
                    b"\xdd\x45\x5b\x3c\xb6\xfd",
                    "read_decorators",
                    "list<record@54b2121ed231>",
                ),
                ModelField::new(b"\x01\xb8\x01\x6f\xdc\xe4", "ownership", "option<record@fc9714e531a2>"),
                ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "string"),
                ModelField::new(b"\x0d\xee\xb8\xfa\x1d\xbb", "canonical", "option<record@28cdd429f7ec>"),
                ModelField::new(b"\x7d\x2f\xb3\xda\x93\xa0", "visibility", "enum@21d0d1615a77"),
                ModelField::new(b"\x2a\x7e\x64\x03\x5b\x19", "alias_of", "option<string>"),
                ModelField::new(b"\x75\xe7\xe9\xde\xad\x7e", "type_params", "list<record@161e7365b4f5>"),
                ModelField::new(
                    b"\xd7\x3a\xe8\xbf\xc3\x9e",
                    "owner_type_param_bounds",
                    "list<record@161e7365b4f5>",
                ),
                ModelField::new(b"\x81\xba\xe8\x76\xb7\x05", "receiver", "option<enum@cf678a18fcc5>"),
                ModelField::new(b"\xa2\x0b\x52\xfa\xe5\x7c", "params", "list<record@b01e83de1e85>"),
                ModelField::new(
                    b"\x8b\x48\x0a\x8f\x3d\x52",
                    "param_defaults",
                    "list<option<enum@d3a9f9d76018>>",
                ),
                ModelField::new(b"\x40\x7d\xdf\x95\xec\x74", "return_type", "enum@c77fefaea66d"),
                ModelField::new(b"\x4e\x13\xcb\x86\xec\x33", "is_async", "boolean"),
                ModelField::new(b"\x44\xaa\x6c\xc3\x56\x75", "has_body", "boolean"),
                ModelField::new(
                    b"\x74\x5f\x56\x2a\xc4\x0d",
                    "made_private",
                    "option<record@944708a95b12>",
                ),
            ],
        ),
        enum_schema(
            b"\x6a\xca\x44\xd3\xb1\xc9\x00",
            "incan.checked-publication.ValueEnumBacking",
            vec![
                variant_schema(b"\x80\x84\xa5\x1b\x3c\x64", "Str", &[]),
                variant_schema(b"\x0b\x5f\x60\x80\x70\xc6", "Int", &[]),
            ],
        ),
        publication_description(
            b"\xa7\xc8\xe5\xd0\x26\xb9\x00",
            "incan.checked-publication.CheckedEnumVariant",
            &[
                ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "string"),
                ModelField::new(b"\x0d\xee\xb8\xfa\x1d\xbb", "canonical", "option<record@28cdd429f7ec>"),
                ModelField::new(b"\xbf\xe5\xd6\x97\x16\x2d", "fields", "list<enum@c77fefaea66d>"),
                ModelField::new(b"\xcd\x42\x40\x4d\x52\xad", "value", "option<enum@5206b6e17230>"),
            ],
        ),
        publication_description(
            b"\xd5\xd9\xfe\x1f\x19\xda\x00",
            "incan.checked-publication.CheckedEnumVariantAlias",
            &[
                ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "string"),
                ModelField::new(b"\x34\xa0\x40\x05\xbc\xaf", "target", "string"),
            ],
        ),
        publication_description(
            b"\xa1\xb4\x68\x9a\xd2\xcd\x00",
            "incan.checked-publication.NewtypePrimitiveConstraint",
            &[
                ModelField::new(b"\x2c\x70\xe1\x2b\x7a\x06", "key", "enum@5499e2fbc772"),
                ModelField::new(b"\xcd\x42\x40\x4d\x52\xad", "value", "i64"),
                ModelField::new(b"\xa5\xfd\xb3\x0d\x22\xd6", "repr", "string"),
                ModelField::new(b"\x55\x25\x9f\x78\x18\x83", "check_known_values", "boolean"),
            ],
        ),
        publication_description(
            b"\x3c\x31\xeb\x59\x86\x5c\x00",
            "incan.checked-publication.CheckedRegistryDictEntry",
            &[
                ModelField::new(b"\x2c\x70\xe1\x2b\x7a\x06", "key", "enum@4e7a59276159"),
                ModelField::new(b"\xcd\x42\x40\x4d\x52\xad", "value", "enum@4e7a59276159"),
            ],
        ),
        publication_description(
            b"\x3d\x70\x6f\x87\xc2\x31\x00",
            "incan.checked-publication.CheckedRegistryModelField",
            &[
                ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "string"),
                ModelField::new(b"\xcd\x42\x40\x4d\x52\xad", "value", "enum@4e7a59276159"),
            ],
        ),
        enum_schema(
            b"\x73\x69\xec\xb9\xba\xaf\x00",
            "incan.checked-publication.RegistryValueType",
            vec![
                variant_schema(
                    b"\x28\x76\x81\x4b\xd7\x3a",
                    "Integer",
                    &[ModelField::new(b"\xcc\x1d\x0d\xe5\xa7\x73", "arg0", "string")],
                ),
                variant_schema(
                    b"\x2c\x1b\x88\x62\xe0\x40",
                    "PointerInteger",
                    &[ModelField::new(b"\xcc\x1d\x0d\xe5\xa7\x73", "arg0", "boolean")],
                ),
                variant_schema(
                    b"\x1a\x69\x3c\x00\xc4\x0c",
                    "Float",
                    &[ModelField::new(b"\xcc\x1d\x0d\xe5\xa7\x73", "arg0", "string")],
                ),
                variant_schema(b"\xa0\x66\xff\x92\x10\x96", "Boolean", &[]),
                variant_schema(b"\x71\x98\x8c\x4d\x8e\x08", "Text", &[]),
                variant_schema(b"\x0f\x41\x56\x17\xca\x24", "FrozenText", &[]),
                variant_schema(b"\x4d\x80\x00\x30\x1f\xcc", "Bytes", &[]),
                variant_schema(b"\xa5\x1a\x55\xd1\x3b\xee", "FrozenBytes", &[]),
                variant_schema(b"\x4e\x54\x59\x60\xf1\xbf", "Unit", &[]),
                variant_schema(
                    b"\xeb\x90\x0d\x77\x64\xd0",
                    "TypeToken",
                    &[ModelField::new(b"\xcc\x1d\x0d\xe5\xa7\x73", "arg0", "string")],
                ),
                variant_schema(
                    b"\x54\x10\x8d\xaf\xaa\xc5",
                    "Enum",
                    &[ModelField::new(b"\xcc\x1d\x0d\xe5\xa7\x73", "arg0", "string")],
                ),
                variant_schema(
                    b"\x45\xaa\xac\xba\x7e\xa1",
                    "Option",
                    &[ModelField::new(
                        b"\xcc\x1d\x0d\xe5\xa7\x73",
                        "arg0",
                        "enum@7369ecb9baaf",
                    )],
                ),
                variant_schema(
                    b"\x6f\x20\x2f\x54\xa7\xb2",
                    "List",
                    &[ModelField::new(
                        b"\xcc\x1d\x0d\xe5\xa7\x73",
                        "arg0",
                        "enum@7369ecb9baaf",
                    )],
                ),
                variant_schema(
                    b"\x96\x11\xd3\xd8\x00\xfc",
                    "Dict",
                    &[
                        ModelField::new(b"\xcc\x1d\x0d\xe5\xa7\x73", "arg0", "enum@7369ecb9baaf"),
                        ModelField::new(b"\x84\xff\x87\x3b\xc5\x1d", "arg1", "enum@7369ecb9baaf"),
                    ],
                ),
                variant_schema(
                    b"\x2e\x7e\x82\x4e\x59\x50",
                    "Newtype",
                    &[
                        ModelField::new(b"\xcc\x1d\x0d\xe5\xa7\x73", "arg0", "string"),
                        ModelField::new(b"\x84\xff\x87\x3b\xc5\x1d", "arg1", "enum@7369ecb9baaf"),
                    ],
                ),
                variant_schema(
                    b"\x5e\x2c\x61\x4c\x23\xf0",
                    "Model",
                    &[
                        ModelField::new(b"\xcc\x1d\x0d\xe5\xa7\x73", "arg0", "string"),
                        ModelField::new(b"\x84\xff\x87\x3b\xc5\x1d", "arg1", "list<record@27e27a39c28a>"),
                    ],
                ),
            ],
        ),
        enum_schema(
            b"\x05\x86\xc0\xd4\x3b\xda\x00",
            "incan.checked-publication.ParamKind",
            vec![
                variant_schema(b"\xa7\x24\x8e\xeb\x45\xeb", "Normal", &[]),
                variant_schema(b"\xed\xe4\x21\xe1\x68\xfb", "RestPositional", &[]),
                variant_schema(b"\xff\xad\x05\x37\x44\x21", "RestKeyword", &[]),
                variant_schema(b"\x2a\x3c\xdf\x89\xa8\x27", "PositionalOnly", &[]),
                variant_schema(b"\xb1\xe2\x20\x79\xbb\x0c", "KeywordOnly", &[]),
            ],
        ),
        publication_description(
            b"\x81\x42\xf4\x2b\xfa\x91\x00",
            "incan.checked-publication.CheckedAccessMode",
            &[
                ModelField::new(b"\xe6\x42\xb1\x29\x01\xa6", "mode", "enum@f3f860857e6c"),
                ModelField::new(b"\x69\x85\xca\x1f\x4d\xaa", "component", "record@fb497dd98dfa"),
                ModelField::new(b"\x34\x2c\x8c\x61\xe6\x79", "underlying", "enum@c77fefaea66d"),
            ],
        ),
        publication_description(
            b"\x7e\x2a\x53\x67\xd3\xd7\x00",
            "incan.checked-publication.CheckedResultDependency",
            &[
                ModelField::new(b"\x65\x58\x83\x83\x31\xb7", "slot", "enum@c1d24d183cca"),
                ModelField::new(b"\xbf\xe5\xd6\x97\x16\x2d", "fields", "list<record@28cdd429f7ec>"),
                ModelField::new(b"\xee\x3c\x65\xb5\xc7\xf4", "aggregate", "boolean"),
            ],
        ),
    ]
}
