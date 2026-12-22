//! The layouts of the transitive type and trait tables.
//!
//! A layout is either built when it is installed, or deferred: a compiled Loaf's declaration and the remappings its
//! install applies, built the first time a lookup reads it. A compiled Loaf a checker installs therefore costs the
//! layouts its lookups read, not one per declaration. Every table position and every checker that installed one
//! deferred layout shares its single build.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use super::collect::loaf_imports::import_aliases::ImportRemapping;
use super::{TraitInfo, TypeChecker, TypeInfo};
use crate::library_manifest::compiler_records::RecordFamily;
use crate::library_manifest::install_record::InstallExportKind;
use crate::symbols::SymbolKind;

/// The compiled declaration a deferred layout is built from.
#[derive(Debug)]
pub(in crate::typechecker) enum LayoutDeclaration {
    /// An admitted nominal or trait root projection, addressed by its public spelling and record family.
    Root { family: RecordFamily, name: String },
    /// An authored declaration selected by module and spelling.
    Api(String),
    /// The checked API declaration at this target path.
    ApiPath(Vec<String>),
}

impl LayoutDeclaration {
    /// Select the root projection for a nominal export, including when its canonical declaration has another name.
    pub(in crate::typechecker) fn root_nominal(name: &str, kind: Option<InstallExportKind>) -> Option<Self> {
        let family = match kind? {
            InstallExportKind::Model => RecordFamily::Model,
            InstallExportKind::Class => RecordFamily::Class,
            InstallExportKind::Enum => RecordFamily::Enum,
            InstallExportKind::Newtype => RecordFamily::Newtype,
            _ => return None,
        };
        Some(Self::Root {
            family,
            name: name.to_owned(),
        })
    }
}

/// How to build one compiled declaration's layout as its install would: the declaration, then each remapping in
/// order, then the compiled class field provider.
#[derive(Debug)]
pub(in crate::typechecker) struct LayoutRecipe {
    /// The admitted Loaf whose layout this recipe will read.
    pub(in crate::typechecker) library: String,
    pub(in crate::typechecker) declaration: LayoutDeclaration,
    pub(in crate::typechecker) remappings: Vec<ImportRemapping>,
    /// The Loaf a compiled class's fields are marked as provided by, when the install marks them.
    pub(in crate::typechecker) field_provider: Option<String>,
}

/// A table value a layout's symbol kind holds.
pub(in crate::typechecker) trait LayoutValue: Sized {
    /// The value of `kind`, when it is this table's kind.
    fn of_kind(kind: SymbolKind) -> Option<Self>;
}

impl LayoutValue for TypeInfo {
    fn of_kind(kind: SymbolKind) -> Option<Self> {
        match kind {
            SymbolKind::Type(info) => Some(info),
            _ => None,
        }
    }
}

impl LayoutValue for TraitInfo {
    fn of_kind(kind: SymbolKind) -> Option<Self> {
        match kind {
            SymbolKind::Trait(info) => Some(info),
            _ => None,
        }
    }
}

struct LayoutCell<T> {
    value: OnceLock<Option<T>>,
    recipe: Option<LayoutRecipe>,
}

/// One layout of a transitive table.
pub struct TransitiveLayout<T>(Arc<LayoutCell<T>>);

impl<T> Clone for TransitiveLayout<T> {
    /// Another handle on the same layout cell, so every clone sees the layout once any of them builds it.
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<T: std::fmt::Debug> std::fmt::Debug for TransitiveLayout<T> {
    /// Prints the built layout's own `Debug` form, or `deferred layout` while it is still unbuilt.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0.value.get() {
            Some(value) => value.fmt(formatter),
            None => formatter.write_str("deferred layout"),
        }
    }
}

impl<T: LayoutValue> TransitiveLayout<T> {
    /// A layout already built.
    pub fn ready(value: T) -> Self {
        Self(Arc::new(LayoutCell {
            value: OnceLock::from(Some(value)),
            recipe: None,
        }))
    }

    /// A layout built from `recipe` the first time it is read.
    pub(in crate::typechecker) fn deferred(recipe: LayoutRecipe) -> Self {
        Self(Arc::new(LayoutCell {
            value: OnceLock::new(),
            recipe: Some(recipe),
        }))
    }

    /// The layout, built by `checker` the first time it is read. `None` only for a recipe whose declaration is not of
    /// this table's kind or whose admitted layout input could not be read.
    pub fn get(&self, checker: &TypeChecker) -> Option<&T> {
        self.0
            .value
            .get_or_init(|| {
                let recipe = self.0.recipe.as_ref()?;
                T::of_kind(checker.build_deferred_layout(recipe)?)
            })
            .as_ref()
    }
}

/// The values of every layout in `table`, each built if it was deferred.
pub(in crate::typechecker) fn built_table<T: LayoutValue + Clone>(
    table: &crate::nominal_inventory::NominalInventory<Vec<TransitiveLayout<T>>>,
    checker: &TypeChecker,
) -> HashMap<String, Vec<T>> {
    table
        .iter()
        .map(|(name, layouts)| {
            let values = layouts
                .iter()
                .filter_map(|layout| layout.get(checker).cloned())
                .collect();
            (name.clone(), values)
        })
        .collect()
}

/// Layout map contributions of one temporary provider. Lookup reads the live table throughout collection.
#[derive(Default)]
pub(super) struct LayoutWrites {
    types: HashMap<String, Option<usize>>,
    traits: HashMap<String, Option<usize>>,
}

impl LayoutWrites {
    /// Restore the exact table occupants that preceded the provider, releasing its appended layouts.
    pub(super) fn restore(self, checker: &mut TypeChecker) {
        checker.registered_libraries.forget();
        restore_layouts(self.types, &mut checker.transitive_pub_types);
        restore_layouts(self.traits, &mut checker.transitive_pub_traits);
    }
}

impl TypeChecker {
    /// Append or preserve a type layout at the ordinary table entry while tracking active component writes.
    pub(super) fn transitive_type_entry(
        &mut self,
        name: String,
    ) -> std::collections::hash_map::Entry<'_, String, Vec<TransitiveLayout<TypeInfo>>> {
        let entry = self.transitive_pub_types.entry(name);
        if let Some(writes) = &mut self.component_layout_writes {
            remember_layout_entry(&mut writes.types, &entry);
        }
        entry
    }

    /// Append or preserve a trait layout at the ordinary table entry while tracking active component writes.
    pub(super) fn transitive_trait_entry(
        &mut self,
        name: String,
    ) -> std::collections::hash_map::Entry<'_, String, Vec<TransitiveLayout<TraitInfo>>> {
        let entry = self.transitive_pub_traits.entry(name);
        if let Some(writes) = &mut self.component_layout_writes {
            remember_layout_entry(&mut writes.traits, &entry);
        }
        entry
    }
}

/// Keep only the original extent of a touched name. Collection may append to a layout or create it once.
fn remember_layout_entry<T>(
    writes: &mut HashMap<String, Option<usize>>,
    entry: &std::collections::hash_map::Entry<'_, String, Vec<TransitiveLayout<T>>>,
) {
    use std::collections::hash_map::Entry;
    if writes.contains_key(entry.key()) {
        return;
    }
    let previous = match entry {
        Entry::Occupied(occupied) => Some(occupied.get().len()),
        Entry::Vacant(_) => None,
    };
    writes.insert(entry.key().clone(), previous);
}

/// Undo one append-only overlay by visiting only its recorded names.
fn restore_layouts<T>(
    writes: HashMap<String, Option<usize>>,
    table: &mut crate::nominal_inventory::NominalInventory<Vec<TransitiveLayout<T>>>,
) {
    for (name, previous) in writes {
        match previous {
            Some(length) => {
                if let Some(values) = table.get_mut(&name) {
                    values.truncate(length);
                }
            }
            None => {
                table.remove(&name);
            }
        }
    }
}
