//! The typed namespace root, including producer-owned structural constants and their refusal provenance.

use super::{
    Description, ModelField, NAMESPACE_MODULE_NAME, NAMESPACE_MODULE_PATH, NAMESPACE_SCHEMA, PACKAGE_PATHS,
    PUBLICATION_INPUTS, REGISTRY_SUBJECTS, namespace_root,
};

/// Include publication only in namespace frames; ordinary library signatures keep their existing dictionary.
/// Registry subjects remain conditional on the namespace's public registry contributions.
pub(crate) fn checked_namespace_interface_description(registries: bool, publication: bool) -> Description {
    let mut fields = vec![
        ModelField::new(NAMESPACE_SCHEMA, "schema", "u32"),
        ModelField::new(NAMESPACE_MODULE_NAME, "module_name", "string"),
        ModelField::new(NAMESPACE_MODULE_PATH, "module_path", "list<string>"),
        ModelField::new(b"\x14\xc2\x52\x9e\xb4\x49", "api", "record@3ba324839c88"),
        ModelField::new(
            b"\x13\xc7\x35\x13\x60\xf0",
            "identities",
            "map<string,record@28cdd429f7ec>",
        ),
        ModelField::new(
            b"\x17\x37\x3c\xa1\xc7\x63",
            "members",
            "map<string,record@6a5290805847>",
        ),
        ModelField::new(
            b"\x6d\x7c\x78\x90\xae\xf6",
            "constructor_defaults",
            "list<tuple<record@28cdd429f7ec,list<option<enum@154e90b7aa31>>>>",
        ),
        ModelField::new(
            b"\xad\xa3\x6c\x1b\xf6\x64",
            "private_borrows",
            "map<string,record@468af221f671>",
        ),
        ModelField::new(
            b"\x04\x3a\x98\x79\x96\x75",
            "nominal_scope",
            "map<string,record@28cdd429f7ec>",
        ),
        ModelField::new(b"\x81\xb5\x3d\x1a\xc8\x77", "provider_carriers", "option<list<string>>"),
        ModelField::new(b"\x91\x72\x25\x88\xbb\x63", "compiled_libraries", "list<string>"),
        ModelField::new(
            b"\xf6\x0c\x79\xee\x37\x14",
            "compiled_providers",
            "list<record@9779a056d087>",
        ),
        ModelField::new(
            b"\x16\x79\x6a\x34\x8a\xef",
            "compiled_types",
            "map<string,record@488634673770>",
        ),
    ];
    if publication {
        fields.extend([
            ModelField::new(
                b"\x34\xa8\x40\x6c\x59\xc8",
                "structural_consts",
                "map<string,enum@96174e8f8bbc>",
            ),
            ModelField::new(b"\xa3\x1d\xa7\x7f\xd9\x03", "const_refusals", "map<string,string>"),
            ModelField::new(b"\xd5\xb4\x63\x99\x3c\x67", "const_witness", "binary"),
        ]);
    }
    if publication {
        fields.push(ModelField::non_canonical(
            PUBLICATION_INPUTS,
            "publication_inputs",
            "option<record@00cfd3607d6a>",
        ));
    }
    if publication {
        fields.push(ModelField::non_canonical(
            b"\x3f\x66\x20\x04\xcb\x46",
            "publication",
            "option<binary>",
        ));
    }
    if registries {
        fields.push(ModelField::new(
            b"\x25\x8f\xb4\x24\x05\xb7",
            "registry_subjects",
            "list<tuple<string,list<u32>>>",
        ));
    }
    if publication {
        fields.push(ModelField::new(
            PACKAGE_PATHS,
            "package_paths",
            "list<record@4354dbcc30e7>",
        ));
    }
    crate::crumb_rows::model_description_with(
        &namespace_root(),
        "checked_namespace.CheckedNamespaceInterface",
        &fields,
        |field| {
            let absence = if field.identity == REGISTRY_SUBJECTS.to_be_bytes()[2..] {
                "empty"
            } else {
                "required"
            };
            crate::crumb_rows::description_field_with_absence(field, absence)
        },
    )
}
