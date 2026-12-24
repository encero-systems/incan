//! Typed checked publication descriptions.
use super::{Description, ModelField, enum_schema, publication_description, variant_schema};

/// Return the typed descriptions owned by this publication field group.
pub(super) fn descriptions() -> Vec<Description> {
    vec![
        publication_description(
            b"\xed\x10\x9f\x28\x48\x58\x00",
            "incan.checked-publication.CheckedParamDefaultArg",
            &[
                ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "option<string>"),
                ModelField::new(b"\xcd\x42\x40\x4d\x52\xad", "value", "enum@d3a9f9d76018"),
            ],
        ),
        publication_description(
            b"\x03\xc8\x61\xb2\xe7\xaa\x00",
            "incan.checked-publication.CheckedParamDefaultCallSignature",
            &[
                ModelField::new(b"\xa2\x0b\x52\xfa\xe5\x7c", "params", "list<record@b01e83de1e85>"),
                ModelField::new(b"\x40\x7d\xdf\x95\xec\x74", "return_type", "enum@c77fefaea66d"),
            ],
        ),
        enum_schema(
            b"\x00\xfa\xe7\x3b\x73\xd5\x00",
            "incan.checked-publication.CheckedPresetValue",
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
                        "list<enum@00fae73b73d5>",
                    )],
                ),
                variant_schema(
                    b"\xb6\xf6\xf3\xad\x07\xb3",
                    "Set",
                    &[ModelField::new(
                        b"\xcc\x1d\x0d\xe5\xa7\x73",
                        "arg0",
                        "list<enum@00fae73b73d5>",
                    )],
                ),
                variant_schema(
                    b"\xf1\x36\xee\x78\xc3\x3b",
                    "Tuple",
                    &[ModelField::new(
                        b"\xcc\x1d\x0d\xe5\xa7\x73",
                        "arg0",
                        "list<enum@00fae73b73d5>",
                    )],
                ),
                variant_schema(
                    b"\x96\x11\xd3\xd8\x00\xfc",
                    "Dict",
                    &[ModelField::new(
                        b"\xcc\x1d\x0d\xe5\xa7\x73",
                        "arg0",
                        "list<tuple<enum@00fae73b73d5,enum@00fae73b73d5>>",
                    )],
                ),
                variant_schema(
                    b"\x4f\x04\x11\xeb\xaa\xd2",
                    "ConstRef",
                    &[ModelField::new(b"\xcc\x1d\x0d\xe5\xa7\x73", "arg0", "list<string>")],
                ),
                variant_schema(
                    b"\xa5\xd9\x17\x8b\xbe\x92",
                    "ModelLiteral",
                    &[
                        ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "string"),
                        ModelField::new(
                            b"\xbf\xe5\xd6\x97\x16\x2d",
                            "fields",
                            "list<tuple<string,enum@00fae73b73d5>>",
                        ),
                    ],
                ),
                variant_schema(b"\x54\x32\x46\x58\xe2\xeb", "Unsupported", &[]),
            ],
        ),
        publication_description(
            b"\x7a\xff\xb8\xba\x07\xaf\x00",
            "incan.checked-publication.ImplementationTypeParamInfo",
            &[
                ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "string"),
                ModelField::new(b"\x6b\xa9\x23\x48\x98\xef", "bounds", "list<record@0c44c1befdd2>"),
            ],
        ),
        enum_schema(
            b"\x21\xd0\xd1\x61\x5a\x77\x00",
            "incan.checked-publication.Visibility",
            vec![
                variant_schema(b"\xc6\x3e\xb6\x72\x0c\x6e", "Private", &[]),
                variant_schema(b"\x59\x19\x35\xb1\x5b\x1c", "Public", &[]),
            ],
        ),
        publication_description(
            b"\x94\x47\x08\xa9\x5b\x12\x00",
            "incan.checked-publication.MadePrivateInfo",
            &[
                ModelField::new(b"\x6b\x5a\x3d\xed\x01\x6a", "since", "option<string>"),
                ModelField::new(b"\xf3\x43\x3e\xc5\x56\xe6", "retire_in", "option<string>"),
                ModelField::new(b"\xab\x53\x0a\x13\xe4\x59", "message", "option<string>"),
                ModelField::new(b"\xa7\xe2\xd2\x6e\x8d\x15", "by", "option<string>"),
                ModelField::new(b"\x4a\x50\x28\x46\xd0\x70", "issue", "option<string>"),
                ModelField::new(b"\x95\x71\x3e\x9c\xbd\xd1", "replacement", "option<string>"),
            ],
        ),
        publication_description(
            b"\x54\xb2\x12\x1e\xd2\x31\x00",
            "incan.checked-publication.MethodReadDecorator",
            &[
                ModelField::new(b"\x34\xa0\x40\x05\xbc\xaf", "target", "record@28cdd429f7ec"),
                ModelField::new(b"\x90\x45\xae\xd7\xe1\x9c", "result_dependency", "list<option<u64>>"),
                ModelField::new(b"\x09\xba\x95\xab\xc8\x06", "type_arguments", "list<enum@c77fefaea66d>"),
                ModelField::new(b"\xf6\xa2\x14\xf7\xa5\xfc", "result", "enum@c77fefaea66d"),
            ],
        ),
        enum_schema(
            b"\xcf\x67\x8a\x18\xfc\xc5\x00",
            "incan.checked-publication.Receiver",
            vec![
                variant_schema(b"\x1e\x40\x8d\xc2\x74\x22", "Immutable", &[]),
                variant_schema(b"\xa0\xba\x6d\x8a\x37\x4a", "Mutable", &[]),
            ],
        ),
        enum_schema(
            b"\x52\x06\xb6\xe1\x72\x30\x00",
            "incan.checked-publication.ValueEnumValue",
            vec![
                variant_schema(
                    b"\x80\x84\xa5\x1b\x3c\x64",
                    "Str",
                    &[ModelField::new(b"\xcc\x1d\x0d\xe5\xa7\x73", "arg0", "string")],
                ),
                variant_schema(
                    b"\x0b\x5f\x60\x80\x70\xc6",
                    "Int",
                    &[ModelField::new(b"\xcc\x1d\x0d\xe5\xa7\x73", "arg0", "i64")],
                ),
            ],
        ),
        enum_schema(
            b"\x54\x99\xe2\xfb\xc7\x72\x00",
            "incan.checked-publication.TypeConstraintKey",
            vec![
                variant_schema(b"\x95\x4e\xdb\xbc\x5f\x5c", "Ge", &[]),
                variant_schema(b"\x12\xb5\xd5\x58\xbc\xfd", "Gt", &[]),
                variant_schema(b"\xa2\xfb\xc7\x54\xb9\xee", "Le", &[]),
                variant_schema(b"\xc2\x8e\x01\xd0\x9a\xdf", "Lt", &[]),
            ],
        ),
        publication_description(
            b"\x27\xe2\x7a\x39\xc2\x8a\x00",
            "incan.checked-publication.RegistryValueField",
            &[
                ModelField::new(b"\x68\x9f\x6a\x62\x73\x84", "identity", "binary"),
                ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "string"),
                ModelField::new(b"\x4f\x9d\xb7\xf8\xe5\x06", "ty", "enum@7369ecb9baaf"),
            ],
        ),
        publication_description(
            b"\x0c\x44\xc1\xbe\xfd\xd2\x00",
            "incan.checked-publication.ImplementationTraitBoundInfo",
            &[
                ModelField::new(b"\xaf\x70\xee\xf6\x56\x07", "trait_path", "string"),
                ModelField::new(b"\xb0\x6b\xd0\xa0\xbb\xa8", "type_args", "list<enum@c77fefaea66d>"),
                ModelField::new(
                    b"\xee\xaa\x8f\x65\x6b\x2b",
                    "associated_types",
                    "list<tuple<string,enum@c77fefaea66d>>",
                ),
                ModelField::new(b"\x18\x1f\xdd\x46\xfc\x4a", "origin", "enum@7c87030a8cdf"),
            ],
        ),
        enum_schema(
            b"\x7c\x87\x03\x0a\x8c\xdf\x00",
            "incan.checked-publication.ImplementationTraitBoundOriginInfo",
            vec![
                variant_schema(b"\xef\x66\x91\x54\x5d\x2c", "Standard", &[]),
                variant_schema(b"\xed\x98\x49\x10\x39\x30", "RustCapability", &[]),
                variant_schema(b"\xee\x5b\xff\x56\x22\x6d", "SourceCallable", &[]),
            ],
        ),
        publication_description(
            b"\x5c\x7a\xdd\xdd\x96\x35\x00",
            "incan.checked-publication.MadePrivateTypeExport",
            &[
                ModelField::new(b"\x81\x51\x94\x99\x5b\xb8", "module_path", "list<string>"),
                ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "string"),
                ModelField::new(b"facts_", "facts", "record@aeee71bb1d3f"),
            ],
        ),
        enum_schema(
            b"\x3e\xda\x74\xfc\xe3\xc1\x00",
            "incan.checked-publication.AbiV0RuntimeRequirement",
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
