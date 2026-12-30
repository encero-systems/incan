//! Checked declarations and install authority in the typed Loaf install row.

use std::sync::LazyLock;

use internal_models_bindings::Description;

use crate::callable_schema::shape_function_export;
use crate::crumb_rows::{ModelField, model_description};
use crate::library_typed_row::{TypedArchiveRow, TypedLibraryProjection};
use crate::namespace_rows::NamespaceAtom;
use crate::plan_wire_rows::{enum_schema, variant_schema};

static ARCHIVE: LazyLock<Result<TypedArchiveRow, String>> =
    LazyLock::new(|| TypedArchiveRow::prepare(b"libins\0", b"instal", "compiler.library.install/2", "install"));
static PROJECTION: LazyLock<Result<TypedLibraryProjection, String>> = LazyLock::new(|| {
    let mut schemas = crate::namespace_schema::library_signature_descriptions(false);
    schemas.push(shape_function_export(true));
    schemas.extend(descriptions());
    TypedLibraryProjection::prepare(ROOT, &schemas, "Loaf install record")
});

/// Bind the typed install family without materializing its record or its closed type dictionary.
pub fn schema() -> Result<(&'static [u8], &'static [u8]), String> {
    Ok(ARCHIVE.as_ref().map_err(Clone::clone)?.schema())
}

/// Write the install authority and checked declarations in one addressed record.
pub fn encode(value: &NamespaceAtom) -> Result<Vec<u8>, String> {
    let body = PROJECTION.as_ref().map_err(Clone::clone)?.encode_checked(value)?;
    ARCHIVE.as_ref().map_err(Clone::clone)?.encode(body)
}

/// Restore exactly the typed install form. The caller retains the predecessor's ordinary domain reader.
pub fn decode(bytes: &[u8]) -> Result<Option<NamespaceAtom>, String> {
    ARCHIVE
        .as_ref()
        .map_err(Clone::clone)?
        .decode(bytes)?
        .map(|body| PROJECTION.as_ref().map_err(Clone::clone)?.decode(&body))
        .transpose()
}

const ROOT: &[u8] = b"\x90\x95\x86\x1e\x2f\x9d\x00";

/// Close the install model over the same types, parameters, and identities used by checked namespaces.
fn descriptions() -> Vec<Description> {
    install_root_descriptions()
        .into_iter()
        .chain(installed_declaration_descriptions())
        .chain(install_kind_descriptions())
        .collect()
}

/// Describe the install envelope, the Loaf root, and its canonical type inventory.
fn install_root_descriptions() -> [Description; 4] {
    [
        model_description(
            ROOT,
            "library_install.InstallRecord",
            &[
                ModelField::new(b"\x70\xce\x87\x1f\x8a\x3d", "record", "record@1753208fb9e2"),
                ModelField::new(b"\x31\xf1\x2d\x53\x81\x29", "path_lookup_digest", "binary"),
                ModelField::new(b"\x04\xd2\xc1\xfc\xb1\x3f", "indexed_rust_reexports", "boolean"),
                ModelField::new(
                    b"\x98\xba\x9b\x9d\x1e\x8c",
                    "rust_reexport_manifest_format",
                    "option<u32>",
                ),
            ],
        ),
        model_description(
            b"\x17\x53\x20\x8f\xb9\xe2\x00",
            "library_install.LoafInstallRecord",
            &[
                ModelField::new(b"\xdf\x0a\xd6\xe4\x38\x80", "schema", "u32"),
                ModelField::new(
                    b"\xf0\xcd\xd5\x79\xff\x40",
                    "canonical_types",
                    "list<record@8d40879ab56f>",
                ),
                ModelField::new(b"\xbd\x17\x17\x8f\x5a\xf8", "root_exports", "record@a943184ea5f9"),
                ModelField::new(b"\x18\xfe\xb6\x2b\x62\x36", "type_origins", "list<record@4b2b68504951>"),
                ModelField::new(b"\xfb\xc6\xc1\xd4\xc3\xb6", "modules", "list<record@78cd4bc1fe83>"),
                ModelField::new(b"\x85\x6a\xfa\xb6\xa1\x53", "identity_graph", "record@b5d583804947"),
                ModelField::new(b"\xd6\xdb\x8c\xf2\xde\xee", "export_kinds", "list<record@0b3ebe7e1773>"),
                ModelField::new(b"\x19\x45\x9a\x61\xf7\xd5", "aliases", "list<record@f266f3d42e2a>"),
                ModelField::new(
                    b"\x88\xa0\x49\x6b\x44\x0b",
                    "nested_layouts",
                    "list<record@d8006613ca14>",
                ),
            ],
        ),
        model_description(
            b"\xa9\x43\x18\x4e\xa5\xf9\x00",
            "library_install.InstallRootExports",
            &[
                ModelField::new(b"\x8e\xdc\xc2\x6c\x0f\x6c", "models", "list<string>"),
                ModelField::new(b"\x7b\x3b\xb6\xb0\x22\x10", "classes", "list<string>"),
                ModelField::new(b"\xc2\xb2\x10\xb6\x53\x9a", "enums", "list<string>"),
                ModelField::new(b"\x0e\xb7\xb8\xb0\x5d\x63", "newtypes", "list<string>"),
                ModelField::new(b"\x9e\x27\x94\x08\x61\xd7", "traits", "list<string>"),
            ],
        ),
        model_description(
            b"\x8d\x40\x87\x9a\xb5\x6f\x00",
            "library_install.InstallCanonicalType",
            &[
                ModelField::new(b"\xac\x85\x0e\x08\x13\xc8", "public_name", "string"),
                ModelField::new(b"\x85\x7d\xc6\xeb\xc7\xd2", "source_path", "list<string>"),
                ModelField::new(b"\x0d\xee\xb8\xfa\x1d\xbb", "canonical", "option<record@f1bb070a87e5>"),
            ],
        ),
    ]
}

/// Describe the module and declaration entries and the identity information they reference.
fn installed_declaration_descriptions() -> [Description; 8] {
    [
        model_description(
            b"\x78\xcd\x4b\xc1\xfe\x83\x00",
            "library_install.InstallModule",
            &[
                ModelField::new(b"\x81\x51\x94\x99\x5b\xb8", "module_path", "list<string>"),
                ModelField::new(b"\x35\xe2\xc3\xde\x69\x80", "declarations", "list<record@a65ba6546ce2>"),
                ModelField::new(
                    b"\x4c\x01\xd6\xe1\x24\xfe",
                    "type_scope",
                    "map<string,record@4863beac96fd>",
                ),
            ],
        ),
        model_description(
            b"\x48\x63\xbe\xac\x96\xfd\x00",
            "library_install.InstallScopeTarget",
            &[
                ModelField::new(b"\x12\x09\x70\xd8\x12\x83", "module", "list<string>"),
                ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "string"),
            ],
        ),
        model_description(
            b"\xa6\x5b\xa6\x54\x6c\xe2\x00",
            "library_install.InstallDeclaration",
            &[
                ModelField::new(b"\x5a\x45\x24\x59\x50\x3b", "position", "u64"),
                ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "string"),
                ModelField::new(b"\x0b\x27\xc1\x58\xfe\xb3", "kind", "enum@209264c6e535"),
                ModelField::new(b"\x0d\xee\xb8\xfa\x1d\xbb", "canonical", "option<record@f1bb070a87e5>"),
                ModelField::new(b"\x97\x62\x25\x92\xf9\xd9", "alias_target", "option<enum@20bf1c617420>"),
                ModelField::new(b"\x75\xe7\xe9\xde\xad\x7e", "type_params", "list<record@80549e0eb490>"),
            ],
        ),
        model_description(
            b"\x0b\x3e\xbe\x7e\x17\x73\x00",
            "library_install.InstallNamedExport",
            &[
                ModelField::new(b"\xac\x85\x0e\x08\x13\xc8", "public_name", "string"),
                ModelField::new(b"\x0b\x27\xc1\x58\xfe\xb3", "kind", "option<enum@f9832bf3f453>"),
            ],
        ),
        model_description(
            b"\xd8\x00\x66\x13\xca\x14\x00",
            "library_install.InstallNestedLayout",
            &[
                ModelField::new(b"\x85\x7d\xc6\xeb\xc7\xd2", "source_path", "list<string>"),
                ModelField::new(b"\x0b\x27\xc1\x58\xfe\xb3", "kind", "enum@e90384816612"),
            ],
        ),
        shape_identity_graph(),
        shape_export_identity(),
        model_description(
            b"\xf2\x66\xf3\xd4\x2e\x2a\x00",
            "library_install.AliasExport",
            &[
                ModelField::new(b"\x82\xa3\x53\x7f\xf0\xdb", "name", "string"),
                ModelField::new(b"\xab\x80\x1b\xe6\x56\xe0", "target_path", "list<string>"),
                ModelField::new(
                    b"\x99\x5c\x29\x0c\xb5\x9e",
                    "projected_function",
                    "option<record@bc0afdf0b3ec>",
                ),
                ModelField::new(
                    b"\xf7\xea\x57\x60\x4f\x28",
                    "projected_type",
                    "option<enum@20bf1c617420>",
                ),
            ],
        ),
    ]
}

/// Describe the install and export kinds in their original schema order.
fn install_kind_descriptions() -> [Description; 5] {
    [
        enum_schema(
            b"\xf9\x83\x2b\xf3\xf4\x53\x00",
            "library_install.InstallExportKind",
            vec![
                variant_schema(b"\xb1\x9e\x02\xe9\x50\x2b", "Alias", &[]),
                variant_schema(b"\x5e\x2c\x61\x4c\x23\xf0", "Model", &[]),
                variant_schema(b"\x4f\x3a\x9b\xd0\x03\x97", "Class", &[]),
                variant_schema(b"\xc8\x03\x71\x03\x02\xd5", "Function", &[]),
                variant_schema(b"\xa4\xd5\x0f\xb8\x54\x03", "Partial", &[]),
                variant_schema(b"\x28\xe3\xe4\x79\xe0\x87", "Trait", &[]),
                variant_schema(b"\x54\x10\x8d\xaf\xaa\xc5", "Enum", &[]),
                variant_schema(b"\x9d\x4b\xc1\x57\xf2\x52", "EnumVariant", &[]),
                variant_schema(b"\x6b\x9d\x65\x54\x6f\xf3", "TypeAlias", &[]),
                variant_schema(b"\x2e\x7e\x82\x4e\x59\x50", "Newtype", &[]),
                variant_schema(b"\x10\x71\xe7\xae\x66\xc8", "Const", &[]),
                variant_schema(b"\x1d\x2c\x73\xdc\x01\xf2", "Static", &[]),
            ],
        ),
        enum_schema(
            b"\x20\x92\x64\xc6\xe5\x35\x00",
            "library_install.InstallDeclarationKind",
            vec![
                variant_schema(b"\x5e\x2c\x61\x4c\x23\xf0", "Model", &[]),
                variant_schema(b"\x4f\x3a\x9b\xd0\x03\x97", "Class", &[]),
                variant_schema(b"\x54\x10\x8d\xaf\xaa\xc5", "Enum", &[]),
                variant_schema(b"\x2e\x7e\x82\x4e\x59\x50", "Newtype", &[]),
                variant_schema(b"\x6b\x9d\x65\x54\x6f\xf3", "TypeAlias", &[]),
                variant_schema(b"\x28\xe3\xe4\x79\xe0\x87", "Trait", &[]),
            ],
        ),
        enum_schema(
            b"\xe9\x03\x84\x81\x66\x12\x00",
            "library_install.InstallNestedLayoutKind",
            vec![
                variant_schema(b"\x1b\x9f\xfa\x43\x80\x66", "Nominal", &[]),
                variant_schema(b"\x6b\x9d\x65\x54\x6f\xf3", "TypeAlias", &[]),
                variant_schema(
                    b"\x99\x49\x8a\x5f\x4b\xea",
                    "Forwarded",
                    &[ModelField::new(
                        b"\xcc\x1d\x0d\xe5\xa7\x73",
                        "arg0",
                        "enum@20bf1c617420",
                    )],
                ),
            ],
        ),
        shape_export_kind(),
        shape_export_projection(),
    ]
}

/// Reuse the install record's identity graph in the checked contract.
pub(crate) fn identity_graph_descriptions() -> Vec<Description> {
    vec![
        shape_identity_graph(),
        shape_export_identity(),
        shape_export_kind(),
        shape_export_projection(),
    ]
}

/// Describe the checked LibraryIdentityGraph also selected by the library contract.
fn shape_identity_graph() -> Description {
    model_description(
        b"\xb5\xd5\x83\x80\x49\x47\x00",
        "library_install.LibraryIdentityGraph",
        &[
            ModelField::new(b"\x8c\x08\xb3\xc1\xc9\x90", "schema_version", "u32"),
            ModelField::new(b"\x4b\x4e\x49\xdd\x2d\xe5", "exports", "list<record@1cd4d01725a8>"),
        ],
    )
}

/// Describe the checked ExportIdentity also selected by the library contract.
fn shape_export_identity() -> Description {
    model_description(
        b"\x1c\xd4\xd0\x17\x25\xa8\x00",
        "library_install.ExportIdentity",
        &[
            ModelField::new(b"\xac\x85\x0e\x08\x13\xc8", "public_name", "string"),
            ModelField::new(b"\x6e\xbb\x96\x47\x7a\xd9", "public_path", "list<string>"),
            ModelField::new(b"\x85\x7d\xc6\xeb\xc7\xd2", "source_path", "list<string>"),
            ModelField::new(b"\x0b\x27\xc1\x58\xfe\xb3", "kind", "enum@37a88ff04758"),
            ModelField::new(b"\x1b\x25\x0e\xa1\x99\xbe", "projection", "enum@31b55c768d82"),
            ModelField::new(b"\x0d\xee\xb8\xfa\x1d\xbb", "canonical", "option<record@f1bb070a87e5>"),
            ModelField::new(b"\x01\xb4\xfe\x29\x85\xfb", "source_signature", "option<string>"),
        ],
    )
}

/// Describe the checked ExportIdentityKind also selected by the library contract.
fn shape_export_kind() -> Description {
    enum_schema(
        b"\x37\xa8\x8f\xf0\x47\x58\x00",
        "library_install.ExportIdentityKind",
        vec![
            variant_schema(b"\xc8\x03\x71\x03\x02\xd5", "Function", &[]),
            variant_schema(b"\xa4\xd5\x0f\xb8\x54\x03", "Partial", &[]),
            variant_schema(b"\xb1\x9e\x02\xe9\x50\x2b", "Alias", &[]),
            variant_schema(b"\x6b\x9d\x65\x54\x6f\xf3", "TypeAlias", &[]),
            variant_schema(b"\x5e\x2c\x61\x4c\x23\xf0", "Model", &[]),
            variant_schema(b"\x4f\x3a\x9b\xd0\x03\x97", "Class", &[]),
            variant_schema(b"\x28\xe3\xe4\x79\xe0\x87", "Trait", &[]),
            variant_schema(b"\x54\x10\x8d\xaf\xaa\xc5", "Enum", &[]),
            variant_schema(b"\x2e\x7e\x82\x4e\x59\x50", "Newtype", &[]),
            variant_schema(b"\x10\x71\xe7\xae\x66\xc8", "Const", &[]),
            variant_schema(b"\x1d\x2c\x73\xdc\x01\xf2", "Static", &[]),
        ],
    )
}

/// Describe the checked ExportIdentityProjection also selected by the library contract.
fn shape_export_projection() -> Description {
    enum_schema(
        b"\x31\xb5\x5c\x76\x8d\x82\x00",
        "library_install.ExportIdentityProjection",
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
                    ModelField::new(b"\xc6\x63\xf7\xf6\x0c\x47", "target_kind", "enum@73f5c6309ed9"),
                ],
            ),
        ],
    )
}

/// Borrow the registered current root and its exact description for publication field-index admission.
pub(crate) fn publication_model() -> Result<(&'static [u8], &'static Description), String> {
    Ok(ARCHIVE.as_ref().map_err(Clone::clone)?.publication_model())
}
