//! Stable work ordering and explicit lookup authority for same-spelled native definitions.

use rustc_hir::def_id::DefPathHash;

use super::{BTreeMap, BTreeSet, DefId, RustItemMetadata, TyCtxt};
use incan_lang::interop::metadata::rust_thread_safety_owner;
use incan_lang::interop::rust_thread_safety_key;

/// Schedule native definitions by rustc's stable, crate-qualified identity, never hash-table iteration order.
pub(super) fn ordered_definitions(
    tcx: TyCtxt<'_>,
    definitions: impl IntoIterator<Item = DefId>,
) -> BTreeMap<DefPathHash, DefId> {
    definitions
        .into_iter()
        .map(|def| (tcx.def_path_hash(def), def))
        .collect()
}

/// An unspellable lookup address for one exact definition, independent of its non-unique printed path.
pub(super) fn private_binding(tcx: TyCtxt<'_>, def: DefId) -> String {
    format!(
        "\0native:{}::{:016x}",
        tcx.crate_name(def.krate),
        tcx.def_path_hash(def).local_hash().as_u64(),
    )
}

/// Retain all reached definitions while withholding ambiguous printed paths. Request-owned state remembers collisions
/// and resolves each queried owner path once; neither table can outlive the extraction's rustc context.
#[derive(Default)]
pub(super) struct DefinitionPaths {
    ambiguous: BTreeSet<String>,
    selections: BTreeMap<String, Option<DefId>>,
}

impl DefinitionPaths {
    /// Keep exact Rust namespace selections, including associated constants declared in value scopes. An unresolved
    /// scoped spelling gets a private address immediately, even when its sibling enters only through source analysis.
    /// Moving colliding metadata preserves each candidate payload without cloning it.
    pub(super) fn record(
        &mut self,
        tcx: TyCtxt<'_>,
        facts: &mut BTreeMap<String, RustItemMetadata>,
        definitions: &mut BTreeMap<String, DefId>,
        path: String,
        def: DefId,
        item: RustItemMetadata,
    ) -> String {
        if super::declarations::has_lexical_scope(tcx, def) && self.selection(tcx, &path) != Some(def) {
            let binding = exact_binding(tcx, &path, def);
            store(facts, definitions, &path, binding.clone(), def, item);
            return binding;
        }
        if let Some(previous) = definitions.get(&path).copied().filter(|previous| *previous != def) {
            let selected = self.selection(tcx, &path);
            if selected == Some(previous) {
                let binding = exact_binding(tcx, &path, def);
                store(facts, definitions, &path, binding.clone(), def, item);
                return binding;
            }
            if let Some(previous_item) = facts.remove(&path) {
                definitions.remove(&path);
                let binding = exact_binding(tcx, &path, previous);
                store(facts, definitions, &path, binding.clone(), previous, previous_item);
                if let Some(mut object) = facts.remove(&format!("dyn {path}")) {
                    object.canonical_path = format!("dyn {binding}");
                    facts.insert(object.canonical_path.clone(), object);
                }
            }
            if selected != Some(def) {
                self.ambiguous.insert(path.clone());
            }
        }
        let binding = if self.ambiguous.contains(&path) {
            exact_binding(tcx, &path, def)
        } else {
            path.clone()
        };
        store(facts, definitions, &path, binding.clone(), def, item);
        binding
    }

    /// Resolve an owner once for this closure, sharing the answer with any repeated scoped spelling or storage key.
    fn selection(&mut self, tcx: TyCtxt<'_>, path: &str) -> Option<DefId> {
        let owner = rust_thread_safety_owner(path).unwrap_or(path);
        if let Some(selected) = self.selections.get(owner) {
            return *selected;
        }
        let selected = super::resolve(tcx, owner, false);
        self.selections.insert(owner.to_owned(), selected);
        selected
    }
}

/// Keep auxiliary storage selectors in the same namespace as their exact nominal owner.
fn exact_binding(tcx: TyCtxt<'_>, path: &str, def: DefId) -> String {
    let binding = private_binding(tcx, def);
    if rust_thread_safety_owner(path).is_some() {
        rust_thread_safety_key(&binding)
    } else {
        binding
    }
}

/// Move an item's lookup projection without changing its printed definition path or native declaration identity.
fn store(
    facts: &mut BTreeMap<String, RustItemMetadata>,
    definitions: &mut BTreeMap<String, DefId>,
    path: &str,
    binding: String,
    def: DefId,
    mut item: RustItemMetadata,
) {
    if binding != path {
        if item.definition_path.is_none() && rust_thread_safety_owner(path).is_none() {
            item.definition_path = Some(path.to_owned());
        }
        item.canonical_path.clone_from(&binding);
    }
    definitions.insert(binding.clone(), def);
    facts.insert(binding, item);
}
