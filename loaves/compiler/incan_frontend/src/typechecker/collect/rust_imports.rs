//! Imports of Rust items: `import rust::…` and `from rust::… import …`, bound with the Rust metadata the session
//! prepared for them.

use crate::ast::{Ident, ImportItem, Span};
use crate::diagnostics::errors;
use crate::symbols::{RustImportBindingKind, RustItemInfo, Symbol, SymbolId, SymbolKind};
use crate::typechecker::TypeChecker;
use crate::typechecker::type_info::RustTraitImportInfo;
use incan_lang::interop::{RustItemKind, RustTraitAssoc, RustVisibility};
use std::collections::HashSet;

/// Rust paths Incan 0.5 documented and this release removed, as (crate, first module, crate path that replaced it).
const RETIRED_RUST_PATHS: &[(&str, &str, &str)] =
    &[("incan_stdlib", "testing", incan_lang::lang::stdlib::facets::TESTING)];

impl TypeChecker {
    /// Collect a Rust crate or crate-path import and attach metadata when available.
    pub(super) fn collect_rust_crate_import(
        &mut self,
        crate_name: &str,
        path: &[Ident],
        alias: Option<&Ident>,
        span: Span,
    ) {
        if self.reject_retired_rust_path(crate_name, path, span)
            || self.reject_unsupported_rust_core_alloc(crate_name, span)
        {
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
        if self.reject_retired_rust_path(crate_name, path, span) || self.reject_unavailable_rust_crate(crate_name, span)
        {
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

    /// Refuse a Rust path an earlier release documented and this release removed, naming the path that replaced it.
    ///
    /// The refusal is the same wherever the file is checked, tested or built: no route translates the earlier path.
    /// Returns `true` when the path is removed and an error was emitted.
    fn reject_retired_rust_path(&mut self, crate_name: &str, path: &[Ident], span: Span) -> bool {
        let Some(module) = path.first() else {
            return false;
        };
        let Some((_, _, current)) = RETIRED_RUST_PATHS
            .iter()
            .find(|(retired_crate, retired_module, _)| *retired_crate == crate_name && retired_module == module)
        else {
            return false;
        };
        let retired = format!("{crate_name}::{module}");
        self.errors
            .push(errors::retired_rust_import_path(&retired, current, span));
        true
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
        if info.binding != RustImportBindingKind::CrateRoot && !self.admit_source_rust_item(&name, &info.path, span) {
            return;
        }
        let info = self.rust_type_import_at_definition(info);
        // rustc read the crate and found no public item at the path, so the import names nothing. The binding still
        // stands, so its uses are not also refused as unknown names, but it grants no callable, value or trait
        // authority.
        let unadmitted = info
            .metadata
            .is_none()
            .then(|| self.loaves.unadmitted_rust(&info.crate_name))
            .flatten();
        let refused = unadmitted.is_some();
        let absent = !refused && info.metadata.is_none() && self.loaves.rust_path_is_absent(&info.path);
        if absent {
            self.errors
                .push(errors::rust_item_not_in_crate(&info.crate_name, &info.path, span));
        }
        // Checked metadata reads only the facts a build of the project admitted, so an item of a local crate it has
        // none for is refused with what to do instead. Its binding stands as an absent item's does.
        if let Some(crate_facts) = unadmitted {
            self.errors.push(errors::rust_item_without_admitted_facts(
                &info.crate_name,
                &info.path,
                &crate_facts.changed_inputs(),
                &crate_facts.linked,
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
        if absent || refused || !self.symbols.is_active_lookup_binding(symbol_id) {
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

    /// Bind an admitted Rust type to the public carrier witnessed for its native definition. Renamed and
    /// cross-crate reexports use the same path selection as native signatures, including when that selection is the
    /// spelled path. An ABI without that projection can use the public same-crate definition its record displays for
    /// the export. A record another Loaf published displays that definition by the public name that Loaf selected,
    /// while this unit's signatures display the definition its attached declaration names, so the declaration replaces
    /// the displayed name. A record that displays no definition keeps the spelled path, which its signatures display
    /// as well. Keep the attached metadata of the original spelling as its witness.
    fn rust_type_import_at_definition(&self, mut info: RustItemInfo) -> RustItemInfo {
        let Some(metadata) = &info.metadata else {
            return info;
        };
        if !matches!(&metadata.kind, RustItemKind::Type(_)) {
            return info;
        }
        let spelled = Self::normalize_rust_namespace_path(&info.path);
        let selected = self.loaves.projected_rust_type_name(spelled).or_else(|| {
            let displayed = metadata.definition_path.as_deref()?;
            let origin = self.loaves.unselected_rust_type_origin(spelled, metadata);
            let definition = origin
                .as_deref()
                .map_or(displayed, |declaration| declaration.definition.identity.as_str());
            if definition == spelled {
                return None;
            }
            self.rust_public_definition_path(spelled, definition).map(str::to_owned)
        });
        if let Some(selected) = selected {
            info.path = selected;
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

#[cfg(test)]
mod retired_path_tests;

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::Arc;

    use super::{RustImportBindingKind, RustItemInfo, RustItemKind, RustVisibility, TypeChecker};
    use crate::loaf_index::LoafIndex;
    use incan_lang::interop::{RustItemMetadata, RustTypeInfo};

    /// A renamed Rust export binds the same native carrier used by the producer's signatures.
    #[test]
    fn a_renamed_rust_export_binds_the_defining_type() {
        let definition = "native::sync::Gate";
        let alias = "native::sync::RawGate";
        let item = |path: &str, target: Option<&str>| RustItemMetadata {
            canonical_path: path.into(),
            definition_path: target.map(str::to_owned),
            kind: RustItemKind::Type(RustTypeInfo::default()),
            visibility: RustVisibility::Public,
        };
        let mut loaves = LoafIndex::default();
        loaves.add_rust_facts(
            &BTreeSet::new(),
            BTreeMap::from([
                (definition.into(), item(definition, None)),
                (alias.into(), item(alias, Some(definition))),
            ]),
        );
        let mut checker = TypeChecker::new();
        checker.set_loaves(Arc::new(loaves));
        let imported = RustItemInfo {
            crate_name: "native".into(),
            path: alias.into(),
            binding: RustImportBindingKind::FromImport,
            metadata: checker.rust_item_metadata_for_path(alias),
        };
        let selected = checker.rust_type_import_at_definition(imported);
        assert_eq!(selected.path, definition);
        assert_eq!(
            selected.metadata.as_ref().map(|item| item.canonical_path.as_str()),
            Some(alias)
        );
    }

    /// Bind an import of `alias` from a record another Loaf published. The record displays `displayed` as the
    /// definition of `alias` and attaches the declaration of `definition`, a public type of the same crate.
    fn import_published_export(
        definition: &str,
        alias: &str,
        displayed: Option<&str>,
    ) -> Result<RustItemInfo, Box<dyn std::error::Error>> {
        use crate::rust_abi_cache::{
            LibraryDeclarationKey, LibraryDeclarationKind, NativeDeclaration, NativeFacts, RustAbiCache,
        };
        let item = |path: &str, displayed: Option<&str>| RustItemMetadata {
            canonical_path: path.into(),
            definition_path: displayed.map(str::to_owned),
            kind: RustItemKind::Type(RustTypeInfo::default()),
            visibility: RustVisibility::Public,
        };
        let declared = NativeDeclaration {
            definition: LibraryDeclarationKey {
                kind: LibraryDeclarationKind::Class,
                identity: definition.into(),
            },
            defining_library: "native".into(),
            exporting_library: None,
            alias: None,
            references: Vec::new(),
            fields: Vec::new(),
            signature_digest: None,
            body_digest: None,
        };
        let exported = NativeDeclaration {
            alias: Some(LibraryDeclarationKey {
                kind: LibraryDeclarationKind::Alias,
                identity: alias.into(),
            }),
            ..declared.clone()
        };
        let items = [(definition, item(definition, None)), (alias, item(alias, displayed))];
        let declarations = BTreeMap::from([(definition.to_owned(), declared), (alias.to_owned(), exported)]);
        let facts = NativeFacts {
            items: items.into_iter().map(|(path, item)| (path.to_owned(), item)).collect(),
            declarations,
            ..NativeFacts::new()
        };
        let mut loaves = LoafIndex::default();
        loaves.add_rust_abi_cache(Arc::new(RustAbiCache::from_facts("native", &facts)?));
        let mut checker = TypeChecker::new();
        checker.set_loaves(Arc::new(loaves));
        let metadata = checker.rust_item_metadata_for_path(alias);
        assert_eq!(
            metadata.as_ref().and_then(|item| item.definition_path.as_deref()),
            displayed
        );
        let imported = RustItemInfo {
            crate_name: "native".into(),
            path: alias.into(),
            binding: RustImportBindingKind::FromImport,
            metadata,
        };
        Ok(checker.rust_type_import_at_definition(imported))
    }

    /// A record another Loaf published displays a renamed export's definition by the public name that Loaf selected.
    /// A unit without that projection still binds the definition the record's declaration names, which is the
    /// carrier the producer's own signatures use.
    #[test]
    fn a_published_renamed_export_binds_its_declared_definition() -> Result<(), Box<dyn std::error::Error>> {
        let alias = "native::sync::RawGate";
        // The publisher bound the crate and selected the renamed export as the type's public name.
        let selected = import_published_export("native::sync::Gate", alias, Some(alias))?;
        assert_eq!(selected.path, "native::sync::Gate");
        Ok(())
    }

    /// A record that displays no definition for an export, such as one for a public type of a public module that the
    /// crate root re-exports under its own name, does not name another carrier: signatures display the export's own
    /// path. The import keeps that path, though the attached declaration names the defining module's path.
    #[test]
    fn an_export_whose_record_displays_no_definition_keeps_its_spelling() -> Result<(), Box<dyn std::error::Error>> {
        let alias = "native::Field";
        let selected = import_published_export("native::rows::Field", alias, None)?;
        assert_eq!(selected.path, alias);
        Ok(())
    }

    /// When this unit's own public names select the renamed export for its definition, its signatures display that
    /// export, so the import keeps it instead of the declaration's definition.
    #[test]
    fn a_renamed_export_this_unit_selects_keeps_its_spelling() -> Result<(), Box<dyn std::error::Error>> {
        use crate::rust_abi_cache::{
            LibraryDeclarationKey, LibraryDeclarationKind, NativeDeclaration, NativeFacts, RustAbiCache,
            RustPublicRoot, RustTypeIdentity,
        };
        let definition = "native::sync::Gate";
        let alias = "native::sync::RawGate";
        let item = |path: &str, target: Option<&str>| RustItemMetadata {
            canonical_path: path.into(),
            definition_path: target.map(str::to_owned),
            kind: RustItemKind::Type(RustTypeInfo::default()),
            visibility: RustVisibility::Public,
        };
        let declared = NativeDeclaration {
            definition: LibraryDeclarationKey {
                kind: LibraryDeclarationKind::Class,
                identity: definition.into(),
            },
            defining_library: "native".into(),
            exporting_library: None,
            alias: None,
            references: Vec::new(),
            fields: Vec::new(),
            signature_digest: None,
            body_digest: None,
        };
        let exported = NativeDeclaration {
            alias: Some(LibraryDeclarationKey {
                kind: LibraryDeclarationKind::Alias,
                identity: alias.into(),
            }),
            ..declared.clone()
        };
        let identity = RustTypeIdentity {
            crate_id: 3,
            local_id: 5,
        };
        let mut facts = NativeFacts::default();
        facts.items.insert(definition.into(), item(definition, None));
        facts.items.insert(alias.into(), item(alias, Some(definition)));
        facts.declarations.insert(definition.into(), declared);
        facts.declarations.insert(alias.into(), exported);
        facts.type_names.definitions.insert(definition.into(), identity);
        facts.type_names.roots.insert(
            "native".into(),
            RustPublicRoot {
                crate_id: identity.crate_id,
                paths: BTreeMap::from([(identity, "sync::RawGate".into())]),
            },
        );
        let mut loaves = LoafIndex::default();
        let requested = BTreeSet::from([definition.to_owned(), alias.to_owned()]);
        loaves.add_rust_fact_cache(&requested, Arc::new(RustAbiCache::from_facts("native", &facts)?));
        loaves.bind_rust_crates([("native", std::path::Path::new("libnative.rlib"))]);
        let mut checker = TypeChecker::new();
        checker.set_loaves(Arc::new(loaves));
        let imported = RustItemInfo {
            crate_name: "native".into(),
            path: alias.into(),
            binding: RustImportBindingKind::FromImport,
            metadata: checker.rust_item_metadata_for_path(alias),
        };
        assert!(imported.metadata.is_some());
        let selected = checker.rust_type_import_at_definition(imported);
        assert_eq!(selected.path, alias);
        Ok(())
    }
}
