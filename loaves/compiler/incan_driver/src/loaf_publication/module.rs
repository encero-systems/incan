//! Capture and admit one source module's publication contribution under its checked namespace identity.

use super::{
    Arc, BTreeMap, BTreeSet, Declaration, ImportKind, LIBRARY_REGISTRY_ENTRY_MODULE, ParsedModule, PublicationFacts,
    TypeChecker, Visibility, collect_checked_api_alias_metadata, collect_checked_api_metadata,
    collect_checked_made_private_types, collect_checked_public_exports_with_origin_pool,
    collect_checked_registry_metadata,
};
use incan_frontend::api_metadata::checked_program_entry;
use incan_frontend::library_publication::ModulePublication;

#[cfg(test)]
mod tests;

type ModuleRows = (
    (Vec<String>, Arc<[super::CheckedNamedExport]>),
    super::CheckedApiMetadata,
    super::CheckedApiMetadata,
    super::CheckedRegistryMetadataModule,
);

impl PublicationFacts {
    /// Name the selected module's registry and migration projections by the same entry/inspection contract for
    /// fresh checking and a library contribution demanded from retained namespace facts.
    pub fn namespace_publication_paths(&self, module: &ParsedModule, entry: bool) -> (Vec<String>, Vec<String>) {
        let published_path = if entry {
            Vec::new()
        } else {
            module.path_segments.clone()
        };
        let registry_path = match (entry, self.inspection) {
            (false, _) => module.path_segments.clone(),
            (true, false) => vec![LIBRARY_REGISTRY_ENTRY_MODULE.to_owned()],
            (true, true) => module
                .file_path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .map(|stem| vec![stem.to_owned()])
                .unwrap_or_else(|| module.path_segments.clone()),
        };
        (registry_path, published_path)
    }

    /// Gather declaration-owned values once, before the checker releases its transient expression facts.
    pub(super) fn capture_module(
        &mut self,
        module: &ParsedModule,
        checker: &TypeChecker,
        entry: bool,
    ) -> ModulePublication {
        let exports = collect_checked_public_exports_with_origin_pool(&module.ast, checker, &mut self.type_origins);
        let (registry_path, published_path) = self.namespace_publication_paths(module, entry);
        let mut native_queries = checker.observed_rust_metadata_queries();
        let mut public_native = BTreeSet::new();
        for declaration in &module.ast.declarations {
            let Declaration::Import(import) = &declaration.node else {
                continue;
            };
            let ImportKind::RustFrom {
                crate_name,
                path,
                items,
                ..
            } = &import.kind
            else {
                continue;
            };
            for item in items {
                let canonical = std::iter::once(crate_name.as_str())
                    .chain(path.iter().map(String::as_str))
                    .chain(std::iter::once(item.name.as_str()))
                    .collect::<Vec<_>>()
                    .join("::");
                if import.visibility == Visibility::Public {
                    public_native.insert(canonical.clone());
                }
                native_queries.insert(canonical);
            }
        }
        let aliases = collect_checked_api_alias_metadata(&module.ast, registry_path.clone());
        let registries = collect_checked_registry_metadata(checker.type_info(), registry_path, &self.package);
        let registry_types = registries
            .entries
            .iter()
            .map(|entry| entry.owner_types.clone())
            .collect();
        let mut operations: Vec<_> = checker
            .type_info()
            .declarations
            .provider_operations
            .values()
            .cloned()
            .collect();
        operations.sort_by(|left, right| left.operation.cmp(&right.operation));
        let mut capabilities: Vec<_> = checker
            .type_info()
            .declarations
            .capabilities
            .values()
            .filter(|value| value.is_public)
            .cloned()
            .collect();
        capabilities.sort_by(|left, right| left.capability.cmp(&right.capability));
        let export_origins = exports
            .first()
            .map(|export| Arc::clone(&export.identity.type_origins))
            .unwrap_or_default();
        ModulePublication {
            package: self.package.clone(),
            module_path: module.path_segments.clone(),
            exports: exports.into(),
            export_origins,
            api: collect_checked_api_metadata(&module.ast, checker, module.path_segments.clone()),
            aliases,
            registries,
            registry_types,
            made_private_types: collect_checked_made_private_types(&module.ast, &published_path),
            operations,
            capabilities,
            native_meanings: checker
                .type_info()
                .selected_native_meanings()
                .map(|(owner, meaning)| (owner.clone(), Arc::clone(meaning)))
                .collect::<BTreeMap<_, _>>()
                .into_iter()
                .collect(),
            native_queries,
            public_native,
            program_entry: checked_program_entry(&module.ast, checker, &self.package, module.path_segments.clone()),
        }
    }

    /// Reassemble sparse checker observations and admitted namespaces in the original collected-module order.
    /// Moving the four aligned projections preserves package bytes without copying metadata payloads.
    pub(super) fn order_modules(&mut self, modules: &[ParsedModule]) -> super::CliResult<()> {
        let count = self.exports_by_source_module.len();
        if [
            self.api_modules.len(),
            self.alias_modules.len(),
            self.registry_modules.len(),
        ]
        .iter()
        .any(|length| *length != count)
        {
            return Err(super::CliError::failure(
                "library publication module projections are misaligned",
            ));
        }
        let positions: std::collections::HashMap<_, _> = modules
            .iter()
            .enumerate()
            .map(|(index, module)| (module.path_segments.as_slice(), index))
            .collect();
        let mut ordered: Vec<Option<ModuleRows>> = (0..modules.len()).map(|_| None).collect();
        let exports = std::mem::take(&mut self.exports_by_source_module);
        let api = std::mem::take(&mut self.api_modules);
        let aliases = std::mem::take(&mut self.alias_modules);
        let registries = std::mem::take(&mut self.registry_modules);
        for (((exports, api), aliases), registries) in exports.into_iter().zip(api).zip(aliases).zip(registries) {
            let index = positions.get(exports.0.as_slice()).ok_or_else(|| {
                super::CliError::failure(format!(
                    "library publication names an uncollected module `{}`",
                    exports.0.join("::")
                ))
            })?;
            if ordered[*index].replace((exports, api, aliases, registries)).is_some() {
                return Err(super::CliError::failure("library publication repeats a source module"));
            }
        }
        self.exports_by_source_module.reserve(count);
        self.api_modules.reserve(count);
        self.alias_modules.reserve(count);
        self.registry_modules.reserve(count);
        for (row, module) in ordered.into_iter().zip(modules) {
            let (exports, api, aliases, registries) = row.ok_or_else(|| {
                super::CliError::failure(format!(
                    "library publication has no contribution for `{}`",
                    module.path_segments.join("::")
                ))
            })?;
            self.exports_by_source_module.push(exports);
            self.api_modules.push(api);
            self.alias_modules.push(aliases);
            self.registry_modules.push(registries);
        }
        Ok(())
    }

    /// Move unretained exports, API, registry and native-query collections into the ordinary package projection.
    pub(super) fn absorb_module(&mut self, contribution: ModulePublication, checker: &TypeChecker) {
        let ModulePublication {
            module_path,
            exports,
            api,
            aliases,
            registries,
            registry_types,
            made_private_types,
            operations,
            capabilities,
            native_queries,
            public_native,
            program_entry,
            ..
        } = contribution;
        let kept = KeptRows {
            native_queries,
            made_private_types,
            api,
            aliases,
            registries,
            exports: (module_path, exports),
            program_entry,
        };
        let read = ReadRows {
            public_native: &public_native,
            operations: &operations,
            capabilities: &capabilities,
            registry_types: &registry_types,
        };
        self.fold_module(kept, read, checker);
    }

    /// Feed the ordinary package projection with either a freshly checked or an admitted module contribution.
    /// API, registry and native-query projections are copied at their mutable package boundary; exports share one
    /// payload.
    pub fn admit_module(&mut self, contribution: &ModulePublication, checker: &TypeChecker) {
        let kept = KeptRows {
            native_queries: contribution.native_queries.clone(),
            made_private_types: contribution.made_private_types.clone(),
            api: contribution.api.clone(),
            aliases: contribution.aliases.clone(),
            registries: contribution.registries.clone(),
            exports: (contribution.module_path.clone(), Arc::clone(&contribution.exports)),
            program_entry: contribution.program_entry.clone(),
        };
        let read = ReadRows {
            public_native: &contribution.public_native,
            operations: &contribution.operations,
            capabilities: &contribution.capabilities,
            registry_types: &contribution.registry_types,
        };
        self.fold_module(kept, read, checker);
    }

    /// The one fold of a module contribution into the package projection, for a checked and an admitted module alike.
    /// Registry entries take their closed value types from the contribution's aligned list, which a stored
    /// contribution keeps apart from its portable registry projection.
    fn fold_module(&mut self, mut kept: KeptRows, read: ReadRows<'_>, checker: &TypeChecker) {
        self.collect_native_rust_items(kept.native_queries, read.public_native, checker);
        self.collect_provider_operations(read.operations);
        self.collect_capability_declarations(read.capabilities);
        self.made_private_types.extend(kept.made_private_types);
        self.api_modules.push(kept.api);
        self.alias_modules.push(kept.aliases);
        for (entry, types) in kept.registries.entries.iter_mut().zip(read.registry_types) {
            entry.owner_types = types.clone();
        }
        self.registry_modules.push(kept.registries);
        self.exports_by_source_module.push(kept.exports);
        self.program_entries.extend(kept.program_entry);
    }
}

/// What the package projection keeps of one module contribution: moved out of an owned contribution, or copied from a
/// shared one.
struct KeptRows {
    native_queries: BTreeSet<String>,
    made_private_types: Vec<super::MadePrivateTypeExport>,
    api: super::CheckedApiMetadata,
    aliases: super::CheckedApiMetadata,
    registries: super::CheckedRegistryMetadataModule,
    exports: (Vec<String>, Arc<[super::CheckedNamedExport]>),
    program_entry: Option<super::ProgramEntryExport>,
}

/// What the fold of one module contribution only reads.
struct ReadRows<'a> {
    public_native: &'a BTreeSet<String>,
    operations: &'a [incan_frontend::typechecker::ProviderOperationDeclarationInfo],
    capabilities: &'a [incan_frontend::typechecker::CapabilityDeclarationInfo],
    registry_types: &'a [Option<Arc<incan_semantics_core::registry_value_types::RegistryValueTypes>>],
}
