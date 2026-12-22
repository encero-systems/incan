//! Project the Loaf install contract through the checked namespace's typed identity and type cells.

use super::{Cell, Project, read_fields, to_atom, to_cell};
use crate::library_manifest::install_record::{
    InstallCanonicalType, InstallDeclaration, InstallDeclarationKind, InstallExportKind, InstallModule,
    InstallNamedExport, InstallNestedLayout, InstallNestedLayoutKind, InstallRootExports, InstallScopeTarget,
    LoafInstallRecord,
};
use crate::library_manifest::{
    AliasExport, ExportIdentities, ExportIdentity, ExportIdentityKind, ExportIdentityProjection, LibraryIdentityGraph,
};
use internal_models_native::library_install_record;

/// The selected install authority and the Loaf declaration inventory it binds.
pub(crate) struct InstallRecord {
    pub(crate) record: LoafInstallRecord,
    pub(crate) path_lookup_digest: [u8; 32],
    pub(crate) indexed_rust_reexports: bool,
    pub(crate) rust_reexport_manifest_format: Option<u32>,
}

/// Project borrowed install data once. Only the typed receipt owns its fixed digest.
pub(crate) fn encode(
    record: &LoafInstallRecord,
    path_lookup_digest: [u8; 32],
    indexed_rust_reexports: bool,
    rust_reexport_manifest_format: Option<u32>,
) -> Result<Vec<u8>, String> {
    library_install_record::encode(&to_atom(Cell::Record(vec![
        (0x70ce871f8a3d, record.project()),
        (0x31f12d538129, path_lookup_digest.project()),
        (0x04d2c1fcb13f, indexed_rust_reexports.project()),
        (0x98ba9b9d1e8c, rust_reexport_manifest_format.project()),
    ])))
}

/// Restore the checked install data from a selected typed archive row.
pub(crate) fn decode(bytes: &[u8]) -> Result<Option<InstallRecord>, String> {
    library_install_record::decode(bytes)?
        .map(|value| InstallRecord::restore(to_cell(value).map_err(String::from)?))
        .transpose()
}

model! { InstallRecord {
    record: 0x70ce871f8a3d,
    path_lookup_digest: 0x31f12d538129,
    indexed_rust_reexports: 0x04d2c1fcb13f,
    rust_reexport_manifest_format: 0x98ba9b9d1e8c,
} }

model! { LoafInstallRecord {
    schema: 0xdf0ad6e43880,
    canonical_types: 0xf0cdd579ff40,
    root_exports: 0xbd17178f5af8,
    type_origins: 0x18feb62b6236,
    modules: 0xfbc6c1d4c3b6,
    identity_graph: 0x856afab6a153,
    export_kinds: 0xd6db8cf2deee,
    aliases: 0x19459a61f7d5,
    nested_layouts: 0x88a0496b440b,
} }

model! { InstallRootExports {
    models: 0x8edcc26c0f6c,
    classes: 0x7b3bb6b02210,
    enums: 0xc2b210b6539a,
    newtypes: 0x0eb7b8b05d63,
    traits: 0x9e27940861d7,
} }

model! { InstallCanonicalType {
    public_name: 0xac850e0813c8,
    source_path: 0x857dc6ebc7d2,
    canonical: 0x0deeb8fa1dbb,
} }

model! { InstallModule {
    module_path: 0x815194995bb8,
    declarations: 0x35e2c3de6980,
    type_scope: 0x4c01d6e124fe,
} }

model! { InstallScopeTarget {
    module: 0x120970d81283,
    name: 0x82a3537ff0db,
} }

model! { InstallDeclaration {
    position: 0x5a452459503b,
    name: 0x82a3537ff0db,
    kind: 0x0b27c158feb3,
    canonical: 0x0deeb8fa1dbb,
    alias_target: 0x97622592f9d9,
    type_params: 0x75e7e9dead7e,
} }

model! { InstallNamedExport {
    public_name: 0xac850e0813c8,
    kind: 0x0b27c158feb3,
} }

model! { InstallNestedLayout {
    source_path: 0x857dc6ebc7d2,
    kind: 0x0b27c158feb3,
} }

model! { LibraryIdentityGraph {
    schema_version: 0x8c08b3c1c990,
    exports: 0x4b4e49dd2de5,
} }

impl Project for ExportIdentities {
    /// Project the rows as the list they are; prepared row orders stay with the process.
    fn project(&self) -> Cell {
        ExportIdentity::project_list(self)
    }

    /// Restore the rows, whose orders the first lookups prepare again.
    fn restore(value: Cell) -> Result<Self, String> {
        ExportIdentity::restore_list(value).map(Self::from)
    }
}

model! { ExportIdentity {
    public_name: 0xac850e0813c8,
    public_path: 0x6ebb96477ad9,
    source_path: 0x857dc6ebc7d2,
    kind: 0x0b27c158feb3,
    projection: 0x1b250ea199be,
    canonical: 0x0deeb8fa1dbb,
    source_signature: 0x01b4fe2985fb,
} }

model! { AliasExport {
    name: 0x82a3537ff0db,
    target_path: 0xab801be656e0,
    projected_function: 0x995c290cb59e,
    projected_type: 0xf7ea57604f28,
} }

sum! { InstallExportKind {
    Alias = 0xb19e02e9502b,
    Model = 0x5e2c614c23f0,
    Class = 0x4f3a9bd00397,
    Function = 0xc803710302d5,
    Partial = 0xa4d50fb85403,
    Trait = 0x28e3e479e087,
    Enum = 0x54108dafaac5,
    EnumVariant = 0x9d4bc157f252,
    TypeAlias = 0x6b9d65546ff3,
    Newtype = 0x2e7e824e5950,
    Const = 0x1071e7ae66c8,
    Static = 0x1d2c73dc01f2,
} }

sum! { InstallDeclarationKind {
    Model = 0x5e2c614c23f0,
    Class = 0x4f3a9bd00397,
    Enum = 0x54108dafaac5,
    Newtype = 0x2e7e824e5950,
    TypeAlias = 0x6b9d65546ff3,
    Trait = 0x28e3e479e087,
} }

sum! { InstallNestedLayoutKind {
    Nominal = 0x1b9ffa438066,
    TypeAlias = 0x6b9d65546ff3,
    Forwarded = 0x99498a5f4bea (arg0: 0xcc1d0de5a773),
} }

sum! { ExportIdentityKind {
    Function = 0xc803710302d5,
    Partial = 0xa4d50fb85403,
    Alias = 0xb19e02e9502b,
    TypeAlias = 0x6b9d65546ff3,
    Model = 0x5e2c614c23f0,
    Class = 0x4f3a9bd00397,
    Trait = 0x28e3e479e087,
    Enum = 0x54108dafaac5,
    Newtype = 0x2e7e824e5950,
    Const = 0x1071e7ae66c8,
    Static = 0x1d2c73dc01f2,
} }

sum! { ExportIdentityProjection {
    Direct = 0x002c7c68468b,
    Alias = 0xb19e02e9502b { target_path: 0xab801be656e0 },
    Reexport = 0xbbb48e76933c { target_path: 0xab801be656e0 },
    Partial = 0xa4d50fb85403 { target_path: 0xab801be656e0, target_kind: 0xc663f7f60c47 },
} }
