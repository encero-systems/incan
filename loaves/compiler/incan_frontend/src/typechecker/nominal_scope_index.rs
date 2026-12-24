//! The nominal scope of the module being imported, kept across imports. Each import reads only the names that changed
//! since the last one, so its cost doesn't grow with the modules imported before it.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use incan_semantics_core::CanonicalSymbolId;
use incan_semantics_core::body_ir::nominal_carrier_key;

use super::TypeChecker;
use super::nominal_names::{DeclarationScope, NominalNamePool, SharedNames};
use crate::nominal_inventory::InventoryRevision;

/// Where a carrier key takes its declaration from while no binding has that spelling: the first name that selects a
/// declaration with the key, then the first declaration retained under it.
#[derive(Default)]
struct CarrierSources {
    names: BTreeSet<String>,
    retained: BTreeSet<CanonicalSymbolId>,
}

/// The module-level names that select a nominal declaration, with what each one depends on.
#[derive(Default)]
pub(super) struct NominalScopeIndex {
    /// The states of the symbol table, the public type identities and the type aliases that this index has read.
    symbols: InventoryRevision,
    public: InventoryRevision,
    aliases: InventoryRevision,
    /// The names that each type alias carries, and the type aliases that carry each name.
    alias_names: HashMap<String, Vec<String>>,
    naming_aliases: HashMap<String, BTreeSet<String>>,
    /// The declaration of each name that a binding or an alias selects.
    bound: HashMap<String, CanonicalSymbolId>,
    carriers: HashMap<String, CarrierSources>,
    /// The complete scope: every bound name, and every carrier key that no binding spells.
    visible: SharedNames,
    /// The scope given to declarations since it last changed.
    scope: Option<Arc<DeclarationScope>>,
    /// Names that changed since the checker last retained the carrier keys of the whole scope.
    unretained: HashSet<String>,
    /// Declarations retained since this index last read them; `None` until its first read.
    retained: Option<Vec<CanonicalSymbolId>>,
    /// How many entries of the scope this index has read or written.
    #[cfg(test)]
    pub(super) entries_built: usize,
}

impl NominalScopeIndex {
    /// Bring the scope up to date with the names that changed.
    fn refresh(&mut self, checker: &mut TypeChecker) {
        let changed = [
            checker.symbols.changed_nominal_bindings().follow(&mut self.symbols),
            checker.public_library_type_identities.follow(&mut self.public),
            checker.type_aliases.follow(&mut self.aliases),
        ];
        let (names, aliases) = match (changed, &self.retained) {
            ([Some(mut names), Some(public), Some(aliases)], Some(_)) => {
                names.extend(public);
                (names, aliases)
            }
            _ => self.restart(checker),
        };
        let names = self.read_aliases(checker, names, &aliases);
        let changed = self.read_bindings(checker, names);
        self.publish(&checker.nominal_name_pool, changed);
    }

    /// Forget every entry and return all names and aliases to read.
    fn restart(&mut self, checker: &TypeChecker) -> (HashSet<String>, HashSet<String>) {
        self.alias_names.clear();
        self.naming_aliases.clear();
        self.bound.clear();
        self.carriers.clear();
        self.visible = SharedNames::default();
        self.scope = None;
        self.unretained.clear();
        self.retained = Some(checker.retained_nominal_carriers.keys().cloned().collect());
        let names = checker
            .symbols
            .module_binding_names()
            .chain(checker.public_library_type_identities.keys())
            .cloned()
            .collect();
        (names, checker.type_aliases.keys().cloned().collect())
    }

    /// Record the names that each changed alias carries. The result adds every name that such an alias, or an alias
    /// whose own binding changed, can bind differently.
    fn read_aliases(
        &mut self,
        checker: &TypeChecker,
        mut names: HashSet<String>,
        aliases: &HashSet<String>,
    ) -> HashSet<String> {
        let rebound = names.iter().filter_map(|name| self.alias_names.get(name)).flatten();
        let mut affected = rebound.cloned().collect::<Vec<_>>();
        for alias in aliases {
            for name in self.alias_names.remove(alias).unwrap_or_default() {
                if let Some(naming) = self.naming_aliases.get_mut(&name) {
                    naming.remove(alias);
                    if naming.is_empty() {
                        self.naming_aliases.remove(&name);
                    }
                }
                affected.push(name);
            }
            let Some(target) = checker.type_aliases.get(alias) else {
                continue;
            };
            let carried = target.nominal_identities.keys().cloned().collect::<Vec<_>>();
            for name in &carried {
                self.naming_aliases
                    .entry(name.clone())
                    .or_default()
                    .insert(alias.clone());
            }
            affected.extend(carried.iter().cloned());
            self.alias_names.insert(alias.clone(), carried);
        }
        names.extend(affected);
        names
    }

    /// Read the binding of each name again, with the declarations retained since the last read. The result holds the
    /// spellings that can select another declaration now.
    fn read_bindings(&mut self, checker: &TypeChecker, names: HashSet<String>) -> HashSet<String> {
        let mut changed = HashSet::new();
        self.count(names.len());
        for name in names {
            let binding = self.binding(checker, &name);
            if binding == self.bound.get(&name) {
                continue;
            }
            let binding = binding.cloned();
            if let Some(key) = self.bound.remove(&name).as_ref().and_then(nominal_carrier_key) {
                if let Some(sources) = self.carriers.get_mut(&key) {
                    sources.names.remove(&name);
                    if sources.names.is_empty() && sources.retained.is_empty() {
                        self.carriers.remove(&key);
                    }
                }
                changed.insert(key);
            }
            if let Some(identity) = binding {
                if let Some(key) = nominal_carrier_key(&identity) {
                    self.carriers.entry(key.clone()).or_default().names.insert(name.clone());
                    changed.insert(key);
                }
                self.bound.insert(name.clone(), identity);
            }
            changed.insert(name);
        }
        let retained = self.retained.replace(Vec::new()).unwrap_or_default();
        self.count(retained.len());
        for identity in retained {
            if let Some(key) = checker.retained_nominal_carriers.get(&identity) {
                self.carriers.entry(key.clone()).or_default().retained.insert(identity);
                changed.insert(key.clone());
            }
        }
        changed
    }

    /// The declaration that a module-level name selects: the public one, else the module's own. An alias in scope
    /// adds the names of its target, and a name that two of these give different declarations selects none.
    fn binding<'a>(&self, checker: &'a TypeChecker, name: &str) -> Option<&'a CanonicalSymbolId> {
        let mut selected = checker
            .public_library_type_identities
            .get(name)
            .and_then(|identity| identity.canonical.as_ref())
            .or_else(|| checker.symbols.module_nominal(name));
        for alias in self.naming_aliases.get(name).into_iter().flatten() {
            if !checker.names_type_alias(alias) {
                continue;
            }
            let target = checker.type_aliases.get(alias);
            let Some(identity) = target.and_then(|target| target.nominal_identities.get(name)) else {
                continue;
            };
            if selected.is_some_and(|selected| selected != identity) {
                return None;
            }
            selected = Some(identity);
        }
        selected
    }

    /// Write each changed spelling into the scope. A binding wins over a carrier key with the same spelling.
    fn publish(&mut self, pool: &NominalNamePool, changed: HashSet<String>) {
        self.count(changed.len());
        for name in changed {
            let selected = self.bound.get(&name).or_else(|| {
                let sources = self.carriers.get(&name)?;
                let bound = sources.names.first().and_then(|name| self.bound.get(name));
                bound.or_else(|| sources.retained.first())
            });
            if selected == self.visible.get(&name) {
                continue;
            }
            match selected {
                Some(identity) => self.visible.insert(pool, &name, identity),
                None => self.visible.remove(&name),
            }
            self.unretained.insert(name);
            self.scope = None;
        }
    }

    /// Share one immutable copy of the scope until it changes.
    fn scope(&mut self) -> Arc<DeclarationScope> {
        let names = &self.visible;
        Arc::clone(
            self.scope
                .get_or_insert_with(|| Arc::new(DeclarationScope::from(names.clone()))),
        )
    }

    /// Count entries of the scope that this index read or wrote, for the tests that bound the work of one import.
    fn count(&mut self, _entries: usize) {
        #[cfg(test)]
        {
            self.entries_built += _entries;
        }
    }
}

impl TypeChecker {
    /// Share the nominal scope of the module whose declarations are being kept. Imports and seals run at module level,
    /// where no local name hides a type.
    pub(super) fn module_nominal_scope(&mut self) -> Arc<DeclarationScope> {
        debug_assert_eq!(self.symbols.current_scope_index(), 0);
        let mut index = std::mem::take(&mut self.nominal_scope_index);
        index.refresh(self);
        let scope = index.scope();
        self.nominal_scope_index = index;
        #[cfg(test)]
        assert_eq!(
            &scope.table(),
            &self.collect_checked_nominal_scope(),
            "the index must select the same declarations as a scope collected from nothing"
        );
        scope
    }

    /// Retain the carrier key of every declaration in the current module's scope. A name that hasn't changed since the
    /// last call already has its key.
    pub(super) fn retain_module_nominal_carriers(&mut self) {
        let changed = std::mem::take(&mut self.nominal_scope_index.unretained);
        let names = self.nominal_scope_index.visible.clone();
        self.retain_nominal_scope_carriers(changed.iter().filter_map(|name| names.get(name)));
    }

    /// Retain one carrier key for each nominal declaration. The declaration scopes that need them are never removed
    /// while a program is checked, so neither are the keys.
    pub(super) fn retain_nominal_scope_carriers<'a>(
        &mut self,
        identities: impl IntoIterator<Item = &'a CanonicalSymbolId>,
    ) {
        for identity in identities {
            if !self.retained_nominal_carriers.contains_key(identity)
                && let Some(key) = nominal_carrier_key(identity)
            {
                self.admit_nominal_carrier(identity, &key);
            }
        }
    }

    /// Retain a declaration under the carrier key that this checker or its provider computed.
    pub(super) fn admit_nominal_carrier(&mut self, identity: &CanonicalSymbolId, key: &str) {
        if self.retained_nominal_carriers.contains_key(identity) {
            return;
        }
        if let Some(retained) = &mut self.nominal_scope_index.retained {
            retained.push(identity.clone());
        }
        self.retained_nominal_carriers.insert(identity.clone(), key.to_owned());
    }
}
