//! Typed publication fields; exhaustive projections refuse dropped checked facts.

use super::{Cell, Project, read_fields};
model! { crate::library_publication::ModulePublication {
    package: 0xbc4a71180870,
    module_path: 0x815194995bb8,
    exports: 0x4b4e49dd2de5,
    export_origins: 0xa6467fc0cfa8,
    api: 0x14c2529eb449,
    aliases: 0x19459a61f7d5,
    registries: 0x06402afab88b,
    registry_types: 0x99128b65509b,
    made_private_types: 0x068e4ad8ee35,
    operations: 0x74de07c4e919,
    capabilities: 0x3fc0e5c4c484,
    native_queries: 0x81fde873ddf1,
    native_meanings: 0xe9e9c2fac371,
    public_native: 0x540eb0cdc326,
    program_entry: 0x5f5cbdfcfdbd,
} }

model! { crate::library_exports::CheckedNamedExport {
    name: 0x82a3537ff0db,
    identity: 0x689f6a627384,
    kind: 0x0b27c158feb3,
} }

model! { crate::typechecker::ProviderOperationDeclarationInfo {
    operation: 0x9bf5a24e4aa7,
    required_capability: 0x55fb6d5218fe,
    runtime_requirements: 0x679751f43980,
} }

model! { crate::typechecker::CapabilityDeclarationInfo {
    capability: 0x38a5be91af79,
    description: 0xc9046f7a37ad,
    scope: 0x5f161c914988,
    requires: 0xb9014eaab626,
    is_public: 0x2a56e0445875,
} }

model! { crate::library_exports::CheckedExportIdentity {
    source_path: 0x857dc6ebc7d2,
    projection: 0x1b250ea199be,
    canonical: 0x0deeb8fa1dbb,
    source_signature: 0x01b4fe2985fb,
} default [type_origins] }

sum! { crate::library_exports::CheckedExportKind {
    Function = 0xc803710302d5 (arg0: 0xcc1d0de5a773),
    Partial = 0xa4d50fb85403 (arg0: 0xcc1d0de5a773),
    Alias = 0xb19e02e9502b (arg0: 0xcc1d0de5a773),
    TypeAlias = 0x6b9d65546ff3 (arg0: 0xcc1d0de5a773),
    Model = 0x5e2c614c23f0 (arg0: 0xcc1d0de5a773),
    Class = 0x4f3a9bd00397 (arg0: 0xcc1d0de5a773),
    Trait = 0x28e3e479e087 (arg0: 0xcc1d0de5a773),
    Enum = 0x54108dafaac5 (arg0: 0xcc1d0de5a773),
    Newtype = 0x2e7e824e5950 (arg0: 0xcc1d0de5a773),
    Const = 0x1071e7ae66c8 (arg0: 0xcc1d0de5a773),
    Static = 0x1d2c73dc01f2 (arg0: 0xcc1d0de5a773),
} }

sum! { crate::symbols::ResolvedType {
    Never = 0x6300ef800bb8,
    Int = 0x0b5f608070c6,
    Float = 0x1a693c00c40c,
    Numeric = 0x36752d6cd147 (arg0: 0xcc1d0de5a773),
    Bool = 0x49f411f0a1a7,
    Str = 0x8084a51b3c64,
    Bytes = 0x4d8000301fcc,
    FrozenStr = 0x4fabe157e8f9,
    FrozenBytes = 0xa51a55d13bee,
    FrozenList = 0x2a9735e0e131 (arg0: 0xcc1d0de5a773),
    FrozenDict = 0xe577020378dd (arg0: 0xcc1d0de5a773, arg1: 0x84ff873bc51d),
    FrozenSet = 0x7e4bc6638560 (arg0: 0xcc1d0de5a773),
    Unit = 0x4e545960f1bf,
    Named = 0x8605605ae026 (arg0: 0xcc1d0de5a773),
    Trait = 0x28e3e479e087 (arg0: 0xcc1d0de5a773),
    Generic = 0x0228c6d48ecf (arg0: 0xcc1d0de5a773, arg1: 0x84ff873bc51d),
    Function = 0xc803710302d5 (arg0: 0xcc1d0de5a773, arg1: 0x84ff873bc51d),
    TypeToken = 0xeb900d7764d0 (arg0: 0xcc1d0de5a773),
    Tuple = 0xf136ee78c33b (arg0: 0xcc1d0de5a773),
    TypeVar = 0xc7a4a1414be4 (arg0: 0xcc1d0de5a773),
    SelfType = 0x80302493f2d4,
    Ref = 0x9b6e88e8943a (arg0: 0xcc1d0de5a773),
    RefMut = 0xffc490a6a7b3 (arg0: 0xcc1d0de5a773),
    RustPath = 0x442de14cd678 (arg0: 0xcc1d0de5a773),
    CallSiteInfer = 0x448baad3b3da,
    Unknown = 0xb764cdc0eab7,
} }

sum! { crate::library_exports::CheckedExportProjection {
    Direct = 0x002c7c68468b,
    Alias = 0xb19e02e9502b { target_path: 0xab801be656e0 },
    Reexport = 0xbbb48e76933c { target_path: 0xab801be656e0 },
    Partial = 0xa4d50fb85403 { target_path: 0xab801be656e0, target_kind: 0xc663f7f60c47 },
} }

model! { crate::library_exports::CheckedFunctionExport {
    result_dependency: 0x9045aed7e19c,
    ownership: 0x01b8016fdce4,
    name: 0x82a3537ff0db,
    emitted_name: 0xd41a29ea2171,
    type_params: 0x75e7e9dead7e,
    params: 0xa20b52fae57c,
    param_defaults: 0x8b480a8f3d52,
    return_type: 0x407ddf95ec74,
    is_async: 0x4e13cb86ec33,
} }

model! { crate::library_exports::CheckedPartialExport {
    name: 0x82a3537ff0db,
    target_path: 0xab801be656e0,
    target_kind: 0xc663f7f60c47,
    presets: 0x4700153d9be6,
    type_params: 0x75e7e9dead7e,
    params: 0xa20b52fae57c,
    return_type: 0x407ddf95ec74,
    is_async: 0x4e13cb86ec33,
} }

model! { crate::library_exports::CheckedAliasExport {
    name: 0x82a3537ff0db,
    target_path: 0xab801be656e0,
    projected_function: 0x995c290cb59e,
    projected_type: 0xf7ea57604f28,
} }

model! { crate::library_exports::CheckedTypeAliasExport {
    name: 0x82a3537ff0db,
    type_params: 0x75e7e9dead7e,
    target: 0x34a04005bcaf,
} }

model! { crate::library_exports::CheckedModelExport {
    name: 0x82a3537ff0db,
    type_params: 0x75e7e9dead7e,
    traits: 0x9e27940861d7,
    trait_adoptions: 0x812fff9c3cf4,
    derives: 0xa88fe6ec6115,
    stored_borrows: 0x2b5965bf7273,
    builtin_derives: 0x262727722ddd,
    derive_list_complete: 0xe26e78f29eae,
    fields: 0xbfe5d697162d,
    properties: 0x96adb9245286,
    methods: 0x3f3867313a9d,
} }

model! { crate::library_exports::CheckedClassExport {
    name: 0x82a3537ff0db,
    type_params: 0x75e7e9dead7e,
    extends: 0x8e7ce76b88cc,
    traits: 0x9e27940861d7,
    trait_adoptions: 0x812fff9c3cf4,
    derives: 0xa88fe6ec6115,
    stored_borrows: 0x2b5965bf7273,
    builtin_derives: 0x262727722ddd,
    derive_list_complete: 0xe26e78f29eae,
    fields: 0xbfe5d697162d,
    properties: 0x96adb9245286,
    methods: 0x3f3867313a9d,
} }

model! { crate::library_exports::CheckedTraitExport {
    name: 0x82a3537ff0db,
    source_name: 0x2a12f50168c9,
    type_params: 0x75e7e9dead7e,
    supertraits: 0x4b4a86416d45,
    requires: 0xb9014eaab626,
    properties: 0x96adb9245286,
    methods: 0x3f3867313a9d,
} }

model! { crate::library_exports::CheckedEnumExport {
    name: 0x82a3537ff0db,
    type_params: 0x75e7e9dead7e,
    traits: 0x9e27940861d7,
    trait_adoptions: 0x812fff9c3cf4,
    value_type: 0x21f50267a8ad,
    variants: 0xdad569e101ad,
    variant_aliases: 0x39ce615db680,
    methods: 0x3f3867313a9d,
    derives: 0xa88fe6ec6115,
    stored_borrows: 0x2b5965bf7273,
    builtin_derives: 0x262727722ddd,
    derive_list_complete: 0xe26e78f29eae,
} }

model! { crate::library_exports::CheckedNewtypeExport {
    name: 0x82a3537ff0db,
    type_params: 0x75e7e9dead7e,
    traits: 0x9e27940861d7,
    trait_adoptions: 0x812fff9c3cf4,
    derives: 0xa88fe6ec6115,
    stored_borrows: 0x2b5965bf7273,
    builtin_derives: 0x262727722ddd,
    derive_list_complete: 0xe26e78f29eae,
    automatic_derives_listed: 0x2909d5c51427,
    is_rusttype: 0x46c9039d0e71,
    underlying: 0x342c8c61e679,
    checked_constructor: 0x9843d55167fc,
    constraints: 0xe225063b944e,
    implicit_coercion_enabled: 0x49b173280631,
    methods: 0x3f3867313a9d,
} }

model! { crate::library_exports::CheckedConstExport {
    name: 0x82a3537ff0db,
    ty: 0x4f9db7f8e506,
} }

model! { crate::library_exports::CheckedStaticExport {
    name: 0x82a3537ff0db,
    ty: 0x4f9db7f8e506,
} }
