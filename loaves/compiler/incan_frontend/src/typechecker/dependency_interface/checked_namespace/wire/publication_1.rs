//! Typed publication fields; exhaustive projections refuse dropped checked facts.

use super::{Cell, Project, read_fields};

model! { incan_semantics_core::registry_value_types::RegistryValueTypes {
    key: 0x2c70e12b7a06,
    descriptor: 0x194b520dc303,
} }

model! { crate::symbols::CallableParam {
    name: 0x82a3537ff0db,
    ty: 0x4f9db7f8e506,
    surface_type_name: 0xb068007f7f6b,
    kind: 0x0b27c158feb3,
    has_default: 0x682a777c2328,
    is_partial_preset: 0xc2ea353856a6,
    is_mut: 0xc57d21c0f95b,
} }

sum! { crate::library_exports::CheckedPartialTargetKind {
    Function = 0xc803710302d5,
    ModelConstructor = 0x7d5e928d2ee0,
    ClassConstructor = 0xfd1984cc16fb,
    NewtypeConstructor = 0x724dfd19e10b,
    Partial = 0xa4d50fb85403,
    Unknown = 0xb764cdc0eab7,
} }

model! { crate::ownership_metadata::CheckedOwnershipContract {
    schema_version: 0x8c08b3c1c990,
    modes: 0x00c25d6301a7,
    result_source: 0x30affa51784a,
} }

model! { crate::library_exports::CheckedTypeParam {
    name: 0x82a3537ff0db,
    bounds: 0x6ba9234898ef,
} }

sum! { crate::library_exports::CheckedParamDefault {
    Int = 0x0b5f608070c6 (arg0: 0xcc1d0de5a773),
    Float = 0x1a693c00c40c (arg0: 0xcc1d0de5a773),
    Bool = 0x49f411f0a1a7 (arg0: 0xcc1d0de5a773),
    String = 0xb2ef230e7f4f (arg0: 0xcc1d0de5a773),
    Bytes = 0x4d8000301fcc (arg0: 0xcc1d0de5a773),
    None = 0xdc937b598926,
    List = 0x6f202f54a7b2 (arg0: 0xcc1d0de5a773),
    Dict = 0x9611d3d800fc (arg0: 0xcc1d0de5a773),
    ConstRef = 0x4f0411ebaad2 (arg0: 0xcc1d0de5a773),
    Call = 0xd6e645b7d2b2 { path: 0xa0af9f865bf6, args: 0x090772cf4068, signature: 0x1a2fc26dc7ea },
    MethodCall = 0x5b3660d0209a { receiver_path: 0xee8823d9d4b2, method: 0x5b7e6bf2dc4a, args: 0x090772cf4068 },
    Unsupported = 0x54324658e2eb,
} }

model! { crate::library_exports::CheckedPartialPreset {
    name: 0x82a3537ff0db,
    ty: 0x4f9db7f8e506,
    value: 0xcd42404d52ad,
} }

model! { crate::library_exports::CheckedTypeBound {
    name: 0x82a3537ff0db,
    source_name: 0x2a12f50168c9,
    type_args: 0xb06bd0a0bba8,
    module_path: 0x815194995bb8,
    implementation_type_params: 0xb55b6a25c2a7,
    inferred: 0x204ed55e1af9,
} }

model! { crate::library_exports::CheckedField {
    name: 0x82a3537ff0db,
    canonical: 0x0deeb8fa1dbb,
    record_identity: 0x45b066b79a4d,
    record_canonical: 0xbdeb90f55061,
    renamed_from: 0xcd457f2e581d,
    renamed_from_lifecycle: 0xcf5a34b43709,
    default_is_empty: 0xdad08f7938e2,
    ty: 0x4f9db7f8e506,
    surface_type_name: 0xb068007f7f6b,
    visibility: 0x7d2fb3da93a0,
    has_default: 0x682a777c2328,
    default: 0x37a8eec1ce19,
    alias: 0x1a0a6a36ca0a,
    description: 0xc9046f7a37ad,
    made_private: 0x745f562ac40d,
} }

model! { crate::library_exports::CheckedProperty {
    ownership: 0x01b8016fdce4,
    name: 0x82a3537ff0db,
    canonical: 0x0deeb8fa1dbb,
    return_type: 0x407ddf95ec74,
} }

model! { crate::library_exports::CheckedMethod {
    read_decorators: 0xdd455b3cb6fd,
    ownership: 0x01b8016fdce4,
    name: 0x82a3537ff0db,
    canonical: 0x0deeb8fa1dbb,
    visibility: 0x7d2fb3da93a0,
    alias_of: 0x2a7e64035b19,
    type_params: 0x75e7e9dead7e,
    owner_type_param_bounds: 0xd73ae8bfc39e,
    receiver: 0x81bae876b705,
    params: 0xa20b52fae57c,
    param_defaults: 0x8b480a8f3d52,
    return_type: 0x407ddf95ec74,
    is_async: 0x4e13cb86ec33,
    has_body: 0x44aa6cc35675,
    made_private: 0x745f562ac40d,
} }

sum! { crate::symbols::ValueEnumBacking {
    Str = 0x8084a51b3c64,
    Int = 0x0b5f608070c6,
} }

model! { crate::library_exports::CheckedEnumVariant {
    name: 0x82a3537ff0db,
    canonical: 0x0deeb8fa1dbb,
    fields: 0xbfe5d697162d,
    value: 0xcd42404d52ad,
} }

model! { crate::library_exports::CheckedEnumVariantAlias {
    name: 0x82a3537ff0db,
    target: 0x34a04005bcaf,
} }

model! { crate::symbols::NewtypePrimitiveConstraint {
    key: 0x2c70e12b7a06,
    value: 0xcd42404d52ad,
    repr: 0xa5fdb30d22d6,
    check_known_values: 0x55259f781883,
} }
