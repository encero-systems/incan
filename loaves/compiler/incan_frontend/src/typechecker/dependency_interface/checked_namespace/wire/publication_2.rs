//! Typed publication fields; exhaustive projections refuse dropped checked facts.

use super::{Cell, Project, read_fields};
sum! { incan_semantics_core::registry_value_types::RegistryValueType {
    Integer = 0x2876814bd73a (arg0: 0xcc1d0de5a773),
    PointerInteger = 0x2c1b8862e040 (arg0: 0xcc1d0de5a773),
    Float = 0x1a693c00c40c (arg0: 0xcc1d0de5a773),
    Boolean = 0xa066ff921096,
    Text = 0x71988c4d8e08,
    FrozenText = 0x0f415617ca24,
    Bytes = 0x4d8000301fcc,
    FrozenBytes = 0xa51a55d13bee,
    Unit = 0x4e545960f1bf,
    TypeToken = 0xeb900d7764d0 (arg0: 0xcc1d0de5a773),
    Enum = 0x54108dafaac5 (arg0: 0xcc1d0de5a773),
    Option = 0x45aaacba7ea1 (arg0: 0xcc1d0de5a773),
    List = 0x6f202f54a7b2 (arg0: 0xcc1d0de5a773),
    Dict = 0x9611d3d800fc (arg0: 0xcc1d0de5a773, arg1: 0x84ff873bc51d),
    Newtype = 0x2e7e824e5950 (arg0: 0xcc1d0de5a773, arg1: 0x84ff873bc51d),
    Model = 0x5e2c614c23f0 (arg0: 0xcc1d0de5a773, arg1: 0x84ff873bc51d),
} }

sum! { crate::ast::ParamKind {
    Normal = 0xa7248eeb45eb,
    RestPositional = 0xede421e168fb,
    RestKeyword = 0xffad05374421,
    PositionalOnly = 0x2a3cdf89a827,
    KeywordOnly = 0xb1e22079bb0c,
} }

model! { crate::ownership_metadata::AccessMode<crate::symbols::ResolvedType> {
    mode: 0xe642b12901a6,
    component: 0x6985ca1f4daa,
    underlying: 0x342c8c61e679,
} }

model! { crate::ownership_metadata::ResultDependency<incan_semantics_core::CanonicalSymbolId> {
    slot: 0x6558838331b7,
    fields: 0xbfe5d697162d,
    aggregate: 0xee3c65b5c7f4,
} }

model! { crate::library_exports::CheckedParamDefaultArg {
    name: 0x82a3537ff0db,
    value: 0xcd42404d52ad,
} }

model! { crate::library_exports::CheckedParamDefaultCallSignature {
    params: 0xa20b52fae57c,
    return_type: 0x407ddf95ec74,
} }

sum! { crate::library_exports::CheckedPresetValue {
    Int = 0x0b5f608070c6 (arg0: 0xcc1d0de5a773),
    Float = 0x1a693c00c40c (arg0: 0xcc1d0de5a773),
    Bool = 0x49f411f0a1a7 (arg0: 0xcc1d0de5a773),
    String = 0xb2ef230e7f4f (arg0: 0xcc1d0de5a773),
    Bytes = 0x4d8000301fcc (arg0: 0xcc1d0de5a773),
    None = 0xdc937b598926,
    List = 0x6f202f54a7b2 (arg0: 0xcc1d0de5a773),
    Set = 0xb6f6f3ad07b3 (arg0: 0xcc1d0de5a773),
    Tuple = 0xf136ee78c33b (arg0: 0xcc1d0de5a773),
    Dict = 0x9611d3d800fc (arg0: 0xcc1d0de5a773),
    ConstRef = 0x4f0411ebaad2 (arg0: 0xcc1d0de5a773),
    ModelLiteral = 0xa5d9178bbe92 { name: 0x82a3537ff0db, fields: 0xbfe5d697162d },
    Unsupported = 0x54324658e2eb,
} }

model! { crate::symbols::ImplementationTypeParamInfo {
    name: 0x82a3537ff0db,
    bounds: 0x6ba9234898ef,
} }

sum! { crate::ast::Visibility {
    Private = 0xc63eb6720c6e,
    Public = 0x591935b15b1c,
} }

model! { crate::symbols::MadePrivateInfo {
    since: 0x6b5a3ded016a,
    retire_in: 0xf3433ec556e6,
    message: 0xab530a13e459,
    by: 0xa7e2d26e8d15,
    issue: 0x4a502846d070,
    replacement: 0x95713e9cbdd1,
} }

model! { crate::typechecker::MethodReadDecorator {
    target: 0x34a04005bcaf,
    result_dependency: 0x9045aed7e19c,
    type_arguments: 0x09ba95abc806,
    result: 0xf6a214f7a5fc,
} }

sum! { crate::ast::Receiver {
    Immutable = 0x1e408dc27422,
    Mutable = 0xa0ba6d8a374a,
} }

sum! { crate::symbols::ValueEnumValue {
    Str = 0x8084a51b3c64 (arg0: 0xcc1d0de5a773),
    Int = 0x0b5f608070c6 (arg0: 0xcc1d0de5a773),
} }

sum! { crate::ast::TypeConstraintKey {
    Ge = 0x954edbbc5f5c,
    Gt = 0x12b5d558bcfd,
    Le = 0xa2fbc754b9ee,
    Lt = 0xc28e01d09adf,
} }

model! { incan_semantics_core::registry_value_types::RegistryValueField {
    identity: 0x689f6a627384,
    name: 0x82a3537ff0db,
    ty: 0x4f9db7f8e506,
} }

model! { crate::symbols::ImplementationTraitBoundInfo {
    trait_path: 0xaf70eef65607,
    type_args: 0xb06bd0a0bba8,
    associated_types: 0xeeaa8f656b2b,
    origin: 0x181fdd46fc4a,
} }

sum! { crate::symbols::ImplementationTraitBoundOriginInfo {
    Standard = 0xef6691545d2c,
    RustCapability = 0xed9849103930,
    SourceCallable = 0xee5bff56226d,
} }

impl Project for crate::library_exports::CheckedTypeOrigins {
    /// Keep each accepted name and exact provider origin in canonical name order.
    fn project(&self) -> Cell {
        Cell::Map(
            self.iter()
                .map(|(name, origin)| (name.project(), origin.project()))
                .collect(),
        )
    }
    /// Reconstruct the same shared-origin view after the ordinary map duplicate checks.
    fn restore(value: Cell) -> Result<Self, String> {
        std::collections::BTreeMap::<String, crate::library_manifest::NominalTypeOriginExport>::restore(value)
            .map(Self::from)
    }
}
