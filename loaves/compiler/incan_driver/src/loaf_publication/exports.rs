//! A library unit's public names: the entry module's direct public declarations and its `pub from … import`
//! re-exports, resolved to the checked exports they name.

use std::collections::{HashMap, HashSet};

use incan_frontend::ast::{Declaration, ImportItem, ImportKind};
use incan_frontend::library_exports::{
    CheckedExportsByName, CheckedNamedExport, LibraryExportBindingRegistry, checked_exports_by_name,
};
use incan_frontend::module::canonicalize_source_module_segments;
use incan_frontend::{ParsedModule, diagnostics};

/// The module key of canonicalized source path segments.
pub fn module_key(path_segments: &[String]) -> String {
    canonicalize_source_module_segments(path_segments).join("_")
}

/// Resolves a library entry module's public names over checked exports.
pub struct LibraryReexportResolver<'a> {
    /// Checked exports keyed by canonical source-module name, then by source export name.
    module_exports: HashMap<String, CheckedExportsByName<'a>>,
}

impl<'a> LibraryReexportResolver<'a> {
    /// Index the checked publication's borrowed exports only while resolving its entrypoint.
    pub fn new<E: AsRef<[CheckedNamedExport]>>(modules: &'a [(Vec<String>, E)]) -> Self {
        let module_exports = modules
            .iter()
            .map(|(path, exports)| (module_key(path), checked_exports_by_name(exports.as_ref())))
            .collect();
        Self { module_exports }
    }

    /// Resolve direct public declarations and `pub from ... import ...` declarations in a library entrypoint into
    /// checked public exports.
    ///
    /// A single source name can map to several checked exports when the provider exposes same-name overloads. The
    /// resolver therefore preserves all matching exports and only applies the consumer-facing alias to each one.
    pub fn resolve(
        &self,
        lib_module: &ParsedModule,
    ) -> Result<Vec<CheckedNamedExport>, Vec<incan_frontend::diagnostics::CompileError>> {
        let mut errors = Vec::new();
        let mut resolved = Vec::new();
        let mut exported_names = LibraryExportBindingRegistry::default();
        let known_modules: Vec<String> = self.module_exports.keys().cloned().collect();
        let entrypoint_exports = self.module_exports.get(&module_key(&lib_module.path_segments));

        if let Some(exports_by_name) = entrypoint_exports {
            Self::append_direct_public_exports(
                lib_module,
                exports_by_name,
                &mut exported_names,
                &mut resolved,
                &mut errors,
            );
        }

        for decl in &lib_module.ast.declarations {
            let Declaration::Import(import) = &decl.node else {
                continue;
            };
            if !matches!(import.visibility, incan_frontend::ast::Visibility::Public) {
                continue;
            }

            if let Some((source_path, items)) = Self::checked_provider_import(&import.kind) {
                let Some(exports_by_name) = entrypoint_exports else {
                    errors.push(diagnostics::errors::library_reexport_unknown_module(
                        &module_key(&lib_module.path_segments),
                        &known_modules,
                        decl.span,
                    ));
                    continue;
                };

                for item in items {
                    let exported_name = item.alias.as_ref().unwrap_or(&item.name).clone();
                    if let Err(error) = exported_names.register(&exported_name, decl.span) {
                        errors.push(error);
                        continue;
                    }

                    let Some(exports) = exports_by_name.get(exported_name.as_str()) else {
                        let available = exports_by_name
                            .keys()
                            .map(|name| (*name).to_owned())
                            .collect::<Vec<_>>();
                        errors.push(diagnostics::errors::import_not_exported(
                            &item.name,
                            &source_path,
                            &available,
                            decl.span,
                        ));
                        continue;
                    };
                    resolved.extend(exports.iter().copied().cloned());
                }
                continue;
            }

            let ImportKind::From { module, items } = &import.kind else {
                errors.push(diagnostics::errors::library_pub_reexport_requires_from(decl.span));
                continue;
            };

            let module_name = module_key(&module.segments);
            let Some(exports_by_name) = self.module_exports.get(&module_name) else {
                errors.push(diagnostics::errors::library_reexport_unknown_module(
                    &module.to_incan_path(),
                    &known_modules,
                    decl.span,
                ));
                continue;
            };

            for item in items {
                let exported_name = item.alias.as_ref().unwrap_or(&item.name).clone();
                if let Err(error) = exported_names.register(&exported_name, decl.span) {
                    errors.push(error);
                    continue;
                }

                let Some(exports) = exports_by_name.get(item.name.as_str()) else {
                    let available = exports_by_name
                        .keys()
                        .map(|name| (*name).to_owned())
                        .collect::<Vec<_>>();
                    errors.push(diagnostics::errors::import_not_exported(
                        &item.name,
                        &module.to_incan_path(),
                        &available,
                        decl.span,
                    ));
                    continue;
                };

                let candidates = entrypoint_exports
                    .and_then(|exports| exports.get(exported_name.as_str()))
                    .map_or(&[][..], Vec::as_slice);
                resolved.extend(
                    exports
                        .iter()
                        .map(|export| export.projected_through_reexport(&exported_name, candidates)),
                );
            }
        }

        if errors.is_empty() { Ok(resolved) } else { Err(errors) }
    }

    /// Identify provider imports whose checked bindings already retain their admitted declaration identities.
    ///
    /// The checker resolves and authorizes standard namespaces before publication. Their source spelling uses
    /// `From`, but their exports belong to a provider just like `pub::` imports, not to this library's local modules.
    /// This classification grants no namespace ownership and never reconstructs an identity from a package name.
    fn checked_provider_import(kind: &ImportKind) -> Option<(String, &[ImportItem])> {
        match kind {
            ImportKind::RustFrom {
                crate_name,
                path,
                items,
                ..
            } => {
                let source = std::iter::once("rust")
                    .chain(std::iter::once(crate_name.as_str()))
                    .chain(path.iter().map(String::as_str))
                    .collect::<Vec<_>>()
                    .join("::");
                Some((source, items))
            }
            ImportKind::PubFrom { library, path, items } => {
                let source = std::iter::once("pub")
                    .chain(std::iter::once(library.as_str()))
                    .chain(path.iter().map(String::as_str))
                    .collect::<Vec<_>>()
                    .join("::");
                Some((source, items))
            }
            ImportKind::From { module, items }
                if !module.is_absolute
                    && module.parent_levels == 0
                    && module.segments.first().is_some_and(|root| root == "std") =>
            {
                Some((module.to_incan_path(), items))
            }
            _ => None,
        }
    }

    /// Append each checked direct binding group once, preserving its overloads and source order. The collision
    /// registry remains shared with later import projections so distinct reexports still receive their diagnostics.
    fn append_direct_public_exports(
        lib_module: &ParsedModule,
        exports_by_name: &CheckedExportsByName<'_>,
        exported_names: &mut LibraryExportBindingRegistry,
        resolved: &mut Vec<CheckedNamedExport>,
        errors: &mut Vec<diagnostics::CompileError>,
    ) {
        let mut direct_groups = HashSet::new();
        for (export_name, export_span) in Self::direct_public_exports(lib_module) {
            let exports = exports_by_name.get(export_name.as_str());
            if exports.is_some() && !direct_groups.insert(export_name.clone()) {
                continue;
            }
            if let Err(error) = exported_names.register(&export_name, export_span) {
                errors.push(error);
                continue;
            }
            if let Some(exports) = exports {
                resolved.extend(exports.iter().copied().cloned());
            }
        }
    }

    /// Return public names declared directly by the library entrypoint, excluding public imports that are resolved from
    /// their source module below.
    pub fn direct_public_exports(lib_module: &ParsedModule) -> Vec<(String, incan_frontend::ast::Span)> {
        lib_module
            .ast
            .declarations
            .iter()
            .filter_map(|decl| match &decl.node {
                Declaration::Function(function)
                    if matches!(function.visibility, incan_frontend::ast::Visibility::Public) =>
                {
                    Some((function.name.clone(), decl.span))
                }
                Declaration::Model(model) if matches!(model.visibility, incan_frontend::ast::Visibility::Public) => {
                    Some((model.name.clone(), decl.span))
                }
                Declaration::Class(class) if matches!(class.visibility, incan_frontend::ast::Visibility::Public) => {
                    Some((class.name.clone(), decl.span))
                }
                Declaration::Trait(trait_decl)
                    if matches!(trait_decl.visibility, incan_frontend::ast::Visibility::Public) =>
                {
                    Some((trait_decl.name.clone(), decl.span))
                }
                Declaration::Enum(enum_decl)
                    if matches!(enum_decl.visibility, incan_frontend::ast::Visibility::Public) =>
                {
                    Some((enum_decl.name.clone(), decl.span))
                }
                Declaration::Newtype(newtype_decl)
                    if matches!(newtype_decl.visibility, incan_frontend::ast::Visibility::Public) =>
                {
                    Some((newtype_decl.name.clone(), decl.span))
                }
                Declaration::TypeAlias(alias)
                    if matches!(alias.visibility, incan_frontend::ast::Visibility::Public) =>
                {
                    Some((alias.name.clone(), decl.span))
                }
                Declaration::Const(konst) if matches!(konst.visibility, incan_frontend::ast::Visibility::Public) => {
                    Some((konst.name.clone(), decl.span))
                }
                Declaration::Static(static_decl)
                    if matches!(static_decl.visibility, incan_frontend::ast::Visibility::Public) =>
                {
                    Some((static_decl.name.clone(), decl.span))
                }
                Declaration::Alias(alias) if matches!(alias.visibility, incan_frontend::ast::Visibility::Public) => {
                    Some((alias.name.clone(), decl.span))
                }
                Declaration::Partial(partial)
                    if matches!(partial.visibility, incan_frontend::ast::Visibility::Public) =>
                {
                    Some((partial.name.clone(), decl.span))
                }
                _ => None,
            })
            .collect()
    }
}
