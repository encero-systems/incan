//! Imports of Rust items: `import rust::…` and `from rust::… import …`, bound with the Rust metadata the session
//! prepared for them.

use crate::ast::{Ident, ImportItem, Span};
use crate::diagnostics::errors;
use crate::symbols::{RustImportBindingKind, RustItemInfo, Symbol, SymbolId, SymbolKind};
use crate::typechecker::TypeChecker;
use crate::typechecker::type_info::RustTraitImportInfo;
use incan_lang::interop::{RustItemKind, RustTraitAssoc, RustVisibility};
use std::collections::HashSet;

impl TypeChecker {
    /// Collect a Rust crate or crate-path import and attach metadata when available.
    pub(super) fn collect_rust_crate_import(
        &mut self,
        crate_name: &str,
        path: &[Ident],
        alias: Option<&Ident>,
        span: Span,
    ) {
        if self.reject_unsupported_rust_core_alloc(crate_name, span) {
            return;
        }

        // Rust crate import: `import rust::serde_json` or `import rust::serde_json::Value`.
        let name = alias
            .cloned()
            .unwrap_or_else(|| path.last().cloned().unwrap_or_else(|| crate_name.to_string()));
        let full_path = self.rust_import_full_path(crate_name, path, None);
        let binding = if path.is_empty() {
            RustImportBindingKind::CrateRoot
        } else {
            RustImportBindingKind::RootedPath
        };
        let canonical_path = full_path.join("::");
        let info = RustItemInfo {
            crate_name: crate_name.to_string(),
            path: canonical_path.clone(),
            binding,
            metadata: self.rust_item_metadata_for_path(&canonical_path),
        };
        self.define_rust_import_binding(name, info, span);
    }

    /// Collect `from rust::... import ...` items and attach any already-prepared metadata.
    pub(super) fn collect_rust_from_imports(
        &mut self,
        crate_name: &str,
        path: &[Ident],
        items: &[ImportItem],
        span: Span,
    ) {
        if self.reject_unavailable_rust_crate(crate_name, span) {
            return;
        }

        for item in items {
            let name = Self::import_item_local_name(item);
            let full_path = self.rust_import_full_path(crate_name, path, Some(&item.name));
            let canonical_path = full_path.join("::");
            let info = RustItemInfo {
                crate_name: crate_name.to_string(),
                path: canonical_path.clone(),
                binding: RustImportBindingKind::FromImport,
                metadata: self.rust_item_metadata_for_path(&canonical_path),
            };
            self.define_rust_import_binding(name, info, span);
        }
    }

    /// Emit the RFC 005 diagnostic for unsupported `rust::core` / `rust::alloc` imports.
    ///
    /// Returns `true` when the crate is unsupported and an error was emitted.
    pub(super) fn reject_unsupported_rust_core_alloc(&mut self, crate_name: &str, span: Span) -> bool {
        if crate_name == "core" || crate_name == "alloc" {
            self.errors.push(errors::unsupported_rust_core_alloc(crate_name, span));
            return true;
        }
        false
    }

    /// Refuse a Rust crate root that the current project did not admit.
    ///
    /// Project loading supplies the exact crate names selected from direct Rust dependencies and sibling Rust facets.
    /// A reached dependency Loaf also admits its compiled facade crate, while the compiler's own interop crates and
    /// toolchain-owned standard-library facets are intrinsic. Rustc-internal roots defer to the Rust facts provider,
    /// which verifies the unit's exact native closure. A checker constructed without project context keeps the existing
    /// deferred behavior.
    fn reject_undeclared_rust_crate(&mut self, crate_name: &str, span: Span) -> bool {
        if Self::is_intrinsic_rust_crate(crate_name)
            || Self::rust_facts_owns_admission(crate_name)
            || self.dependency_loaf_supplies_rust_root(crate_name)
            || self
                .declared_crate_names
                .as_ref()
                .is_none_or(|declared| declared.contains(crate_name))
        {
            return false;
        }
        self.errors.push(errors::rust_crate_not_declared(crate_name, span));
        true
    }

    /// Whether the compiler generation owns this Rust import root independently of a project declaration.
    fn is_intrinsic_rust_crate(crate_name: &str) -> bool {
        matches!(crate_name, "std" | "incan_lang" | "serde") || incan_lang::lang::stdlib::facets::is_facet(crate_name)
    }

    /// Whether the Rust facts provider must decide admission from the unit's exact native closure.
    fn rust_facts_owns_admission(crate_name: &str) -> bool {
        crate_name.starts_with("rustc_")
    }

    /// Whether an admitted nonstandard Loaf supplies its compiled crate under `crate_name`.
    fn dependency_loaf_supplies_rust_root(&self, crate_name: &str) -> bool {
        self.loaves.package_names().any(|(_, name)| {
            !self.loaves.is_standard_package(name) && incan_loaf_names::native_crate_name(name) == crate_name
        })
    }

    /// Apply the project and target admission rules before an imported crate can bind any symbols.
    fn reject_unavailable_rust_crate(&mut self, crate_name: &str, span: Span) -> bool {
        self.reject_unsupported_rust_core_alloc(crate_name, span) || self.reject_undeclared_rust_crate(crate_name, span)
    }

    /// Build a full Rust import path vector from crate, optional module path, and optional item name.
    pub(super) fn rust_import_full_path(&self, crate_name: &str, path: &[Ident], item: Option<&str>) -> Vec<Ident> {
        let mut full_path = vec![crate_name.to_string()];
        full_path.extend(path.to_vec());
        if let Some(item_name) = item {
            full_path.push(item_name.to_string());
        }
        full_path
    }

    /// Validate and register a Rust import symbol for codegen and RFC 041 provenance.
    pub(super) fn define_rust_import_binding(&mut self, name: Ident, info: RustItemInfo, span: Span) {
        self.validate_root_namespace(&name, span);
        let info = self.rust_type_import_at_definition(info);
        if info.binding != RustImportBindingKind::CrateRoot && !self.admit_source_rust_item(&name, &info.path, span) {
            return;
        }
        // rustc read the crate and found no public item at the path, so the import names nothing. The binding still
        // stands, so its uses are not also refused as unknown names, but it grants no callable, value or trait
        // authority.
        let absent = info.metadata.is_none() && self.loaves.rust_path_is_absent(&info.path);
        if absent {
            self.errors
                .push(errors::rust_item_not_in_crate(&info.crate_name, &info.path, span));
        }
        // Checked metadata reads only the facts a build of the project admitted, so an item of a local crate it has
        // none for is refused with what to do instead. Its binding stands as an absent item's does.
        let unadmitted = match (&info.metadata, info.binding) {
            (None, kind) if !absent && kind != RustImportBindingKind::CrateRoot => {
                self.loaves.unadmitted_rust(&info.crate_name).cloned()
            }
            _ => None,
        };
        if let Some(crate_facts) = &unadmitted {
            self.errors.push(errors::rust_item_without_admitted_facts(
                &info.crate_name,
                &info.path,
                &crate_facts.changed_inputs(),
                span,
            ));
        }
        let mut trait_methods = HashSet::new();
        let mut trait_method_signatures = std::collections::HashMap::new();
        if let Some(metadata) = &info.metadata
            && let RustItemKind::Trait(trait_info) = &metadata.kind
        {
            for item in &trait_info.items {
                match item {
                    RustTraitAssoc::Function { name, signature } => {
                        trait_methods.insert(name.clone());
                        trait_method_signatures.insert(name.clone(), signature.clone());
                    }
                    RustTraitAssoc::TypeAlias { .. } | RustTraitAssoc::Constant { .. } => {}
                }
            }
        }
        let symbol_id = self.define_rust_import_symbol(name.clone(), info.clone(), span);
        if absent || unadmitted.is_some() || !self.symbols.is_active_lookup_binding(symbol_id) {
            return;
        }
        // An import with a declared method surface is a trait Rust method lookup can use. An import with no
        // metadata at all may still be one: nothing says which methods it provides, so it stays a candidate for
        // every method call that no inspected surface resolves rather than being pruned as unused (#1450). Metadata
        // that names a non-trait item settles the question, and the binding is left out.
        let methods_known = !trait_methods.is_empty();
        if !methods_known && info.metadata.is_some() {
            return;
        }
        self.type_info.rust.trait_imports.insert(
            name.clone(),
            RustTraitImportInfo {
                trait_path: info.path.clone(),
                definition_path: info
                    .metadata
                    .as_ref()
                    .and_then(|metadata| metadata.definition_path.clone()),
                methods: trait_methods,
                methods_known,
                method_signatures: trait_method_signatures,
            },
        );
    }

    /// Bind a Rust type import at its native definition when its metadata names a public one of the same name in the
    /// same crate: a public module path and a crate-root reexport of one type then bind one path, so every module and
    /// library that imports the type by either spelling names one owner and publishes one signature type. The
    /// definition is the path rustc shows for the type. A renamed reexport (`pub use Semaphore as RawSemaphore`), a
    /// definition that is not public or one in another crate keeps the source spelling.
    fn rust_type_import_at_definition(&self, mut info: RustItemInfo) -> RustItemInfo {
        let Some(metadata) = &info.metadata else {
            return info;
        };
        let (RustItemKind::Type(_), Some(definition)) = (&metadata.kind, &metadata.definition_path) else {
            return info;
        };
        let spelled = Self::normalize_rust_namespace_path(&info.path);
        let same_crate = definition.split("::").next() == spelled.split("::").next();
        let same_name = definition.rsplit("::").next() == spelled.rsplit("::").next();
        if definition == spelled || !same_crate || !same_name {
            return info;
        }
        if self
            .lookup_rust_item_metadata_for_path(definition)
            .is_some_and(|owner| {
                matches!(owner.kind, RustItemKind::Type(_)) && owner.visibility == RustVisibility::Public
            })
        {
            info.path = definition.clone();
        }
        info
    }

    /// Refuse known restricted imports, including unused imports and paths under a private namespace. Metadata that
    /// is missing because no source was asked keeps the existing deferred import binding and grants no callable or
    /// construction authority; a path rustc was asked about and found absent is refused by the import binding.
    pub(in crate::typechecker) fn admit_source_rust_item(&mut self, name: &str, path: &str, span: Span) -> bool {
        let mut prefix = path;
        loop {
            if self
                .rust_item_metadata_for_path(prefix)
                .is_some_and(|metadata| metadata.visibility == RustVisibility::Restricted)
            {
                self.errors.push(errors::rust_item_not_public(name, path, span));
                return false;
            }
            let Some((parent, _)) = prefix.rsplit_once("::") else {
                return true;
            };
            prefix = parent;
        }
    }

    /// A source-authored type needs public metadata even when an unused import could remain deferred.
    pub(in crate::typechecker) fn admit_source_rust_type(&mut self, name: &str, path: &str, span: Span) -> bool {
        if self
            .rust_item_metadata_for_path(path)
            .is_some_and(|metadata| metadata.visibility == RustVisibility::Public)
        {
            return self.admit_source_rust_item(name, path, span);
        }
        self.errors.push(errors::rust_item_not_public(name, path, span));
        false
    }

    /// Define a symbol for a Rust crate import.
    ///
    /// Explicit Rust imports must be allowed to shadow dependency-exported Incan types with the same simple name. This
    /// matters for Rust metadata display types such as `Duration`, where the current module's `from rust::... import
    /// Duration` is the only reliable hint that an unqualified metadata return type means `std::time::Duration`.
    pub(super) fn define_rust_import_symbol(&mut self, name: Ident, info: RustItemInfo, span: Span) -> SymbolId {
        self.symbols.define_import_binding_with_inferred_target(Symbol {
            name,
            kind: SymbolKind::RustItem(info),
            span,
            scope: 0, // Will be set by define()
        })
    }
}
