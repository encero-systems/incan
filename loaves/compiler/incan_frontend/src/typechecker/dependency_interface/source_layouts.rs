//! The source-only transitive layouts projected by each provider’s checked direct members.

use super::{CanonicalSymbolId, HashMap, SymbolKind, TraitInfo, TransitiveLayout, TypeInfo};

/// Source-only layout handles selected by a provider's checked direct members.
#[derive(Default)]
pub(super) struct ProviderLayouts {
    pub(super) types: HashMap<String, Vec<TransitiveLayout<TypeInfo>>>,
    pub(super) traits: HashMap<String, Vec<TransitiveLayout<TraitInfo>>>,
}

/// Build each layout once for a provider. Bare and certified carrier bindings can share the same cell.
pub(super) fn provider_layouts(
    symbols: &HashMap<String, SymbolKind>,
    identities: &HashMap<String, CanonicalSymbolId>,
) -> ProviderLayouts {
    let (types, traits) = provider_transitive_semantics(
        symbols,
        identities,
        |info| TransitiveLayout::ready(info.clone()),
        |info| TransitiveLayout::ready(info.clone()),
    );
    ProviderLayouts { types, traits }
}

/// The direct provider projection is authoritative for runtime layouts and the deterministic snapshot oracle.
/// The oracle borrows values to serialize; the runtime caches allocate one shared layout per declaration.
pub(super) fn provider_transitive_semantics<'source, T: Clone, R>(
    symbols: &'source HashMap<String, SymbolKind>,
    identities: &HashMap<String, CanonicalSymbolId>,
    nominal: impl Fn(&'source TypeInfo) -> T,
    trait_layout: impl Fn(&'source TraitInfo) -> R,
) -> (HashMap<String, Vec<T>>, HashMap<String, Vec<R>>) {
    let mut types = HashMap::<String, Vec<T>>::new();
    let mut traits = HashMap::<String, Vec<R>>::new();
    for (name, symbol) in symbols {
        match symbol {
            SymbolKind::Type(info) if !matches!(info, TypeInfo::TypeAlias | TypeInfo::Builtin) => {
                let layout = nominal(info);
                if let Some(carrier) = identities
                    .get(name)
                    .and_then(incan_semantics_core::body_ir::nominal_carrier_key)
                {
                    types.entry(carrier).or_insert_with(|| vec![layout.clone()]);
                }
                types.entry(name.clone()).or_default().push(layout);
            }
            SymbolKind::Trait(info) => traits.entry(name.clone()).or_default().push(trait_layout(info)),
            _ => {}
        }
    }
    (types, traits)
}

/// Move source-only layout contributions into their component inventory.
pub(super) fn merge_layouts<T>(
    target: &mut HashMap<String, Vec<TransitiveLayout<T>>>,
    source: HashMap<String, Vec<TransitiveLayout<T>>>,
) {
    for (name, entries) in source {
        target.entry(name).or_default().extend(entries);
    }
}

/// Share the newly collected provider's exact cells with an active checker, preserving the existing lookup order.
pub(super) fn append_layouts<T>(
    target: &mut crate::nominal_inventory::NominalInventory<Vec<TransitiveLayout<T>>>,
    source: &HashMap<String, Vec<TransitiveLayout<T>>>,
) {
    for (name, entries) in source {
        target.entry(name.clone()).or_default().extend(entries.iter().cloned());
    }
}
