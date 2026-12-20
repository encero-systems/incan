//! Temporary trait-owned capability bridges.
//!
//! RFC 089 and RFC 101 need source-owned traits to cover compiler-provided type families before RFC 098/099 provide
//! the full source-level conformance-family machinery. This registry keeps that debt explicit and data-driven: each
//! trait contract remains authored in Incan source while the compiler recognizes a narrow set of proven types.

use crate::lang::types::numerics::{self, NumericFamily, NumericTypeId};

/// Stable identifier for a temporary trait-owned capability family.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TraitCapabilityId {
    StringTryFrom,
    StableOrdinalKey,
    IteratorSum,
}

/// Source type categories that can participate in temporary trait-owned capability bridges.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TraitCapabilityType {
    Int,
    Float,
    Bool,
    Str,
    Bytes,
    Numeric(NumericTypeId),
    Decimal,
    ValueEnum,
}

/// A reusable set of types accepted by one temporary capability family.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TraitCapabilityTypeSet {
    StringConversions,
    DeterministicOrdinalKeys,
    PrimitiveIteratorSums,
}

/// Concrete trait arguments required before a capability bridge applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TraitCapabilityTypeArg {
    Str,
}

/// Bridge-only helper hooks for a temporary trait-owned capability family.
#[derive(Debug, Clone, Copy)]
pub struct TraitCapabilityBridgeHooks {
    /// Optional hot-path hash method exposed by the source trait.
    pub hash_method: &'static str,
    /// Optional hot-path exact-byte comparison method exposed by the source trait.
    pub bytes_equal_method: &'static str,
    /// Helper function used by default source methods that need a qualified path after import.
    pub default_hash_helper: &'static str,
}

/// Metadata for one temporary trait-owned capability family.
#[derive(Debug, Clone, Copy)]
pub struct TraitCapabilityInfo {
    /// Stable identity for dispatching temporary bridge-specific backend behavior.
    pub id: TraitCapabilityId,
    /// Canonical module path that owns the source trait contract.
    pub module_path: &'static [&'static str],
    /// Source trait name that owns the capability contract.
    pub trait_name: &'static str,
    /// Required trait methods that must be present before the bridge is allowed to attach to a source trait.
    pub required_methods: &'static [&'static str],
    /// Concrete source-level trait arguments required by this capability family.
    pub required_type_args: &'static [TraitCapabilityTypeArg],
    /// Imported item names that make downstream modules need generated support for this capability family.
    pub import_trigger_items: &'static [&'static str],
    /// Registry-backed family of source types accepted by this temporary capability.
    pub type_set: TraitCapabilityTypeSet,
    /// Optional bridge hooks for capability-specific default/hot-path methods.
    pub bridge_hooks: Option<TraitCapabilityBridgeHooks>,
}

/// One concrete source model implementing a temporary primitive capability. These names locate declarations in
/// the standard provider; executable consumers require their checked canonical identities and source bodies.
#[derive(Debug, Clone, Copy)]
pub struct PrimitiveSourceAdapterInfo {
    /// Capability contract implemented by the source model.
    pub capability: TraitCapabilityId,
    /// Primitive source family whose values the model wraps.
    pub receiver: TraitCapabilityType,
    /// Standard provider declaring the model.
    pub package: &'static str,
    /// Source module declaring the model.
    pub module_path: &'static [&'static str],
    /// Actual model declaration name.
    pub declaration_name: &'static str,
    /// The model's single checked payload field.
    pub payload_field: &'static str,
    /// Trait slot whose adapter result is projected back to the primitive value.
    pub decode_slot: &'static str,
    /// Associated source method returning the primitive payload of a decoded adapter.
    pub decoded_value: &'static str,
    /// Structured error the decoder returns, declared in `package` at `decode_error_module`.
    pub decode_error: &'static str,
    /// Source module declaring `decode_error`.
    pub decode_error_module: &'static [&'static str],
}

impl PrimitiveSourceAdapterInfo {
    /// Verify the source location of the registered model independently of its public import aliases.
    pub fn matches_owner(&self, package: &str, module_path: &[String], name: &str) -> bool {
        package == self.package
            && name == self.declaration_name
            && module_path
                .iter()
                .map(String::as_str)
                .eq(self.module_path.iter().copied())
    }

    /// Verify the source location of this adapter's capability contract in its standard provider.
    pub fn matches_trait(&self, package: &str, module_path: &[String], name: &str) -> bool {
        TRAIT_CAPABILITIES.iter().any(|capability| {
            capability.id == self.capability
                && package == self.package
                && name == capability.trait_name
                && module_path
                    .iter()
                    .map(String::as_str)
                    .eq(capability.module_path.iter().skip(1).copied())
        })
    }
}

/// Source-owned implementations of temporary primitive capability families. A missing entry grants no adapter.
pub const PRIMITIVE_SOURCE_ADAPTERS: &[PrimitiveSourceAdapterInfo] = &[
    ordinal_source_adapter(TraitCapabilityType::Str, "_OrdinalTextKey"),
    ordinal_source_adapter(TraitCapabilityType::Bytes, "_OrdinalBytesKey"),
    ordinal_source_adapter(TraitCapabilityType::Int, "_OrdinalIntKey"),
    ordinal_source_adapter(TraitCapabilityType::Numeric(NumericTypeId::I8), "_OrdinalI8Key"),
    ordinal_source_adapter(TraitCapabilityType::Numeric(NumericTypeId::I16), "_OrdinalI16Key"),
    ordinal_source_adapter(TraitCapabilityType::Numeric(NumericTypeId::I32), "_OrdinalI32Key"),
    ordinal_source_adapter(TraitCapabilityType::Numeric(NumericTypeId::I128), "_OrdinalI128Key"),
    ordinal_source_adapter(TraitCapabilityType::Numeric(NumericTypeId::U8), "_OrdinalU8Key"),
    ordinal_source_adapter(TraitCapabilityType::Numeric(NumericTypeId::U16), "_OrdinalU16Key"),
    ordinal_source_adapter(TraitCapabilityType::Numeric(NumericTypeId::U32), "_OrdinalU32Key"),
    ordinal_source_adapter(TraitCapabilityType::Numeric(NumericTypeId::U64), "_OrdinalU64Key"),
    ordinal_source_adapter(TraitCapabilityType::Numeric(NumericTypeId::U128), "_OrdinalU128Key"),
    ordinal_source_adapter(TraitCapabilityType::Bool, "_OrdinalBoolKey"),
    ordinal_source_adapter(TraitCapabilityType::Decimal, "_OrdinalDecimalKey"),
];

/// Describe one source-owned ordinal adapter without duplicating the authenticated trait and field contract.
const fn ordinal_source_adapter(
    receiver: TraitCapabilityType,
    declaration_name: &'static str,
) -> PrimitiveSourceAdapterInfo {
    PrimitiveSourceAdapterInfo {
        capability: TraitCapabilityId::StableOrdinalKey,
        receiver,
        package: super::stdlib::STDLIB_DATA_LOAF,
        module_path: &["ordinal_adapters"],
        declaration_name,
        payload_field: "value",
        decode_slot: "from_ordinal_bytes",
        decoded_value: "decoded_value",
        decode_error: "OrdinalMapError",
        decode_error_module: &["collections"],
    }
}

/// Temporary bridge for the source-owned `std.traits.convert.TryFrom[str]` contract.
pub const STRING_TRY_FROM_CAPABILITY: TraitCapabilityInfo = TraitCapabilityInfo {
    id: TraitCapabilityId::StringTryFrom,
    module_path: &["std", "traits", "convert"],
    trait_name: "TryFrom",
    required_methods: &["try_from"],
    required_type_args: &[TraitCapabilityTypeArg::Str],
    import_trigger_items: &["TryFrom"],
    type_set: TraitCapabilityTypeSet::StringConversions,
    bridge_hooks: None,
};

/// Temporary bridge for the source-owned `std.collections.OrdinalKey` contract.
pub const STABLE_ORDINAL_KEY_CAPABILITY: TraitCapabilityInfo = TraitCapabilityInfo {
    id: TraitCapabilityId::StableOrdinalKey,
    module_path: &["std", "collections"],
    trait_name: "OrdinalKey",
    required_methods: &["ordinal_bytes", "ordinal_encoding", "from_ordinal_bytes"],
    required_type_args: &[],
    import_trigger_items: &["OrdinalMap", "OrdinalKey"],
    type_set: TraitCapabilityTypeSet::DeterministicOrdinalKeys,
    bridge_hooks: Some(TraitCapabilityBridgeHooks {
        hash_method: "ordinal_hash",
        bytes_equal_method: "ordinal_bytes_equal",
        default_hash_helper: "_ordinal_hash",
    }),
};

/// Temporary bridge for the source-owned `std.derives.collection.Sum[T]` contract.
pub const ITERATOR_SUM_CAPABILITY: TraitCapabilityInfo = TraitCapabilityInfo {
    id: TraitCapabilityId::IteratorSum,
    module_path: &["std", "derives", "collection"],
    trait_name: "Sum",
    required_methods: &["sum"],
    required_type_args: &[],
    import_trigger_items: &["Iterator", "Sum"],
    type_set: TraitCapabilityTypeSet::PrimitiveIteratorSums,
    bridge_hooks: None,
};

/// Registry of source-authored trait contracts with temporary capability bridges.
pub const TRAIT_CAPABILITIES: &[TraitCapabilityInfo] = &[
    STRING_TRY_FROM_CAPABILITY,
    STABLE_ORDINAL_KEY_CAPABILITY,
    ITERATOR_SUM_CAPABILITY,
];

/// Return the temporary `std.traits.convert.TryFrom[str]` capability bridge.
pub fn string_try_from() -> &'static TraitCapabilityInfo {
    &STRING_TRY_FROM_CAPABILITY
}

/// Return the temporary `std.collections.OrdinalKey` capability bridge.
pub fn stable_ordinal_key() -> &'static TraitCapabilityInfo {
    &STABLE_ORDINAL_KEY_CAPABILITY
}

/// Return the temporary `std.derives.collection.Sum[T]` capability bridge.
pub fn iterator_sum() -> &'static TraitCapabilityInfo {
    &ITERATOR_SUM_CAPABILITY
}

/// Return the registry entry for a trait path, if it has a temporary capability bridge.
pub fn for_trait_path(module_path: &[String], trait_name: &str) -> Option<&'static TraitCapabilityInfo> {
    TRAIT_CAPABILITIES
        .iter()
        .find(|info| info.trait_name == trait_name && module_path_matches(info, module_path))
}

/// Return whether a source import path matches the module that owns a capability contract.
pub fn module_path_matches(info: &TraitCapabilityInfo, module_path: &[String]) -> bool {
    module_path.len() == info.module_path.len()
        && module_path
            .iter()
            .map(String::as_str)
            .zip(info.module_path.iter().copied())
            .all(|(left, right)| left == right)
}

/// Return whether importing one item triggers downstream generated support for the capability.
pub fn import_triggers_capability(info: &TraitCapabilityInfo, item_name: &str) -> bool {
    info.import_trigger_items.contains(&item_name)
}

/// Return whether one registered capability bridge supports the supplied source type category.
pub fn supports_type(info: &TraitCapabilityInfo, ty: TraitCapabilityType) -> bool {
    match info.type_set {
        TraitCapabilityTypeSet::StringConversions => match ty {
            TraitCapabilityType::Int
            | TraitCapabilityType::Float
            | TraitCapabilityType::Bool
            | TraitCapabilityType::Str => true,
            TraitCapabilityType::Numeric(id) => matches!(
                numerics::info_for(id).family,
                NumericFamily::SignedInteger | NumericFamily::UnsignedInteger | NumericFamily::BinaryFloat
            ),
            TraitCapabilityType::Bytes | TraitCapabilityType::Decimal | TraitCapabilityType::ValueEnum => false,
        },
        TraitCapabilityTypeSet::DeterministicOrdinalKeys => match ty {
            TraitCapabilityType::Int
            | TraitCapabilityType::Bool
            | TraitCapabilityType::Str
            | TraitCapabilityType::Bytes
            | TraitCapabilityType::Decimal
            | TraitCapabilityType::ValueEnum => true,
            TraitCapabilityType::Float => false,
            TraitCapabilityType::Numeric(id) => {
                let info = numerics::info_for(id);
                info.bit_width.is_some()
                    && matches!(
                        info.family,
                        NumericFamily::SignedInteger | NumericFamily::UnsignedInteger
                    )
            }
        },
        TraitCapabilityTypeSet::PrimitiveIteratorSums => {
            matches!(ty, TraitCapabilityType::Int | TraitCapabilityType::Float)
        }
    }
}
