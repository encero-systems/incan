//! Typed retained declaration inputs for demand-driven library publication.
use super::{Cell, Project, read_fields};

model! { crate::library_publication::NamespacePublicationInputs {
    exports: 0x4b4e49dd2de5,
    private_aliases: 0x65b67d040dde,
    export_origins: 0xa6467fc0cfa8,
    registry: 0x872491a30d60,
    operations: 0x74de07c4e919,
    generated_members: 0xd06bc2804afa,
    native_queries: 0x81fde873ddf1,
    entry: 0x923fe53966c6,
} }

model! { crate::library_publication::NamespaceEntryInputs {
    binding: 0x80f70afeef3c,
    function: 0x78f9ac018e55,
    source_identity: 0x73726369645f,
    ownership: 0x01b8016fdce4,
    span: 0x37a0025aa1f2,
    invalid_exit_status: 0xa530f0940112,
} }

model! { crate::typechecker::FunctionBindingInfo {
    is_async: 0x4e13cb86ec33,
    params: 0xa20b52fae57c,
    return_type: 0x407ddf95ec74,
    identity: 0x689f6a627384,
} }

model! { crate::symbols::FunctionInfo {
    result_dependency: 0x9045aed7e19c,
    params: 0xa20b52fae57c,
    return_type: 0x407ddf95ec74,
    is_async: 0x4e13cb86ec33,
    type_params: 0x75e7e9dead7e,
    type_param_bounds: 0x5e0cb45b1c59,
    type_param_bound_details: 0x5ec98656bfb7,
    emitted_name: 0xd41a29ea2171,
} }

model! { crate::symbols::TypeBoundInfo {
    name: 0x82a3537ff0db,
    source_name: 0x2a12f50168c9,
    type_args: 0xb06bd0a0bba8,
    module_path: 0x815194995bb8,
    implementation_type_params: 0xb55b6a25c2a7,
    inferred: 0x204ed55e1af9,
} }

model! { crate::typechecker::RegistryArtifacts {
    definitions: 0x02f086eb7750,
    descriptions: 0xa20a74965893,
    explicit_entries: 0xaf7394d58d69,
} default [imported_definitions, standard] }

model! { crate::typechecker::RegistryDefinitionInfo {
    key_type: 0x126806148c67,
    descriptor_type: 0x0622a174a6ed,
    subjects: 0xe223d8ec1e64,
    is_public: 0x2a56e0445875,
} }

model! { crate::typechecker::RegistryDescriptionInfo {
    registry_name: 0x4514884f83c4,
    registry: 0x872491a30d60,
    owner_types: 0xae137134aff8,
    key: 0x2c70e12b7a06,
    descriptor: 0x194b520dc303,
    subject_kind: 0x134370f238ec,
    declaration_name: 0xd63bdabe07a6,
    declaration_span: 0xbbf073bf62dc,
    decorator_span: 0xd74ebba3ff37,
    key_span: 0x3991528b965a,
    descriptor_span: 0x6a876ee6a847,
} }

model! { crate::typechecker::RegistryExplicitEntryInfo {
    registry_name: 0x4514884f83c4,
    owner_types: 0xae137134aff8,
    key: 0x2c70e12b7a06,
    descriptor: 0x194b520dc303,
    subject_kind: 0x134370f238ec,
    entry_method_identity: 0x72f283a9d2c5,
    subject_constructor_identity: 0x4b144e8c3850,
    checked_constructor_identity: 0x21873d0bfde9,
    entry_name: 0xfbb27baf1b7c,
    declaration_span: 0xbbf073bf62dc,
    key_span: 0x3991528b965a,
    subject_span: 0xf645e186f1b7,
    descriptor_span: 0x6a876ee6a847,
} }

sum! { crate::typechecker::RegistryDescriptionRegistry {
    Local = 0x8c31e6e72230 {binding: 0x80f70afeef3c},
    Imported = 0x321f179c80ba {module_path: 0x815194995bb8, binding: 0x80f70afeef3c, public: 0xefa1f375d761},
} }

sum! { incan_semantics_core::SemanticRegistryValue {
    Int = 0x0b5f608070c6 (arg0: 0xcc1d0de5a773),
    Float = 0x1a693c00c40c (arg0: 0xcc1d0de5a773),
    Bool = 0x49f411f0a1a7 (arg0: 0xcc1d0de5a773),
    String = 0xb2ef230e7f4f (arg0: 0xcc1d0de5a773),
    Bytes = 0x4d8000301fcc (arg0: 0xcc1d0de5a773),
    Type = 0xbaaddf70fb5d (arg0: 0xcc1d0de5a773),
    Option = 0x45aaacba7ea1 (arg0: 0xcc1d0de5a773),
    List = 0x6f202f54a7b2 (arg0: 0xcc1d0de5a773),
    Dict = 0x9611d3d800fc (arg0: 0xcc1d0de5a773),
    ConstRef = 0x4f0411ebaad2 (arg0: 0xcc1d0de5a773),
    None = 0xdc937b598926,
    Newtype = 0x2e7e824e5950 {name: 0x82a3537ff0db, value: 0xcd42404d52ad},
    Model = 0x5e2c614c23f0 {name: 0x82a3537ff0db, fields: 0xbfe5d697162d},
} }

sum! { crate::library_publication::NamespaceEntryBinding {
    Function = 0xc803710302d5 (arg0: 0xcc1d0de5a773),
    Decorated = 0x567b029d0851 (arg0: 0xcc1d0de5a773),
} }

model! { crate::typechecker::DecoratedFunctionBindingInfo {
    ty: 0x4f9db7f8e506,
    original_ty: 0x216f55be7b8a,
    type_params: 0x75e7e9dead7e,
    type_param_bounds: 0x5e0cb45b1c59,
    type_param_bound_details: 0x5ec98656bfb7,
    is_async: 0x4e13cb86ec33,
} }

impl<T: Project> Project for std::collections::HashMap<String, T> {
    /// Sort a directory of borrowed entries for canonical storage; no key or value payload is copied.
    fn project(&self) -> Cell {
        let sorted: std::collections::BTreeMap<_, _> = self.iter().collect();
        Cell::Map(
            sorted
                .into_iter()
                .map(|(key, value)| (key.project(), value.project()))
                .collect(),
        )
    }

    /// Reuse the typed ordered map's duplicate-key admission before transferring each owned entry.
    fn restore(value: Cell) -> Result<Self, String> {
        std::collections::BTreeMap::<String, T>::restore(value).map(|values| values.into_iter().collect())
    }
}
