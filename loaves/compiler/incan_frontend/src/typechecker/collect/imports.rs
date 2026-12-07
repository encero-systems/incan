//! Import collection: the one dispatch from an import declaration to its home. A module of a compiled Loaf
//! (`pub::<key>` or a `std.*` namespace of a standard package) is bound from the Loaf's manifest (`loaf_imports`), a
//! `rust::` path from Rust metadata (`rust_imports`), and anything else from the program's own source modules (here).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::ast::{Ident, ImportDecl, ImportItem, ImportKind, ImportPath, Span};
use crate::diagnostics::errors;
use crate::module::{ExportedSymbol, canonicalize_source_module_segments};
use crate::symbols::{ModuleInfo, ResolvedType, Symbol, SymbolId, SymbolKind, SymbolTable, TypeInfo, VariableInfo};
use crate::typechecker::collect::loaf_imports::LoafImport;
use crate::typechecker::{ImportedRegistryDefinitionInfo, PartialProjectionInfo, TypeChecker};
use incan_lang::lang::stdlib::{self, is_typechecker_only_stdlib};
use incan_semantics_core::CanonicalSymbolId;

impl TypeChecker {
    /// Reject source names that shadow reserved root namespaces or protected builtin bindings.
    pub(super) fn validate_root_namespace(&mut self, name: &str, span: Span) {
        self.validate_protected_builtin_binding(name, span);
        if name == stdlib::STDLIB_ROOT || name == "rust" {
            self.errors.push(errors::reserved_root_namespace(name, span));
        }
    }

    /// Preserve a module import's own source root while rejecting another reserved root and protected bindings.
    /// Compiled Loaf paths carry that source root explicitly because their physical package key is not source syntax.
    pub(super) fn validate_module_import_binding(&mut self, name: &str, source_root: Option<&str>, span: Span) {
        if source_root == Some(name) {
            self.validate_protected_builtin_binding(name, span);
        } else {
            self.validate_root_namespace(name, span);
        }
    }

    /// Register an import declaration in the symbol table.
    pub(super) fn collect_import(&mut self, import: &ImportDecl, span: Span) {
        let refused = self.validate_import_visibility(import, span);
        match &import.kind {
            ImportKind::Module(path) => {
                self.collect_module_import(path, import.alias.as_ref(), &refused, span);
            }
            ImportKind::From { module, items } => {
                self.collect_from_imports(module, items, &refused, span);
                self.refuse_republished_import_loops(import.visibility, module, items, span);
            }
            ImportKind::PubLibrary { library, path } => {
                let target = LoafImport {
                    key: library.clone(),
                    module: path.clone(),
                };
                self.collect_loaf_module_import(&target, import.alias.as_ref(), None, span);
            }
            ImportKind::PubFrom { library, path, items } => {
                let target = LoafImport {
                    key: library.clone(),
                    module: path.clone(),
                };
                self.collect_loaf_from_imports(&target, items, span);
            }
            ImportKind::Python(pkg) => {
                // The grammar reserves the form, but nothing provides a Python module (#1561). The name is still bound
                // so its uses do not add unknown-symbol errors to the refusal.
                self.errors.push(errors::python_import_unsupported(pkg, span));
                let name = import.alias.clone().unwrap_or_else(|| pkg.clone());
                self.validate_root_namespace(&name, span);
                self.define_import_symbol(name, vec![pkg.clone()], true, None, span);
            }
            ImportKind::RustCrate { crate_name, path, .. } => {
                self.collect_rust_crate_import(crate_name, path, import.alias.as_ref(), span);
            }
            ImportKind::RustFrom {
                crate_name,
                path,
                items,
                ..  // version, features: not used here
            } => {
                self.collect_rust_from_imports(crate_name, path, items, span);
            }
        }
    }

    /// Return whether `path` is spelled from the `std` root: a standard-library path rather than a source module.
    pub(in crate::typechecker) fn is_standard_path(path: &ImportPath) -> bool {
        path.parent_levels == 0
            && !path.is_absolute
            && path.segments.first().map(String::as_str) == Some(stdlib::STDLIB_ROOT)
    }

    /// The Loaf import a `std.*` path reaches: a standard package other than the program's own owns its namespace root.
    pub(super) fn std_loaf_import(&self, path: &ImportPath) -> Option<LoafImport> {
        if !Self::is_standard_path(path) || self.owns_standard_module(&path.segments) {
            return None;
        }
        self.standard_loaf_import(&path.segments)
    }

    /// Return whether `path` is a `std.*` module nothing provides: no standard package owns it, it is not one of the
    /// program's own standard modules, and the compiler does not declare it.
    pub(super) fn is_unknown_standard_module(&self, path: &ImportPath) -> bool {
        Self::is_standard_path(path)
            && path.segments.len() > 1
            && !self.owns_standard_module(&path.segments)
            && !is_typechecker_only_stdlib(&path.segments)
            && self.loaves.admitted_owner_of(&path.segments).is_none()
    }

    /// Collect a plain module import.
    ///
    /// The import binds the last segment it spells (or its alias); a `std.<namespace>.prelude` path resolves as the
    /// namespace's module.
    pub(super) fn collect_module_import(
        &mut self,
        written_path: &ImportPath,
        alias: Option<&Ident>,
        refused: &HashMap<String, Option<ImportPath>>,
        span: Span,
    ) {
        let prelude_namespace = Self::stdlib_prelude_import_namespace(written_path);
        let path = prelude_namespace.as_ref().unwrap_or(written_path);
        let name = alias.cloned().unwrap_or_else(|| {
            written_path
                .segments
                .last()
                .cloned()
                .unwrap_or_else(|| "module".to_string())
        });
        if let Some(target) = self.std_loaf_import(path) {
            self.collect_loaf_module_import(&target, Some(&name), Some(stdlib::STDLIB_ROOT), span);
            return;
        }
        // Reject `import std.f64.consts` - unknown stdlib module; suggest `import rust::std::f64::consts`.
        if self.is_unknown_standard_module(path) {
            self.errors
                .push(errors::unknown_stdlib_module(&path.segments.join("."), span));
            return;
        }

        if let Some(item) = path.segments.last()
            && let Some(exporter) = refused.get(item)
        {
            self.recover_refused_source_item(
                exporter.as_ref(),
                &ImportItem {
                    name: item.clone(),
                    alias: alias.cloned(),
                },
                span,
            );
            return;
        }
        // `import a::b::C` is ambiguous: it can name a module, or an item inside its parent module. Module
        // resolution already tries the full path and then the parent (see `module::source_import_candidates`), and
        // symbol collection has to follow the same order or the two disagree about what was imported.
        if let Some(resolved) = self.resolved_source_module_path(path) {
            self.validate_module_import_binding(&name, path.segments.first().map(String::as_str), span);
            let identity = SymbolTable::module_path_identity(&resolved);
            self.define_import_symbol(name, resolved, false, identity, span);
            return;
        }
        if self.collect_module_import_as_item(path, alias, span) {
            return;
        }
        // These namespaces are supplied by the compiler and never have a source graph node.
        if Self::is_standard_path(path) && (path.segments.len() == 1 || is_typechecker_only_stdlib(&path.segments))
            || (!path.is_absolute && path.parent_levels == 0 && path.segments.as_slice() == [stdlib::STDLIB_THIS])
        {
            self.validate_module_import_binding(&name, path.segments.first().map(String::as_str), span);
            self.define_import_symbol(name, path.segments.clone(), false, None, span);
            return;
        }
        self.refuse_unresolved_source_import(path, span);
    }

    /// Return the import path of the namespace a `std.<namespace>.prelude` import path names, or `None` for any other
    /// path.
    ///
    /// A namespace's `prelude` is the namespace's own module (see [`stdlib::stdlib_prelude_module_namespace`]), so the
    /// import resolves through the namespace, the path its provider claims and lowering emits (#1561).
    pub(super) fn stdlib_prelude_import_namespace(path: &ImportPath) -> Option<ImportPath> {
        if path.parent_levels != 0 || path.is_absolute {
            return None;
        }
        stdlib::stdlib_prelude_module_namespace(&path.segments).map(|segments| ImportPath {
            segments: segments.to_vec(),
            is_absolute: false,
            parent_levels: 0,
        })
    }

    /// Bind `import module::item` as the item it names, with the declaration's own symbol kind.
    ///
    /// Without this the last segment was bound as if it were a module: the name resolved, so nothing reported an
    /// error, but the binding carried no signature and every call through it inferred `Unknown`. A local assigned
    /// from such a call then had no type, and arithmetic on it failed with `expected 'numeric', found '? + ?'` —
    /// pointing at the arithmetic rather than at the import that caused it (#1407).
    ///
    /// Routes through the same symbol definition `from module import item` uses, so the two import spellings cannot
    /// disagree about what a given item is.
    pub(super) fn collect_module_import_as_item(
        &mut self,
        path: &ImportPath,
        alias: Option<&Ident>,
        span: Span,
    ) -> bool {
        if path.segments.len() < 2 {
            return false;
        }
        let Some((item_name, parent_segments)) = path.segments.split_last() else {
            return false;
        };
        let parent = ImportPath {
            segments: parent_segments.to_vec(),
            is_absolute: path.is_absolute,
            parent_levels: path.parent_levels,
        };
        let item = ImportItem {
            name: item_name.clone(),
            alias: alias.cloned(),
        };
        let Some(owner) = self.resolved_source_module_path(&parent).map(ImportPath::absolute) else {
            return false;
        };
        self.materialize_source_dependency_import(&parent, &owner, &item, span)
    }

    /// Resolve a source import to the exact module graph node that accepted it.
    ///
    /// This mirrors member-resolution candidate order and refuses ambiguous suffix recovery. The path written by the
    /// user is not necessarily the declaration owner for a sibling-relative import, so it cannot itself be identity
    /// evidence.
    pub(in crate::typechecker) fn resolved_source_module_path(&self, path: &ImportPath) -> Option<Vec<String>> {
        let base = self.current_module_path.as_deref().unwrap_or_default();
        for candidate in self.dependency_source_import_candidates(base, path) {
            let key = candidate.join("_");
            if self.has_source_module(&key) {
                return Some(
                    self.dependency_module_path_segments
                        .get(&key)
                        .cloned()
                        .unwrap_or(candidate),
                );
            }
        }
        None
    }

    /// Return whether the canonical key names a collected source module, including an empty one.
    fn has_source_module(&self, key: &str) -> bool {
        self.dependency_module_path_segments.contains_key(key)
            || self.dependency_exports.contains_key(key)
            || self.dependency_member_symbols.contains_key(key)
    }

    /// Check an already selected source namespace's child without resolving from the consumer's directory.
    pub(in crate::typechecker) fn bound_source_submodule(&self, path: &[String]) -> bool {
        self.has_source_module(&path.join("_"))
    }

    /// Collect a `from module import item, ...` declaration.
    ///
    /// A `std.<namespace>.prelude` path resolves as the namespace's module.
    pub(super) fn collect_from_imports(
        &mut self,
        written_module: &ImportPath,
        items: &[ImportItem],
        refused: &HashMap<String, Option<ImportPath>>,
        span: Span,
    ) {
        let prelude_namespace = Self::stdlib_prelude_import_namespace(written_module);
        let module = prelude_namespace.as_ref().unwrap_or(written_module);
        if let Some(target) = self.std_loaf_import(module) {
            self.collect_loaf_from_imports(&target, items, span);
            return;
        }
        if Self::is_standard_path(module) && module.segments.len() == 1 {
            for item in items {
                self.collect_std_root_import(item, span);
            }
            return;
        }
        if Self::is_standard_path(module) && is_typechecker_only_stdlib(&module.segments) {
            for item in items {
                self.collect_capability_bound_import(module, item, span);
            }
            return;
        }
        if self.is_unknown_standard_module(module) {
            self.errors
                .push(errors::unknown_stdlib_module(&module.segments.join("."), span));
            return;
        }
        let owner = self.resolved_source_module_path(module).map(ImportPath::absolute);
        for item in items {
            if let Some(exporter) = refused.get(&item.name) {
                self.recover_refused_source_item(exporter.as_ref(), item, span);
                continue;
            }
            if self.materialize_source_submodule_import(module, item, span) {
                continue;
            }
            if let Some(owner) = &owner {
                if self.materialize_source_dependency_import(module, owner, item, span) {
                    continue;
                }
                self.errors.push(errors::import_not_exported(
                    &item.name,
                    &module.to_rust_path(),
                    &[],
                    span,
                ));
            } else {
                self.refuse_unresolved_source_import(module, span);
            }
            self.recover_refused_source_item(None, item, span);
        }
    }

    /// Bind `from parent import child` as the source submodule `parent.child` when that exact module exists.
    ///
    /// A submodule is a declaration in its parent's namespace for qualified-name resolution, but it is not an
    /// ordinary exported value in the parent's declaration table. Resolve it through the same canonical source graph
    /// as a direct module import and retain a module binding rather than a placeholder value.
    pub(super) fn materialize_source_submodule_import(
        &mut self,
        module: &ImportPath,
        item: &ImportItem,
        span: Span,
    ) -> bool {
        let Some(path) = self.source_submodule_path(module, &item.name) else {
            return false;
        };
        let local_name = Self::import_item_local_name(item);
        self.validate_module_import_binding(&local_name, path.first().map(String::as_str), span);
        let identity = SymbolTable::module_path_identity(&path);
        self.define_import_symbol(local_name, path, false, identity, span);
        true
    }

    /// Return the canonical child module selected by `from parent import child`, if the source graph contains it.
    pub(super) fn source_submodule_path(&self, module: &ImportPath, child: &str) -> Option<Vec<String>> {
        let mut segments = module.segments.clone();
        segments.push(child.to_string());
        self.resolved_source_module_path(&ImportPath {
            segments,
            is_absolute: module.is_absolute,
            parent_levels: module.parent_levels,
        })
    }

    /// Bind one item of `from std import …`: the standard-library root exports its namespaces and nothing else, so the
    /// item is the `std.<item>` module, owned by a standard package or by the program's own standard source.
    pub(super) fn collect_std_root_import(&mut self, item: &ImportItem, span: Span) {
        let module = vec![stdlib::STDLIB_ROOT.to_string(), item.name.clone()];
        let local_name = Self::import_item_local_name(item);
        if self.owns_standard_module(&module)
            && let Some(path) = self.resolved_source_module_path(&ImportPath::simple(module.clone()))
        {
            self.validate_module_import_binding(&local_name, Some(stdlib::STDLIB_ROOT), span);
            let target_identity = SymbolTable::module_path_identity(&path);
            self.define_import_symbol(local_name, path, false, target_identity, span);
            return;
        }
        if let Some(target) = self.standard_loaf_import(&module) {
            self.collect_loaf_module_import(&target, Some(&local_name), Some(stdlib::STDLIB_ROOT), span);
            return;
        }
        self.refuse_std_root_member_import(item, span);
    }

    /// Materialize a declaration from the already selected source module. Preserve the written path for codegraph
    /// presentation while binding type and lowering facts only from the selected owner.
    fn materialize_source_dependency_import(
        &mut self,
        written: &ImportPath,
        owner: &ImportPath,
        item: &ImportItem,
        span: Span,
    ) -> bool {
        let Some(kind) = self.imported_source_dependency_symbol_kind(owner, item) else {
            return false;
        };
        let projection = self.imported_source_dependency_partial_projection(owner, item);
        self.define_resolved_source_import_symbol(written, owner, item, kind, projection, span);
        true
    }

    /// Return an import item's local binding name after applying `as alias`.
    pub(super) fn import_item_local_name(item: &ImportItem) -> Ident {
        item.alias.clone().unwrap_or_else(|| item.name.clone())
    }

    /// Refuse a source import whose written path has no target in the graph presented to the checker.
    fn refuse_unresolved_source_import(&mut self, module: &ImportPath, span: Span) {
        let spelling = incan_module_spelling(module);
        let file = format!("{}.incn", module.segments.join("/"));
        self.errors
            .push(errors::source_module_not_found(&spelling, None, &[file], span));
    }

    /// Recover from an already refused import without inventing a module for the name.
    /// A known exporter supplies the real kind for follow-up checking. Otherwise keep an error-recovery value with
    /// no target identity so its uses cannot be mistaken for module-member lookups.
    fn recover_refused_source_item(&mut self, exporter: Option<&ImportPath>, item: &ImportItem, span: Span) {
        if exporter.is_some_and(|exporter| self.materialize_source_dependency_import(exporter, exporter, item, span)) {
            return;
        }
        let name = Self::import_item_local_name(item);
        self.validate_root_namespace(&name, span);
        self.symbols.define_import_binding(
            Symbol {
                name,
                kind: SymbolKind::Variable(VariableInfo {
                    ty: ResolvedType::Unknown,
                    is_mutable: false,
                    is_used: true,
                }),
                span,
                scope: 0,
            },
            None,
        );
    }

    /// Define one imported item under its local alias after root namespace validation.
    ///
    /// The proven declaring identity is attached to the binding and recorded as a checked fact: lowering keys a
    /// stdlib trait's protocol on that identity, and a spelling alone cannot tell `std.serde.json.Serialize` from an
    /// unrelated trait of the same name (#1431).
    pub(super) fn define_from_import_symbol(
        &mut self,
        module: &ImportPath,
        item: &ImportItem,
        kind: SymbolKind,
        span: Span,
    ) {
        let local_name = Self::import_item_local_name(item);
        let target_identity = self.dependency_member_identity(module, &item.name);
        let symbol_id =
            self.define_named_import_symbol(module, item, local_name.clone(), kind, target_identity.clone(), span);
        if let Some(identity) = target_identity
            && self.symbols.is_active_lookup_binding(symbol_id)
        {
            self.type_info
                .declarations
                .resolved_import_identities
                .insert(local_name, identity);
        }
    }

    /// Return the exact source dependency member targeted by a `from module import item` declaration.
    pub(super) fn imported_source_dependency_symbol_kind(
        &self,
        module: &ImportPath,
        item: &ImportItem,
    ) -> Option<SymbolKind> {
        self.dependency_member_symbol_for_path(module, &item.name)
    }

    /// Return the exact partial projection metadata targeted by a source import.
    pub(super) fn imported_source_dependency_partial_projection(
        &self,
        module: &ImportPath,
        item: &ImportItem,
    ) -> Option<PartialProjectionInfo> {
        self.dependency_member_partial_projection_for_path(module, &item.name)
    }

    /// Return the codegraph declaration kind for source targets this importer can preserve.
    pub(super) fn source_target_kind(kind: &SymbolKind) -> Option<&'static str> {
        Self::source_target_kind_for_symbol(kind)
    }

    /// Define a source-imported dependency symbol under its local import name.
    pub(super) fn define_resolved_source_import_symbol(
        &mut self,
        written_module: &ImportPath,
        resolved_module: &ImportPath,
        item: &ImportItem,
        mut kind: SymbolKind,
        projection: Option<PartialProjectionInfo>,
        span: Span,
    ) {
        let local_name = Self::import_item_local_name(item);
        if let SymbolKind::Static(info) = &mut kind {
            info.is_imported = true;
        }
        self.validate_root_namespace(&local_name, span);
        let target = self.dependency_member_resolution(resolved_module, &item.name);
        let mut binding_path = canonicalize_source_module_segments(&written_module.segments);
        binding_path.push(item.name.clone());
        let symbol_id = self.symbols.define_import_binding_at_path(
            Symbol {
                name: local_name.clone(),
                kind: kind.clone(),
                span,
                scope: 0,
            },
            target.as_ref().map(|member| member.identity.clone()),
            binding_path,
        );
        if !self.symbols.is_active_lookup_binding(symbol_id) {
            return;
        }

        if let Some(member) = target {
            self.type_info
                .declarations
                .resolved_import_identities
                .insert(local_name.clone(), member.identity);
        }

        if matches!(kind, SymbolKind::Type(TypeInfo::TypeAlias))
            && let Some(target) = self.dependency_member_type_alias_for_path(resolved_module, &item.name)
        {
            self.record_dependency_import_type_alias_before_change(&local_name);
            self.type_aliases.insert(local_name.clone(), target);
        }
        if let Some(target_kind) = Self::source_target_kind(&kind) {
            self.source_import_targets.insert(
                local_name.clone(),
                crate::typechecker::SourceTargetInfo {
                    module_path: canonicalize_source_module_segments(&written_module.segments),
                    name: item.name.clone(),
                    kind: target_kind.to_string(),
                },
            );
        }
        self.record_imported_function_binding(&local_name, &kind);
        if matches!(kind, SymbolKind::Static(_))
            && let Some((definition, owner_module_path)) =
                self.dependency_registry_definition_for_path(resolved_module, &item.name)
        {
            self.type_info.registry.imported_definitions.insert(
                local_name.clone(),
                ImportedRegistryDefinitionInfo {
                    definition,
                    owner_module_path,
                    owner_binding: item.name.clone(),
                },
            );
        }
        if let Some(mut projection) = projection {
            projection.name.clone_from(&local_name);
            self.type_info.record_partial_projection(projection);
        }
    }

    /// Define one already named imported symbol after root namespace validation.
    ///
    /// `target_identity` belongs only to this import target. It must never be recovered from a name-keyed map that may
    /// describe an earlier colliding binding; an unavailable provider identity remains explicitly unproven.
    pub(super) fn define_named_import_symbol(
        &mut self,
        module: &ImportPath,
        item: &ImportItem,
        name: Ident,
        kind: SymbolKind,
        target_identity: Option<CanonicalSymbolId>,
        span: Span,
    ) -> SymbolId {
        self.validate_root_namespace(&name, span);
        let mut binding_path = canonicalize_source_module_segments(&module.segments);
        binding_path.push(item.name.clone());
        self.symbols.define_import_binding_at_path(
            Symbol {
                name,
                kind,
                span,
                scope: 0,
            },
            target_identity,
            binding_path,
        )
    }

    /// Return a stable diagnostic label for a symbol that already exists in the current local scope.
    pub(super) fn existing_local_symbol_kind(&self, name: &str) -> Option<&'static str> {
        let symbol_id = self.symbols.lookup_local(name)?;
        let symbol = self.symbols.get(symbol_id)?;
        let kind = match &symbol.kind {
            SymbolKind::Variable(_) => "const/variable",
            SymbolKind::Static(_) => "static",
            SymbolKind::Function(_) | SymbolKind::FunctionOverloads(_) => "function",
            SymbolKind::Type(_) => "type",
            SymbolKind::Trait(_) => "trait",
            SymbolKind::Module(_) => "imported module",
            SymbolKind::Variant(_) => "enum variant",
            SymbolKind::Field(_) => "field",
            SymbolKind::Property(_) => "property",
            SymbolKind::RustItem(_) => "rust import",
            SymbolKind::Capability(_) => "capability",
        };
        Some(kind)
    }

    /// Ensure imported items are public in the dependency module, and return each refused item with the module it
    /// is bound from instead, so its uses add no further errors: the first of the program's modules that export it.
    ///
    /// `from M import X` and `import M::X` of a declaration `X` (a path that names no module) bind the same item, so
    /// both require `M` to export it (#1561). A name `M` itself imports without `pub` is no export of `M` (RFC 176);
    /// the module's source and its published namespace alike list only its exports.
    pub(super) fn validate_import_visibility(
        &mut self,
        import: &ImportDecl,
        span: Span,
    ) -> HashMap<String, Option<ImportPath>> {
        let mut refused = HashMap::new();
        let (module, item_names) = match &import.kind {
            ImportKind::From { module, items } => (
                module.clone(),
                items.iter().map(|item| item.name.clone()).collect::<Vec<_>>(),
            ),
            ImportKind::Module(path) if self.resolved_source_module_path(path).is_none() => {
                let Some((item_name, parent_segments)) = path.segments.split_last() else {
                    return refused;
                };
                if parent_segments.is_empty() {
                    return refused;
                }
                let parent = ImportPath {
                    segments: parent_segments.to_vec(),
                    is_absolute: path.is_absolute,
                    parent_levels: path.parent_levels,
                };
                (parent, vec![item_name.clone()])
            }
            _ => return refused,
        };
        let module = &module;

        // Only source modules of this unit are checked here; a compiled Loaf's imports are checked against its
        // manifest. The module resolves the way the module graph resolved it, so a standard package's `std.*`
        // spelling of its own module and a sibling-relative path are checked too (#2595).
        let Some(exports) = self
            .dependency_module_entry_for_path(module, &self.dependency_exports)
            .cloned()
        else {
            return refused;
        };
        let exported_names = exported_symbol_names(&exports);
        let written = incan_module_spelling(module);
        for item_name in &item_names {
            if exported_names.contains(item_name) || self.source_submodule_path(module, item_name).is_some() {
                continue;
            }
            let exporters = self.dependency_modules_exporting(item_name, &exports);
            if exporters.is_empty() {
                let exported_list: Vec<String> = exported_names.iter().cloned().collect();
                self.errors.push(errors::import_not_exported(
                    item_name,
                    &module.to_rust_path(),
                    &exported_list,
                    span,
                ));
                refused.insert(item_name.clone(), None);
                continue;
            }
            if let Some(submodule) = self.namespace_submodule_exporting(item_name, &exports) {
                // The named module is a namespace's own module (its prelude), so the name belongs in the namespace.
                self.errors.push(errors::import_not_reexported_by_namespace(
                    item_name,
                    &written,
                    &format!("{written}.{}", submodule.join(".")),
                    span,
                ));
            } else {
                let names = exporters.iter().map(|path| path.join(".")).collect::<Vec<_>>();
                self.errors
                    .push(errors::import_not_exported_by_module(item_name, &written, &names, span));
            }
            refused.insert(
                item_name.clone(),
                exporters.into_iter().next().map(ImportPath::absolute),
            );
        }
        refused
    }

    /// The module paths of the program's source modules other than `provider` that export `name`, in path order.
    fn dependency_modules_exporting(&self, name: &str, provider: &Arc<[ExportedSymbol]>) -> Vec<Vec<String>> {
        let mut modules = self
            .dependency_exports
            .iter()
            .filter(|(_, exports)| !Arc::ptr_eq(exports, provider) && exported_symbol_names(exports).contains(name))
            .map(|(key, _)| self.dependency_module_segments(key))
            .collect::<Vec<_>>();
        modules.sort();
        modules.dedup();
        modules
    }

    /// When `provider` is a namespace's own module and a module inside that namespace exports `name`, the path of
    /// that module below the namespace: one that declares `name` before one that re-exports it, then in path order.
    fn namespace_submodule_exporting(&self, name: &str, provider: &Arc<[ExportedSymbol]>) -> Option<Vec<String>> {
        let (namespace_key, _) = self
            .dependency_exports
            .iter()
            .find(|(_, exports)| Arc::ptr_eq(exports, provider))?;
        let namespace = self.dependency_module_segments(namespace_key);
        self.dependency_exports
            .iter()
            .filter_map(|(key, exports)| {
                let path = self.dependency_module_segments(key);
                let below = path
                    .strip_prefix(namespace.as_slice())
                    .filter(|below| !below.is_empty())?;
                let reexported = exports
                    .iter()
                    .any(|symbol| matches!(symbol, ExportedSymbol::Reexported(n) if n == name));
                let declared = exported_symbol_names(exports).contains(name) && !reexported;
                (declared || reexported).then(|| (reexported, below.to_vec()))
            })
            .min()
            .map(|(_, below)| below)
    }

    /// The logical module path of one cached dependency module.
    fn dependency_module_segments(&self, key: &str) -> Vec<String> {
        self.dependency_module_path_segments
            .get(key)
            .cloned()
            .unwrap_or_else(|| vec![key.to_owned()])
    }

    /// Define a symbol for a module import through the shared binding registry.
    pub(super) fn define_import_symbol(
        &mut self,
        name: Ident,
        path: Vec<Ident>,
        is_python: bool,
        target_identity: Option<CanonicalSymbolId>,
        span: Span,
    ) {
        let symbol = Symbol {
            name,
            kind: SymbolKind::Module(ModuleInfo {
                path: path.clone(),
                is_python,
            }),
            span,
            scope: 0,
        };
        if is_python {
            self.symbols.define_import_binding(symbol, None);
        } else {
            self.symbols
                .define_import_binding_at_path(symbol, target_identity, path);
        }
    }
}

/// The names a module export list makes importable: each declaration, re-export and enum variant.
fn exported_symbol_names(exports: &[ExportedSymbol]) -> HashSet<String> {
    exports
        .iter()
        .map(|symbol| match symbol {
            ExportedSymbol::Const(name)
            | ExportedSymbol::Static(name)
            | ExportedSymbol::Type(name)
            | ExportedSymbol::Trait(name)
            | ExportedSymbol::Function(name)
            | ExportedSymbol::Capability(name)
            | ExportedSymbol::Reexported(name) => name.clone(),
            ExportedSymbol::Variant { variant_name, .. } => variant_name.clone(),
        })
        .collect()
}

/// An import's module path as Incan source spells it: `std.fs`, `crate.config`, `super.common`.
fn incan_module_spelling(module: &ImportPath) -> String {
    let mut parts = Vec::new();
    if module.is_absolute {
        parts.push("crate".to_owned());
    }
    parts.extend(std::iter::repeat_n("super".to_owned(), module.parent_levels));
    parts.extend(module.segments.iter().cloned());
    parts.join(".")
}
