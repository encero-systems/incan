//! How a consumer reads the type names in a compiled library's published declarations.
//!
//! A published field, parameter or return type names a type the way its declaring module spells it: through the
//! module's own declarations and its imports, private ones included (`from loaf.search.models import Nomination` in
//! `search/exact.incn`). The consumer resolves most of those spellings through the package root's public names, which
//! is right exactly when the root publishes the same declaration under the same name. The declaration scopes here
//! cover every other spelling: a type only a submodule or facade publishes, and a root name that names a different
//! declaration. Each such spelling maps to the declaration's provider-qualified key, whose identity and members come
//! from the declaration itself.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::api_metadata::{
    ApiDeclaration, CheckedApiMetadataPackage, is_package_root_module, resolve_api_alias_target,
};
use crate::library_manifest::declaration_records::qualified_name;
use crate::library_manifest::install_record::{
    InstallDeclaration, InstallDeclarationKind, InstallScopeTarget, LoafInstallRecord,
};
use crate::library_manifest::{CanonicalIdentityExport, LibraryManifest, resolved_type_from_manifest_type_ref};
use crate::nominal_inventory::InventoryRevision;
use crate::symbols::SymbolKind;
use crate::typechecker::transitive_layouts::{LayoutDeclaration, LayoutRecipe};
use crate::typechecker::{TypeChecker, canonical_public_library_type_name};
use incan_semantics_core::CanonicalSymbolId;

/// The compiled libraries whose recorded declarations are all in the checker's identity, layout and alias tables.
/// Whatever clears or rolls back one of those tables forgets them, so the next lookup registers the library again.
#[derive(Debug, Default)]
pub(in crate::typechecker) struct RegisteredLibraries {
    names: HashSet<String>,
    /// The state of the identity table after each library's canonical type rows were last installed in it.
    canonical_types: HashMap<String, InventoryRevision>,
    /// How many recorded declarations registration has read.
    #[cfg(test)]
    pub(in crate::typechecker) declarations_read: usize,
}

impl RegisteredLibraries {
    /// Register every library again at its next lookup.
    pub(in crate::typechecker) fn forget(&mut self) {
        self.names.clear();
    }

    /// Whether the identity table still is as the last installation of the library's canonical type rows left it.
    pub(super) fn holds_canonical_types(&self, library: &str, table: &InventoryRevision) -> bool {
        self.canonical_types.get(library) == Some(table)
    }

    /// Record the state in which the identity table holds the library's canonical type rows.
    pub(super) fn installed_canonical_types(&mut self, library: &str, table: InventoryRevision) {
        self.canonical_types.insert(library.to_owned(), table);
    }
}

impl TypeChecker {
    /// The provider-qualified key a consumer uses for the nominal declaration `name` of `module_path` in `library`.
    ///
    /// A root-module declaration is keyed by its root public name, as the root's own exports are. Any other declaration
    /// is keyed by its module path, the key a module-namespace import of it already uses.
    pub(in crate::typechecker) fn declaration_type_key(library: &str, module_path: &[String], name: &str) -> String {
        if is_package_root_module(module_path) {
            return canonical_public_library_type_name(library, name);
        }
        let path = module_path
            .iter()
            .map(String::as_str)
            .chain(std::iter::once(name))
            .collect::<Vec<_>>()
            .join("::");
        canonical_public_library_type_name(library, &path)
    }

    /// Follow the spelling `name` in the checked API module `module_path` to its type or trait declaration, returning
    /// the declaring module and the declared name.
    ///
    /// An alias, public or private, is followed to its target as the module wrote it, through as many modules as the
    /// chain crosses. The selected Loaf's namespace grant authenticates same-package imports before its binding root
    /// translates them to manifest paths; a matching package name alone grants no ownership.
    /// A spelling that reaches no type or trait declaration of this package, such as an import from another package,
    /// a function or a cycle, yields `None`.
    fn api_nominal_declaration_path(
        &self,
        library: &str,
        api: &CheckedApiMetadataPackage,
        module_path: &[String],
        name: &str,
    ) -> Option<(Vec<String>, String)> {
        let mut module_path = module_path.to_vec();
        let mut name = name.to_string();
        let mut visited = HashSet::new();
        loop {
            if !visited.insert((module_path.clone(), name.clone())) {
                return None;
            }
            let module = api.modules.iter().find(|module| module.module_path == module_path)?;
            let declaration = module
                .declarations
                .iter()
                .filter(|declaration| Self::api_declaration_name(declaration) == name)
                .min_by_key(|declaration| matches!(declaration, ApiDeclaration::Alias(_)))?;
            match declaration {
                ApiDeclaration::Model(_)
                | ApiDeclaration::Class(_)
                | ApiDeclaration::Enum(_)
                | ApiDeclaration::Newtype(_)
                | ApiDeclaration::TypeAlias(_)
                | ApiDeclaration::Trait(_) => return Some((module_path, name)),
                ApiDeclaration::Alias(alias) => {
                    let target = resolve_api_alias_target(&module_path, &alias.target_path);
                    let binding_root = self
                        .loaves
                        .entry(library)
                        .filter(|entry| entry.owns(&target))
                        .map(|entry| entry.binding_root());
                    let target = binding_root
                        .as_ref()
                        .and_then(|root| target.strip_prefix(root.as_slice()))
                        .unwrap_or(&target);
                    let (target_name, target_module) = target.split_last()?;
                    name = target_name.clone();
                    module_path = target_module.to_vec();
                }
                _ => return None,
            }
        }
    }

    /// Build the declaration scopes that installing this Loaf needs, without embedding the consumer's binding key.
    ///
    /// A spelling is left out when the root publishes the same declaration under it, so the root's existing mapping,
    /// including a consumer's own import of that name, keeps spelling it. A manifest without canonical identities
    /// gives no evidence that two paths name one declaration and yields no entries.
    pub(super) fn manifest_declaration_scopes(
        &self,
        library: &str,
        manifest: &LibraryManifest,
    ) -> HashMap<Vec<String>, BTreeMap<String, InstallScopeTarget>> {
        let Some(api) = manifest.contract_metadata.api.as_ref() else {
            return HashMap::new();
        };
        let graph = &manifest.contract_metadata.identity_graph;
        let package_path = |segments: &[String], name: &str| {
            std::iter::once(manifest.name.clone())
                .chain(segments.iter().cloned())
                .chain(std::iter::once(name.to_string()))
                .collect::<Vec<_>>()
        };
        let mut scopes = HashMap::new();
        for module in &api.modules {
            let mut scope = BTreeMap::new();
            for declaration in &module.declarations {
                let name = Self::api_declaration_name(declaration);
                let Some((declaring_module, declared_name)) =
                    self.api_nominal_declaration_path(library, api, &module.module_path, name)
                else {
                    continue;
                };
                if is_package_root_module(&declaring_module) {
                    continue;
                }
                let Some(declared) = graph.canonical_for_public_path(&package_path(&declaring_module, &declared_name))
                else {
                    continue;
                };
                if graph.canonical_for_public_path(&package_path(&[], name)).as_ref() == Some(&declared) {
                    continue;
                }
                scope.insert(
                    name.to_string(),
                    InstallScopeTarget {
                        module: declaring_module,
                        name: declared_name,
                    },
                );
            }
            if !scope.is_empty() {
                scopes.insert(module.module_path.clone(), scope);
            }
        }
        scopes
    }

    /// Return the declaration scope of one checked API module of `library`: from the module's own type scope record
    /// when the Loaf's records hold one that followed its spellings as this index binds the Loaf, and otherwise from
    /// `manifest`, building the library's scopes once.
    pub(super) fn pub_library_declaration_scope(
        &mut self,
        library: &str,
        manifest: &LibraryManifest,
        module_path: &[String],
    ) -> HashMap<String, String> {
        if let Some(scope) = self.installed_declaration_scope(library, module_path) {
            return scope;
        }
        if !self.pub_library_declaration_scopes.contains_key(library) {
            let scopes = self
                .manifest_declaration_scopes(library, manifest)
                .into_iter()
                .map(|(module, scope)| (module, Self::bind_declaration_scope(library, &scope)))
                .collect();
            self.pub_library_declaration_scopes.insert(library.to_string(), scopes);
        }
        self.pub_library_declaration_scopes
            .get(library)
            .and_then(|scopes| scopes.get(module_path))
            .cloned()
            .unwrap_or_default()
    }

    /// Bind the module's authenticated type-scope record under this consumer's Loaf key when the namespace agrees.
    fn installed_declaration_scope(&self, library: &str, module_path: &[String]) -> Option<HashMap<String, String>> {
        let standard = self.loaves.admitted(library)?.binding_root == ["std"];
        let scope = self.loaves.type_scope(library, module_path).ok()??;
        if standard != scope.standard {
            return None;
        }
        Some(
            scope
                .names
                .iter()
                .filter(|(_, declared)| declared.scoped)
                .map(|(spelling, declared)| {
                    let key = Self::declaration_type_key(library, &declared.module, &declared.name);
                    (spelling.clone(), key)
                })
                .collect(),
        )
    }

    /// Bind a stored declaration scope to the key by which this consumer knows the Loaf.
    fn bind_declaration_scope(library: &str, scope: &BTreeMap<String, InstallScopeTarget>) -> HashMap<String, String> {
        scope
            .iter()
            .map(|(spelling, target)| {
                let key = Self::declaration_type_key(library, &target.module, &target.name);
                (spelling.clone(), key)
            })
            .collect()
    }

    /// Read the module's scope from its own record or the scope carried by the admitted install record.
    pub(super) fn recorded_declaration_scope(
        &self,
        library: &str,
        record: &LoafInstallRecord,
        module_path: &[String],
    ) -> HashMap<String, String> {
        self.installed_declaration_scope(library, module_path)
            .or_else(|| {
                record
                    .modules
                    .iter()
                    .find(|module| module.module_path == module_path)
                    .map(|module| Self::bind_declaration_scope(library, &module.type_scope))
            })
            .unwrap_or_default()
    }

    /// Rewrite the type names in `kind`, a symbol built from the declaration `canonical` identifies, through its
    /// declaring module's scope.
    ///
    /// The identity graph's direct entry for the declaration names its declaring module. Names the scope does not
    /// cover are left for the caller's root and import remapping.
    pub(in crate::typechecker) fn remap_symbol_kind_through_declaring_module(
        &mut self,
        library: &str,
        manifest: &LibraryManifest,
        canonical: Option<&CanonicalSymbolId>,
        kind: &mut SymbolKind,
    ) {
        let Some(declaring_module) = canonical.and_then(|canonical| Self::declaring_module_path(manifest, canonical))
        else {
            return;
        };
        let scope = self.pub_library_declaration_scope(library, manifest, &declaring_module);
        self.remap_symbol_kind_with_import_aliases(kind, &scope);
    }

    /// The module that declares `canonical` in `manifest`'s identity graph: the module of its direct export, or, for a
    /// partial, which the graph publishes as a partial projection rather than a direct export, the module that declares
    /// the partial.
    fn declaring_module_path(manifest: &LibraryManifest, canonical: &CanonicalSymbolId) -> Option<Vec<String>> {
        let graph = &manifest.contract_metadata.identity_graph;
        let source_path = graph.declaration_source_path(canonical).or_else(|| {
            graph
                .exports
                .iter()
                .find(|entry| {
                    matches!(
                        entry.projection,
                        crate::library_manifest::ExportIdentityProjection::Partial { .. }
                    ) && entry
                        .canonical
                        .as_ref()
                        .is_some_and(|candidate| candidate.represents(canonical))
                })
                .map(|entry| entry.source_path.as_slice())
        })?;
        let (_, module_path) = source_path.split_last()?;
        Some(module_path.to_vec())
    }

    /// `remapping` composed after the scope of the module that declares `canonical`, as
    /// [`Self::remap_symbol_kind_through_declaring_module`] and then `remapping` read a type spelling: a spelling the
    /// declaring module's scope maps is mapped on through `remapping`, and any other through `remapping` alone. Without
    /// a declaring module in the identity graph it is `remapping`.
    pub(in crate::typechecker) fn remapping_through_declaring_module(
        &mut self,
        library: &str,
        manifest: &LibraryManifest,
        canonical: Option<&CanonicalSymbolId>,
        remapping: &super::loaf_imports::import_aliases::ImportRemapping,
    ) -> super::loaf_imports::import_aliases::ImportRemapping {
        use super::loaf_imports::import_aliases::ImportAliases;
        let Some(declaring_module) = canonical.and_then(|canonical| Self::declaring_module_path(manifest, canonical))
        else {
            return remapping.clone();
        };
        let mut declaring_scope = self.pub_library_declaration_scope(library, manifest, &declaring_module);
        for key in declaring_scope.values_mut() {
            if let Some(selected) = remapping.replacement(key) {
                *key = selected;
            }
        }
        remapping.clone().with_spelling(declaring_scope)
    }

    /// Register every nominal declaration a submodule of `library` publishes under its declaration key: its identity,
    /// and its members with their type names read in the declaring module's scope, then through `root_remapping`.
    ///
    /// These keys are what the declaration scopes map spellings to, so a field whose type only a submodule publishes
    /// resolves to that declaration's fields and methods. A key another path registered first keeps its entry.
    ///
    /// Every member lookup through a public module calls this for the whole library, so a library that is already
    /// registered is skipped.
    pub(super) fn register_pub_library_declarations(
        &mut self,
        library: &str,
        root_remapping: &super::loaf_imports::import_aliases::ImportRemapping,
    ) {
        if let Some(record) = self.prepared_install_record(library) {
            self.register_recorded_declarations(library, &record, root_remapping);
        }
    }

    /// Replay the library's recorded declarations once for as long as the tables keep them.
    pub(super) fn register_recorded_declarations(
        &mut self,
        library: &str,
        record: &LoafInstallRecord,
        root_remapping: &super::loaf_imports::import_aliases::ImportRemapping,
    ) {
        if self.registered_libraries.names.contains(library) {
            #[cfg(test)]
            self.assert_recorded_declarations_kept(library, record, root_remapping);
            return;
        }
        #[cfg(test)]
        {
            let declarations = record.modules.iter().map(|module| module.declarations.len());
            self.registered_libraries.declarations_read += declarations.sum::<usize>();
        }
        self.replay_recorded_declarations(library, record, root_remapping);
        self.registered_libraries.names.insert(library.to_owned());
    }

    /// Panic when a table lost a declaration of a library that still counts as registered: a second replay adds
    /// nothing to complete tables.
    #[cfg(test)]
    fn assert_recorded_declarations_kept(
        &mut self,
        library: &str,
        record: &LoafInstallRecord,
        root_remapping: &super::loaf_imports::import_aliases::ImportRemapping,
    ) {
        let sizes = |checker: &Self| {
            [
                checker.public_library_type_identities.len(),
                checker.transitive_pub_types.len(),
                checker.transitive_pub_traits.len(),
                checker.type_aliases.len(),
            ]
        };
        let before = sizes(self);
        self.replay_recorded_declarations(library, record, root_remapping);
        assert_eq!(before, sizes(self), "`{library}` lost a registered declaration");
    }

    /// Replay the declaration identities, alias targets and deferred layouts from the admitted install record.
    /// A root trait's enclosing identity comes from the root export, whose public path omits the physical module.
    fn replay_recorded_declarations(
        &mut self,
        library: &str,
        record: &LoafInstallRecord,
        root_remapping: &super::loaf_imports::import_aliases::ImportRemapping,
    ) {
        for module in &record.modules {
            let mut scope = None;
            for declared in &module.declarations {
                if is_package_root_module(&module.module_path)
                    && !matches!(
                        declared.kind,
                        InstallDeclarationKind::TypeAlias | InstallDeclarationKind::Trait
                    )
                {
                    continue;
                }
                let key = Self::declaration_type_key(library, &module.module_path, &declared.name);
                if !self.public_library_type_identities.contains_key(&key) {
                    let mut source_path = module.module_path.clone();
                    source_path.push(declared.name.clone());
                    let canonical = if is_package_root_module(&module.module_path)
                        && declared.kind == InstallDeclarationKind::Trait
                    {
                        record.identity_graph.canonical_for_public_name(&declared.name)
                    } else {
                        declared.canonical.as_ref().and_then(CanonicalIdentityExport::hydrate)
                    };
                    let declaration_path = canonical
                        .as_ref()
                        .and_then(|canonical| record.identity_graph.declaration_source_path(canonical));
                    let identity =
                        self.replayed_type_identity(library, declaration_path.unwrap_or(&source_path), canonical);
                    self.public_library_type_identities.insert(key.clone(), identity);
                }
                if self.transitive_pub_types.contains_key(&key)
                    || self.transitive_pub_traits.contains_key(&key)
                    || self.type_aliases.contains_key(&key)
                {
                    continue;
                }
                let scope = scope.get_or_insert_with(|| {
                    root_remapping.clone().with_spelling(self.recorded_declaration_scope(
                        library,
                        record,
                        &module.module_path,
                    ))
                });
                let position = LayoutDeclaration::Api(qualified_name(&module.module_path, &declared.name));
                let scope = scope.clone();
                self.cache_declared_library_type(library, key, declared, position, scope);
            }
        }
    }

    /// Cache each type in its checked declaration scope, including transparent aliases referenced by signatures
    /// without an explicit consumer import. Source aliases resolve through the same scope as fields and methods.
    ///
    /// A model, class, enum, newtype or trait is deferred to the first lookup that reads it, built from the
    /// declaration at `position`.
    fn cache_declared_library_type(
        &mut self,
        library: &str,
        key: String,
        declared: &InstallDeclaration,
        position: LayoutDeclaration,
        scope: super::loaf_imports::import_aliases::ImportRemapping,
    ) {
        if declared.kind == InstallDeclarationKind::TypeAlias {
            let Some(alias_target) = declared.alias_target.as_ref() else {
                return;
            };
            let mut target = resolved_type_from_manifest_type_ref(alias_target);
            Self::remap_resolved_type_with_import_aliases(&mut target, &scope);
            self.set_type_alias_target(
                key,
                crate::typechecker::TypeAliasTarget {
                    nominal_identities: Default::default(),
                    type_params: declared.type_params.iter().map(|param| param.name.clone()).collect(),
                    target,
                },
            );
            return;
        }
        let recipe = LayoutRecipe {
            library: library.to_owned(),
            declaration: position,
            remappings: vec![scope],
            field_provider: Some(library.to_owned()),
        };
        match declared.kind {
            InstallDeclarationKind::Model
            | InstallDeclarationKind::Class
            | InstallDeclarationKind::Enum
            | InstallDeclarationKind::Newtype => {
                let declaration = self
                    .public_library_type_identities
                    .get(&key)
                    .and_then(|identity| identity.canonical.as_ref())
                    .cloned();
                let layout = self.deferred_layout(recipe);
                self.cache_retained_nominal_layout(declaration.as_ref(), &layout);
                self.transitive_type_entry(key).or_default().push(layout);
            }
            InstallDeclarationKind::Trait => {
                let layout = self.deferred_layout(recipe);
                self.transitive_trait_entry(key).or_default().push(layout);
            }
            InstallDeclarationKind::TypeAlias => {}
        }
    }
}
