//! Route component inventories to the exact source providers whose sealed interfaces retain them.

use std::{collections::BTreeMap, ops::Range};

use super::super::nominal_names::DeclarationScope;
use super::{
    Arc, CanonicalSymbolId, DeclarationCallableTypes, HashMap, MethodReadDecorator, SemanticSourceTargetKind, Symbol,
    SymbolOrigin, TraitInfo, TypeChecker, ownership_contracts,
};

/// Provider-owned copies of selected checker facts. Sealing moves each completed partition into its immutable
/// interface while the checker keeps the live inventories.
#[derive(Default)]
pub(super) struct ProviderFacts {
    pub(super) registry_consts: HashMap<CanonicalSymbolId, Result<incan_semantics_core::SemanticRegistryValue, String>>,
    pub(super) const_witnesses: HashMap<CanonicalSymbolId, [u8; 32]>,
    pub(super) member_keys: BTreeMap<CanonicalSymbolId, String>,
    pub(super) declaration_nominal_scopes: HashMap<CanonicalSymbolId, Arc<DeclarationScope>>,
    pub(super) retained_nominal_carriers: BTreeMap<CanonicalSymbolId, String>,
    pub(super) declaration_callables: HashMap<CanonicalSymbolId, DeclarationCallableTypes>,
    pub(super) constructor_defaults:
        HashMap<CanonicalSymbolId, Vec<Option<ownership_contracts::defaults::DefaultValue>>>,
    pub(super) input_contracts: BTreeMap<CanonicalSymbolId, crate::ownership_metadata::CheckedOwnershipContract>,
    pub(super) method_read_decorators: HashMap<CanonicalSymbolId, Vec<MethodReadDecorator>>,
    pub(super) derivable_modules: HashMap<String, Vec<String>>,
    pub(super) derivable_trait_identities: HashMap<String, CanonicalSymbolId>,
    pub(super) module_traits: HashMap<String, TraitInfo>,
    pub(super) trait_rust_derive_paths: HashMap<String, Vec<String>>,
    pub(super) symbol_rows: Vec<(Symbol, Option<CanonicalSymbolId>)>,
}

/// Provider slots in component order. Canonical identities use an exact segment match. Historical trait metadata
/// uses a qualified prefix and can contribute to both a parent and a nested provider.
struct ProviderRouting<'paths> {
    exact: HashMap<&'paths [String], Vec<usize>>,
    qualified: HashMap<String, Vec<usize>>,
    facts: Vec<ProviderFacts>,
}

impl<'paths> ProviderRouting<'paths> {
    /// Build the routes and empty recipient partitions once for the selected providers.
    fn new(paths: &'paths [Vec<String>]) -> Self {
        let mut routing = Self {
            exact: HashMap::with_capacity(paths.len()),
            qualified: HashMap::with_capacity(paths.len()),
            facts: Vec::with_capacity(paths.len()),
        };
        for (index, path) in paths.iter().enumerate() {
            routing.exact.entry(path).or_default().push(index);
            routing.qualified.entry(path.join(".")).or_default().push(index);
            routing.facts.push(ProviderFacts::default());
        }
        routing
    }

    /// Route each canonical fact once, cloning it only into the sealed inventories that admit it.
    fn identity_facts<'entry, V: Clone + 'entry>(
        &mut self,
        entries: impl IntoIterator<Item = (&'entry CanonicalSymbolId, &'entry V)>,
        mut insert: impl FnMut(&mut ProviderFacts, CanonicalSymbolId, V),
    ) {
        for (identity, value) in entries {
            for &slot in identity_slots(&self.exact, identity) {
                insert(&mut self.facts[slot], identity.clone(), value.clone());
            }
        }
    }

    /// Route each qualified key to its selected full or enclosing module, using authored component boundaries.
    fn qualified_facts<V: Clone>(
        &mut self,
        entries: &HashMap<String, V>,
        mut insert: impl FnMut(&mut ProviderFacts, String, V),
    ) {
        for (key, value) in entries {
            let prefixes = key.match_indices('.').map(|(index, _)| &key[..index]);
            for prefix in prefixes.chain(std::iter::once(key.as_str())) {
                for &slot in self.qualified.get(prefix).into_iter().flatten() {
                    insert(&mut self.facts[slot], key.clone(), value.clone());
                }
            }
        }
    }

    /// Retain the union of collection-receipt ownership and exact identity ownership. Arena order is the receipt
    /// order, so a single forward cursor finds the collecting provider without per-provider arena walks.
    fn collect_symbols(&mut self, checker: &TypeChecker, ranges: &[Range<usize>]) {
        let mut collecting = 0;
        for (id, symbol, identity) in checker.symbols.dependency_interface_symbols() {
            while ranges.get(collecting).is_some_and(|range| range.end <= id) {
                collecting += 1;
            }
            let receipt = ranges
                .get(collecting)
                .filter(|range| range.contains(&id))
                .map(|_| collecting);
            let origin = identity.map_or(&[] as &[usize], |identity| identity_slots(&self.exact, identity));
            for slot in origin
                .iter()
                .copied()
                .chain(receipt.filter(|receipt| !origin.contains(receipt)))
            {
                self.facts[slot].symbol_rows.push((symbol.clone(), identity.cloned()));
            }
        }
    }
}

/// Select providers whose module owns this identity. Builtins and Rust-owned declarations have no source owner.
fn identity_slots<'slots>(
    exact: &'slots HashMap<&[String], Vec<usize>>,
    identity: &CanonicalSymbolId,
) -> &'slots [usize] {
    let path = match &identity.origin {
        SymbolOrigin::Module(path) | SymbolOrigin::Package { module_path: path, .. } => path,
        SymbolOrigin::Builtin | SymbolOrigin::RustCrate(_) => return &[],
    };
    exact.get(path.as_slice()).map_or(&[], Vec::as_slice)
}

/// Partition the shared checker inventories once. The empty receipt list represents sealing the current module from
/// its complete check, so its body-produced member keys join the already retained dependency keys.
pub(super) fn partition(
    checker: &TypeChecker,
    module_paths: &[Vec<String>],
    symbol_ranges: &[Range<usize>],
) -> Vec<ProviderFacts> {
    let mut routing = ProviderRouting::new(module_paths);
    routing.identity_facts(&checker.dependency_registry_consts, |facts, key, value| {
        facts.registry_consts.insert(key, value);
    });
    routing.identity_facts(&checker.dependency_const_witnesses, |facts, key, value| {
        facts.const_witnesses.insert(key, value);
    });
    routing.identity_facts(&checker.dependency_member_keys, |facts, key, value| {
        facts.member_keys.insert(key, value);
    });
    if symbol_ranges.is_empty() {
        let keys = checker.own_method_keys();
        for (identity, value) in keys {
            let slots = identity_slots(&routing.exact, identity);
            if let [slot] = slots {
                routing.facts[*slot].member_keys.insert(identity.clone(), value);
            }
        }
    }
    routing.identity_facts(&checker.declaration_nominal_scopes, |facts, key, value| {
        facts.declaration_nominal_scopes.insert(key, value);
    });
    routing.identity_facts(&checker.retained_nominal_carriers, |facts, key, value| {
        facts.retained_nominal_carriers.insert(key, value);
    });
    routing.identity_facts(&checker.declaration_callables, |facts, key, value| {
        facts.declaration_callables.insert(key, value);
    });
    routing.identity_facts(&checker.constructor_defaults.0, |facts, key, value| {
        facts.constructor_defaults.insert(key, value);
    });
    let callable_contracts = checker.dependency_input_contracts.iter().filter(|(identity, _)| {
        matches!(
            identity.kind,
            SemanticSourceTargetKind::Function | SemanticSourceTargetKind::Method
        )
    });
    routing.identity_facts(callable_contracts, |facts, key, value| {
        facts.input_contracts.insert(key, value);
    });
    routing.identity_facts(
        &checker.type_info.declarations.method_read_decorators,
        |facts, key, value| {
            facts.method_read_decorators.insert(key, value);
        },
    );
    routing.qualified_facts(&checker.dependency_derivable_modules, |facts, key, value| {
        facts.derivable_modules.insert(key, value);
    });
    routing.qualified_facts(&checker.dependency_derivable_trait_identities, |facts, key, value| {
        facts.derivable_trait_identities.insert(key, value);
    });
    routing.qualified_facts(&checker.dependency_module_traits, |facts, key, value| {
        facts.module_traits.insert(key, value);
    });
    routing.qualified_facts(&checker.dependency_trait_rust_derive_paths, |facts, key, value| {
        facts.trait_rust_derive_paths.insert(key, value);
    });
    routing.collect_symbols(checker, symbol_ranges);
    routing.facts
}
