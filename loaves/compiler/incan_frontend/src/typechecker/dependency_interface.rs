//! Immutable dependency-interface snapshots and the deterministic legacy comparison oracle.
//!
//! Each source module is collected once into a sealed interface. Downstream checkers install those immutable
//! interfaces directly; the deterministic snapshot remains the comparison oracle for the retained legacy fallback.

use super::nominal_type_param_bounds::NominalBoundTable;
use super::{
    Arc, CanonicalSymbolId, Declaration, DeclarationCallableTypes, DependencyMemberReexport,
    DependencyRegistryDefinitions, ExportedSymbol, FunctionOverloadInfo, HashMap, ImportPath, MethodReadDecorator,
    PartialProjectionInfo, Program, PublicLibraryTypeIdentity, SemanticSourceTargetKind, Symbol, SymbolKind,
    SymbolOrigin, TraitInfo, TransitiveLayout, TypeAliasTarget, TypeChecker, TypeInfo, ownership_contracts,
};
#[cfg(test)]
use super::{CompileError, ResolvedType};

mod checked_namespace;
mod compiled_bases;
mod interface_releases;
pub use interface_releases::DependencyInterfaceRelease;
use interface_releases::InterfaceState;
mod provider_instances;
mod provider_partitions;
mod reexports;
mod source_layouts;
use provider_partitions::ProviderFacts;
use source_layouts::{ProviderLayouts, append_layouts, merge_layouts, provider_layouts, provider_transitive_semantics};
#[cfg(test)]
mod provider_import_tests;
#[cfg(test)]
mod restored_provider_tests;
mod stable_encoding;

pub use checked_namespace::executable_frames;
pub use checked_namespace::{
    AdoptedTables, CheckedNamespaceError, CheckedNamespaceInterface, NamespaceCell, NamespaceCrumb, PackagePathNames,
    PackagePathResolver, PackageRows, ResolvedRows, current_identity, executable_body_value, executable_module_value,
    executable_scope_value, join_read, read_identity_text, restore_executable_body_value,
    restore_executable_module_value, restore_executable_scope_value, stored_identity, to_atom, to_cell,
};
pub(crate) use checked_namespace::{
    CheckedCellProjection, NamespaceMemberIdentities, callable_projection, contract_projection, install_projection,
    source_span_field_ids,
};
use serde::Serialize;
use stable_encoding::stable_encode;

use super::transitive_layouts::{LayoutWrites, built_table};

type ImportedFunctionSignatures =
    HashMap<CanonicalSymbolId, Result<Option<incan_semantics_core::stable_identity::DeclarationSignature>, ()>>;

/// Schema version for the complete dependency-interface snapshot compared by the shadow oracle.
pub const MODULE_DEPENDENCY_INTERFACE_SNAPSHOT_VERSION: u32 = 7;

/// One immutable preparation per Loaf key. The entry handle keeps the map lock outside the preparation itself.
type LoafPreparations<T> = Arc<std::sync::Mutex<HashMap<String, Arc<std::sync::OnceLock<Arc<T>>>>>>;

/// A compiled library's published ownership contracts by callable, or why its manifest supplies none.
type ExportedContracts = Result<Vec<(CanonicalSymbolId, crate::ownership_metadata::CheckedOwnershipContract)>, String>;

/// Build-scoped immutable preparations shared by the fresh checkers of one collected module graph.
///
/// The cache contains only manifest-derived dependency facts. It never stores local declarations, lexical imports,
/// diagnostics produced by a source module, or a merged source dependency closure.
#[derive(Clone, Debug, Default)]
pub struct DependencyInterfacePreparationCache {
    /// Immutable compiled tables for each exact dependency set selected in this module graph.
    compiled_bases: compiled_bases::CompiledBases,
    pub(super) foreign_remappings: LoafPreparations<PreparedForeignRemapping>,
    /// Each compiled library's nominal public types with their canonical spellings and admitted identities.
    pub(super) canonical_remappings: LoafPreparations<PreparedCanonicalRemapping>,
    /// Each compiled Loaf's install record, by Loaf key: what installing it reads of it.
    pub(super) install_records:
        Arc<std::sync::Mutex<HashMap<String, Arc<crate::library_manifest::install_record::LoafInstallRecord>>>>,
    /// Exact imported function signatures reached by this build, including missing or conflicting evidence.
    pub(super) imported_function_signatures: Arc<std::sync::Mutex<ImportedFunctionSignatures>>,
    /// Each compiled library's published ownership contracts, or why its manifest supplies none.
    pub(super) exported_contracts: LoafPreparations<ExportedContracts>,
    /// Each compiled Loaf's nominal type origins, by Loaf key, for the foreign preparations that reach it.
    pub(super) type_origins: LoafPreparations<LoafTypeOrigins>,
    /// How often each compiled library's canonical type remapping was evaluated by the checkers sharing this cache.
    #[cfg(test)]
    pub(super) canonical_evaluations: Arc<std::sync::Mutex<std::collections::BTreeMap<String, usize>>>,
    /// How often the checkers sharing this cache built each compiled declaration's layout, by declaration name.
    #[cfg(test)]
    pub(super) layout_builds: Arc<std::sync::Mutex<std::collections::BTreeMap<String, usize>>>,
    /// How often the checkers sharing this cache collected each compiled Loaf's nominal type origins, by Loaf key.
    #[cfg(test)]
    pub(super) origin_collections: Arc<std::sync::Mutex<std::collections::BTreeMap<String, usize>>>,
    /// Whether the checkers sharing this cache build each deferred layout when they install it.
    #[cfg(test)]
    pub(super) eager_layouts: bool,
}

/// Share one preparation with other readers of the same admitted Loaf key. Work for different keys never holds
/// the inventory lock and may proceed independently.
pub(super) fn prepare_loaf_value<T>(
    inventory: &LoafPreparations<T>,
    key: &str,
    build: impl FnOnce() -> Arc<T>,
) -> Arc<T> {
    let entry = {
        let mut inventory = inventory.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = inventory.get(key) {
            Arc::clone(entry)
        } else {
            Arc::clone(inventory.entry(key.to_owned()).or_default())
        }
    };
    Arc::clone(entry.get_or_init(build))
}

#[cfg(test)]
impl DependencyInterfacePreparationCache {
    /// A cache whose checkers build every compiled declaration's layout when they install it, as every install built
    /// them before layouts were built on demand.
    pub(crate) fn eager_layouts() -> Self {
        Self {
            eager_layouts: true,
            ..Self::default()
        }
    }

    /// Count one collection of the nominal type origins of the Loaf indexed as `key`.
    pub(super) fn count_origin_collection(&self, key: &str) {
        let mut counts = self
            .origin_collections
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *counts.entry(key.to_owned()).or_default() += 1;
    }

    /// The nominal type origin collections of each compiled Loaf, by Loaf key.
    pub(crate) fn origin_collection_counts(&self) -> std::collections::BTreeMap<String, usize> {
        self.origin_collections
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// This cache with `record` as the install record of the Loaf indexed as `library`.
    pub(crate) fn with_install_record(
        self,
        library: &str,
        record: crate::library_manifest::install_record::LoafInstallRecord,
    ) -> Self {
        self.install_records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(library.to_owned(), Arc::new(record));
        self
    }

    /// Count one build of the compiled declaration `name`'s layout.
    pub(super) fn count_layout_build(&self, name: &str) {
        let mut counts = self
            .layout_builds
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *counts.entry(name.to_owned()).or_default() += 1;
    }

    /// The layout builds of each compiled declaration, by declaration name.
    pub(crate) fn layout_build_counts(&self) -> std::collections::BTreeMap<String, usize> {
        self.layout_builds
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Count one evaluation of `library`'s canonical type remapping.
    pub(super) fn count_canonical_evaluation(&self, library: &str) {
        let mut counts = self
            .canonical_evaluations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *counts.entry(library.to_owned()).or_default() += 1;
    }

    /// The canonical type remapping evaluations of each compiled library, by library.
    pub(crate) fn canonical_type_remapping_evaluations(&self) -> std::collections::BTreeMap<String, usize> {
        self.canonical_evaluations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

/// The nominal type origins one compiled Loaf's manifest references, keyed by binding key.
pub(super) type LoafTypeOrigins = std::collections::BTreeMap<String, crate::library_manifest::NominalTypeOriginExport>;

/// One nominal public type of a compiled Loaf: its public spelling, the canonical spelling every consumer of the Loaf
/// binds it to, and the provider identity it is admitted under.
#[derive(Clone, Debug)]
pub(super) struct CanonicalTypeEntry {
    pub(super) public_name: String,
    pub(super) canonical_name: String,
    pub(super) identity: PublicLibraryTypeIdentity,
}

/// Immutable root spellings and ordered identities selected from a compiled Loaf's install record.
#[derive(Debug)]
pub(in crate::typechecker) struct PreparedCanonicalRemapping {
    /// Exact declaration identities to install in record order.
    pub(in crate::typechecker) entries: Vec<CanonicalTypeEntry>,
    /// Shared source-to-canonical substitutions for the Loaf root.
    pub(in crate::typechecker) spellings: Arc<HashMap<String, String>>,
}

/// One compiled Loaf's prepared foreign nominal remapping and the effects its installation replays.
#[derive(Clone, Debug)]
pub(super) struct PreparedForeignRemapping {
    pub(super) remapping: Arc<HashMap<String, String>>,
    pub(super) replacing_identities: Arc<HashMap<String, PublicLibraryTypeIdentity>>,
    pub(super) preserving_identities: Arc<HashMap<String, PublicLibraryTypeIdentity>>,
    pub(super) appending_types: Arc<HashMap<String, Vec<TransitiveLayout<TypeInfo>>>>,
    pub(super) preserving_types: Arc<HashMap<String, Vec<TransitiveLayout<TypeInfo>>>>,
    pub(super) errors: Arc<[crate::diagnostics::CompileError]>,
}

/// One provider's sealed dependency interface, built once from its successful local checker.
///
/// The interface is retained behind [`Arc`] by orchestration. This stage keeps legacy dependency collection as the
/// lookup authority; the provider snapshot is the immutable candidate that tests compare with the legacy oracle.
#[derive(Clone, Debug)]
pub struct ModuleDependencyInterface {
    /// Canonical collected-module key selecting this provider.
    pub module_name: String,
    /// True module identity segments, kept distinct from flattened cache keys.
    pub module_path: Vec<String>,
    /// Whether the sealed surface is the public projection or a standard package's complete sibling projection.
    pub public_only: bool,
    /// Public visibility projection shared since stage 1.
    pub exports: Arc<[ExportedSymbol]>,
    /// Exact member symbols after facade re-export refresh.
    member_symbols: Arc<HashMap<String, SymbolKind>>,
    /// Transparent type-alias targets after facade re-export refresh.
    member_type_aliases: Arc<HashMap<String, TypeAliasTarget>>,
    /// Checked registry definition owned by this provider, when present.
    registry_definitions: Option<DependencyRegistryDefinitions>,
    /// Provider-owned structural registry constants.
    registry_consts: Arc<HashMap<CanonicalSymbolId, Result<incan_semantics_core::SemanticRegistryValue, String>>>,
    /// The digest of the provider's const declarations, keyed by each of its public consts.
    const_witnesses: Arc<HashMap<CanonicalSymbolId, [u8; 32]>>,
    /// The key the provider's own check gave each of its methods, signature included.
    member_keys: Arc<std::collections::BTreeMap<CanonicalSymbolId, String>>,
    /// Partial projections after facade re-export refresh.
    member_partial_projections: Arc<HashMap<String, PartialProjectionInfo>>,
    /// Direct provider declarations before facade projection.
    direct_member_symbols: Arc<HashMap<String, SymbolKind>>,
    /// Direct provider alias targets before facade projection.
    direct_member_type_aliases: Arc<HashMap<String, TypeAliasTarget>>,
    /// Direct provider canonical identities before facade projection.
    direct_member_identities: Arc<HashMap<String, CanonicalSymbolId>>,
    /// Bounds of exact nominal declarations, shared from a fresh check or projected from the existing checked API.
    nominal_type_param_bounds: NominalBoundTable,
    /// Provider-owned declaration scopes used to interpret nominal signatures.
    declaration_nominal_scopes: Arc<HashMap<CanonicalSymbolId, Arc<super::nominal_names::DeclarationScope>>>,
    /// Carrier spellings contributed by the retained provider declaration scopes.
    retained_nominal_carriers: Arc<std::collections::BTreeMap<CanonicalSymbolId, String>>,
    /// Original provider callable templates.
    declaration_callables: Arc<HashMap<CanonicalSymbolId, DeclarationCallableTypes>>,
    /// Explicit ownership contracts of provider functions and methods, so a consumer projects the same call value
    /// types and access obligations as a caller in the provider's own module.
    input_contracts:
        Arc<std::collections::BTreeMap<CanonicalSymbolId, crate::ownership_metadata::CheckedOwnershipContract>>,
    /// Read-time applications published by the exact completed source module check.
    method_read_decorators: Option<Arc<HashMap<CanonicalSymbolId, Vec<MethodReadDecorator>>>>,
    /// Closed ownership defaults include any private constructor reached by a public declaration.
    constructor_defaults: Arc<HashMap<CanonicalSymbolId, Vec<Option<ownership_contracts::defaults::DefaultValue>>>>,
    /// What the provider's private nominal declarations store, by the carrier key a public signature names them with.
    private_borrows: Arc<std::collections::BTreeMap<String, crate::ownership_metadata::StoredBorrows>>,
    /// Source re-export links published by the provider.
    member_reexports: Arc<HashMap<String, DependencyMemberReexport>>,
    /// Public-library re-export links needed only by Body IR checking.
    body_ir_pub_reexports: Arc<HashMap<String, (ImportPath, String)>>,
    /// Direct provider partial projections before facade projection.
    direct_member_partial_projections: Arc<HashMap<String, PartialProjectionInfo>>,
    /// Provider-qualified derivable-module entries.
    derivable_modules: Arc<HashMap<String, Vec<String>>>,
    /// Provider-qualified canonical derive-trait identities.
    derivable_trait_identities: Arc<HashMap<String, CanonicalSymbolId>>,
    /// Provider-qualified trait metadata.
    module_traits: Arc<HashMap<String, TraitInfo>>,
    /// Provider-qualified native derive paths.
    trait_rust_derive_paths: Arc<HashMap<String, Vec<String>>>,
    /// Provider-owned nominal layouts retained for transitive signature lookup.
    transitive_public_types: Arc<HashMap<String, Vec<TransitiveLayout<TypeInfo>>>>,
    /// Provider-owned trait layouts retained for transitive signature lookup.
    transitive_public_traits: Arc<HashMap<String, Vec<TransitiveLayout<TraitInfo>>>>,
    /// Compiled libraries whose semantic interfaces provider signatures reference.
    compiled_libraries: Arc<[String]>,
    /// Checked identities for compiled-library types referenced by provider signatures, other than those that the
    /// provider's own dependencies or a library in [`Self::compiled_libraries`] supply.
    public_library_type_identities: Arc<HashMap<String, PublicLibraryTypeIdentity>>,
    /// Historical provider symbols retained in declaration order for checker-wide semantic scans.
    symbol_rows: Arc<[(Symbol, Option<CanonicalSymbolId>)]>,
    /// The checked rows this interface was built from when its own module's check sealed it: what the store keeps of
    /// the module, so its publication reuses them instead of collecting them again.
    checked_rows: Option<Arc<CheckedNamespaceInterface>>,
    /// Deferred receipt and external registrations for this installed interface.
    state: InterfaceState,
}

impl ModuleDependencyInterface {
    /// The checked rows this interface was built from by its own module's seal; `None` for a restored or a
    /// derived interface.
    pub fn checked_rows(&self) -> Option<&Arc<CheckedNamespaceInterface>> {
        self.checked_rows.as_ref()
    }

    /// Render the shadow-comparison receipt only when a caller requests it.
    /// Both fresh and restored providers already have the immutable lookup tables used by ordinary checking.
    pub fn snapshot(&self) -> &ModuleDependencyInterfaceSnapshot {
        self.state.snapshot.get_or_init(|| {
            let mut installed = TypeChecker::new();
            installed.install_dependency_interface(self);
            installed.dependency_interface_snapshot_for(
                &self.module_name,
                Some(self.symbol_rows.as_ref()),
                self.public_library_type_identities.as_ref(),
            )
        })
    }
}

/// A deterministic representation of all dependency-owned state in one fresh checker.
///
/// Equality is structural and derived. Each table sorts map entries by its rendered key while retaining sequence
/// indexes for ordered values, so a mismatch distinguishes changed contents from changed ordering without bespoke
/// semantic comparison code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleDependencyInterfaceSnapshot {
    /// Snapshot schema version, changed whenever the represented interface surface changes.
    pub version: u32,
    /// Complete legacy tables in stable table-name order.
    pub tables: Vec<DependencyInterfaceTableSnapshot>,
}

impl ModuleDependencyInterfaceSnapshot {
    /// Render a stable, line-oriented receipt suitable for a test failure or checked snapshot corpus.
    pub fn render(&self) -> String {
        let mut rendered = format!("module-dependency-interface-v{}\n", self.version);
        for table in &self.tables {
            rendered.push_str(&format!("[{}] {}\n", table.name, table.entries.len()));
            for entry in &table.entries {
                rendered.push_str(&hex::encode(entry));
                rendered.push('\n');
            }
        }
        rendered
    }
}

/// One legacy dependency-interface table rendered into deterministic entry order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DependencyInterfaceTableSnapshot {
    /// Stable table name used by mismatch diagnostics.
    pub name: &'static str,
    /// Complete key/value records, sorted unless the source table is intrinsically ordered.
    pub entries: Vec<Vec<u8>>,
}

/// Exact state contributed while one provider was collected inside its component builder.
struct ProviderCollectionReceipt {
    /// Ready layouts of this source provider. The component and the sealed interface share their immutable cells.
    layouts: ProviderLayouts,
    symbol_range: std::ops::Range<usize>,
    compiled_libraries: Vec<String>,
    public_library_type_identities: HashMap<String, PublicLibraryTypeIdentity>,
}

impl TypeChecker {
    /// Share one build's immutable compiled-dependency preparations with this fresh checker.
    pub fn set_dependency_interface_preparation_cache(&mut self, cache: DependencyInterfacePreparationCache) {
        self.dependency_interface_preparation_cache = cache;
    }

    /// Select the immutable provider handles that form the next module's exact dependency closure.
    pub fn select_dependency_interfaces(&mut self, interfaces: Vec<Arc<ModuleDependencyInterface>>) {
        self.selected_dependency_interfaces = interfaces;
    }

    /// Consume selected handles only when they match the complete dependency list in stable closure order.
    pub(super) fn take_exact_dependency_interfaces(
        &mut self,
        dependencies: &[(&str, &Program)],
    ) -> Option<Vec<Arc<ModuleDependencyInterface>>> {
        let exact = self.selected_dependency_interfaces.len() == dependencies.len()
            && self
                .selected_dependency_interfaces
                .iter()
                .zip(dependencies)
                .all(|(interface, (name, _))| interface.module_name == *name);
        exact.then(|| std::mem::take(&mut self.selected_dependency_interfaces))
    }

    /// Capture every dependency-owned table and historical symbol row from the current checker.
    ///
    /// This method does not mutate or authorize lookup. It is the shadow oracle for migration to shared immutable
    /// interfaces: tests compare snapshots produced by legacy collection with snapshots produced by the candidate
    /// builder before any candidate value may answer a checker lookup.
    pub fn dependency_interface_snapshot(&self) -> ModuleDependencyInterfaceSnapshot {
        let tables = vec![
            ordered_nested_table("public_exports", &self.dependency_exports),
            nested_table("member_symbols", &self.dependency_member_symbols),
            nested_table("member_type_aliases", &self.dependency_member_type_aliases),
            map_table("registry_definitions", &self.dependency_registry_definitions),
            map_table("registry_consts", &self.dependency_registry_consts),
            nested_table(
                "member_partial_projections",
                &self.dependency_member_partial_projections,
            ),
            nested_table("direct_member_symbols", &self.dependency_direct_member_symbols),
            nested_table(
                "direct_member_type_aliases",
                &self.dependency_direct_member_type_aliases,
            ),
            nested_table("direct_member_identities", &self.dependency_direct_member_identities),
            shared_map_table("declaration_nominal_scopes", &self.declaration_nominal_scopes),
            map_table("retained_nominal_carriers", &self.retained_nominal_carriers),
            map_table("declaration_callables", &self.declaration_callables),
            map_table("constructor_defaults", &self.constructor_defaults.0),
            shared_map_table("private_borrows", &self.private_storage.dependencies),
            map_table("input_contracts", &self.dependency_input_contracts),
            nested_table("member_reexports", &self.dependency_member_reexports),
            nested_table("body_ir_pub_reexports", &self.body_ir_dependency_pub_reexports),
            map_table("module_paths", &self.dependency_module_path_segments),
            nested_table(
                "direct_member_partial_projections",
                &self.dependency_direct_member_partial_projections,
            ),
            map_table("derivable_modules", &self.dependency_derivable_modules),
            map_table(
                "derivable_trait_identities",
                &self.dependency_derivable_trait_identities,
            ),
            map_table("module_traits", &self.dependency_module_traits),
            map_table("trait_rust_derive_paths", &self.dependency_trait_rust_derive_paths),
            map_table(
                "transitive_public_types",
                &built_table(&self.transitive_pub_types, self),
            ),
            map_table(
                "transitive_public_traits",
                &built_table(&self.transitive_pub_traits, self),
            ),
            map_table("public_library_type_identities", &*self.public_library_type_identities),
            DependencyInterfaceTableSnapshot {
                name: "symbol_rows",
                entries: self
                    .symbols
                    .dependency_interface_symbols()
                    .map(|(id, symbol, identity)| stable_encode(&(id, symbol, identity)))
                    .collect(),
            },
        ];
        ModuleDependencyInterfaceSnapshot {
            version: MODULE_DEPENDENCY_INTERFACE_SNAPSHOT_VERSION,
            tables,
        }
    }

    /// Seal the successfully checked current module as one immutable provider interface.
    ///
    /// The current module's declarations are already complete and its exact dependency closure is still installed.
    /// A public namespace the store can hold is built from its checked rows, by the routine a restore uses, so a
    /// consumer reads the same tables whether the module was checked in this build or reused from the store. Any
    /// other module is never restored: the legacy cache extractors capture its provider-owned signatures, aliases,
    /// registries, traits, derives, re-exports and nominal declaration scopes without checking a body again.
    pub fn seal_current_module_dependency_interface(
        &mut self,
        module_name: &str,
        module_ast: &Program,
        exports: Arc<[ExportedSymbol]>,
        public_only: bool,
    ) -> Arc<ModuleDependencyInterface> {
        if public_only && let Some(interface) = self.seal_from_rows(module_name, module_ast, &exports) {
            return interface;
        }
        // Checker-derived only for what the rows cannot hold, never restored: a module with an unsupported declaration,
        // an empty module, the standard package's complete projection, a cycle component (whose rows are per module).
        self.dependency_exports
            .insert(module_name.to_string(), Arc::clone(&exports));
        let module_path = self.prepare_current_provider_seal(module_name, module_ast, public_only);
        let facts = provider_partitions::partition(self, std::slice::from_ref(&module_path), &[])
            .pop()
            .unwrap_or_default();
        self.seal_module_dependency_interface(module_name, module_path, exports, public_only, None, facts)
    }

    /// Collect and seal every member of one dependency component exactly once.
    ///
    /// Already-installed interfaces provide dependencies outside the component. Component members are predeclared
    /// together, collected under their own registered module paths and sealed with the exact historical symbol rows
    /// each collection produced. This is the only declaration-collection route retained for shared interfaces.
    pub fn build_dependency_interface_component(
        &mut self,
        modules: &[(&str, &Program, Arc<[ExportedSymbol]>)],
        declaration_context: &[(&str, &Program)],
        public_only: bool,
    ) -> Vec<Arc<ModuleDependencyInterface>> {
        let _trace = tracing::trace_span!(
            target: "incan::invocation",
            "incan_frontend::build_dependency_interface_component",
            modules = modules.len(),
            public_only,
        )
        .entered();
        let Some((_, first, _)) = modules.first() else {
            return Vec::new();
        };
        self.record_nominal_declaring_modules(first, declaration_context);
        let programs = modules
            .iter()
            .map(|(name, program, _)| (*name, *program))
            .collect::<Vec<_>>();
        for (name, _, exports) in modules {
            self.dependency_exports.insert((*name).to_string(), Arc::clone(exports));
        }
        self.predeclare_dependency_interfaces(&programs, public_only);
        let source = self.collected_source_layouts();
        self.transitive_pub_types = source.types.into_iter().collect();
        self.transitive_pub_traits = source.traits.into_iter().collect();
        let mut receipts = Vec::with_capacity(modules.len());
        {
            let _trace = tracing::trace_span!(
                target: "incan::invocation",
                "incan_frontend::import_dependency_interfaces",
                dependencies = modules.len(),
                public_only,
            )
            .entered();
            for (index, (name, program, _)) in modules.iter().enumerate() {
                let start = self.symbols.all_symbols().len();
                // The last provider's live layout state already has the required lifetime.
                self.component_layout_writes = (index + 1 < modules.len()).then(LayoutWrites::default);
                self.public_library_type_identities.clear();
                self.cached_pub_libraries.clear();
                self.registered_libraries.forget();
                self.foreign_pub_type_remappings.clear();
                self.pub_library_declaration_scopes.clear();
                if public_only {
                    self.import_module(program, name);
                } else {
                    self.import_module_all(program, name);
                }
                let mut compiled_libraries = self.cached_pub_libraries.keys().cloned().collect::<Vec<_>>();
                compiled_libraries.sort();
                let layouts = self.provider_layouts(name);
                if let Some(writes) = self.component_layout_writes.take() {
                    writes.restore(self);
                    append_layouts(&mut self.transitive_pub_types, &layouts.types);
                    append_layouts(&mut self.transitive_pub_traits, &layouts.traits);
                }
                receipts.push(ProviderCollectionReceipt {
                    layouts,
                    symbol_range: start..self.symbols.all_symbols().len(),
                    compiled_libraries,
                    public_library_type_identities: self.public_library_type_identities.published(),
                });
            }
        }
        self.refresh_dependency_member_symbols(&programs, public_only);
        let paths: Vec<_> = modules
            .iter()
            .map(|(name, _, _)| self.provider_seal_path(name))
            .collect();
        let symbol_ranges: Vec<_> = receipts.iter().map(|receipt| receipt.symbol_range.clone()).collect();
        let partitions = provider_partitions::partition(self, &paths, &symbol_ranges);
        modules
            .iter()
            .zip(paths)
            .zip(receipts)
            .zip(partitions)
            .map(|((((name, _, exports), path), receipt), facts)| {
                self.seal_module_dependency_interface(
                    name,
                    path,
                    Arc::clone(exports),
                    public_only,
                    Some(receipt),
                    facts,
                )
            })
            .collect()
    }

    /// Reconstruct the existing source-only inventory once before component collection starts. Compiled Loaf
    /// aliases and carrier keys share the live lookup maps but have no direct source member row here.
    fn collected_source_layouts(&self) -> ProviderLayouts {
        let mut collected = ProviderLayouts::default();
        for name in self.dependency_direct_member_symbols.keys() {
            let layouts = self.provider_layouts(name);
            merge_layouts(&mut collected.types, layouts.types);
            merge_layouts(&mut collected.traits, layouts.traits);
        }
        collected
    }

    /// Project this provider's ready layouts from the direct members under which it was collected.
    fn provider_layouts(&self, name: &str) -> ProviderLayouts {
        let Some(symbols) = self.dependency_direct_member_symbols.get(name) else {
            return ProviderLayouts::default();
        };
        let empty = HashMap::new();
        let identities = self
            .dependency_direct_member_identities
            .get(name)
            .map(Arc::as_ref)
            .unwrap_or(&empty);
        provider_layouts(symbols, identities)
    }

    /// Seal one provider from its selected fact partition and directly keyed dependency tables.
    fn seal_module_dependency_interface(
        &self,
        module_name: &str,
        module_path: Vec<String>,
        exports: Arc<[ExportedSymbol]>,
        public_only: bool,
        collection: Option<ProviderCollectionReceipt>,
        facts: ProviderFacts,
    ) -> Arc<ModuleDependencyInterface> {
        let direct_member_identities = cached_entry(self.dependency_direct_member_identities.get(module_name));
        let nominal_type_param_bounds = self.provider_nominal_type_param_bounds(direct_member_identities.values());
        let direct_member_symbols = cached_entry(self.dependency_direct_member_symbols.get(module_name));
        let (compiled_libraries, public_library_type_identities, layouts) = match collection {
            Some(receipt) => (
                receipt.compiled_libraries,
                receipt.public_library_type_identities,
                receipt.layouts,
            ),
            None => {
                let mut libraries = self.cached_pub_libraries.keys().cloned().collect::<Vec<_>>();
                libraries.sort();
                (
                    libraries,
                    self.public_library_type_identities.published(),
                    provider_layouts(&direct_member_symbols, &direct_member_identities),
                )
            }
        };
        Arc::new(ModuleDependencyInterface {
            module_name: module_name.to_string(),
            module_path,
            public_only,
            exports,
            member_symbols: cached_entry(self.dependency_member_symbols.get(module_name)),
            member_type_aliases: cached_entry(self.dependency_member_type_aliases.get(module_name)),
            registry_definitions: self.dependency_registry_definitions.get(module_name).cloned(),
            registry_consts: Arc::new(facts.registry_consts),
            const_witnesses: Arc::new(facts.const_witnesses),
            member_keys: Arc::new(facts.member_keys),
            member_partial_projections: cached_entry(self.dependency_member_partial_projections.get(module_name)),
            direct_member_symbols,
            direct_member_type_aliases: cached_entry(self.dependency_direct_member_type_aliases.get(module_name)),
            direct_member_identities,
            nominal_type_param_bounds,
            declaration_nominal_scopes: Arc::new(facts.declaration_nominal_scopes),
            retained_nominal_carriers: Arc::new(facts.retained_nominal_carriers),
            declaration_callables: Arc::new(facts.declaration_callables),
            constructor_defaults: Arc::new(facts.constructor_defaults),
            private_borrows: cached_entry(self.private_storage.dependencies.get(module_name)),
            input_contracts: Arc::new(facts.input_contracts),
            method_read_decorators: (!facts.method_read_decorators.is_empty())
                .then(|| Arc::new(facts.method_read_decorators)),
            member_reexports: cached_entry(self.dependency_member_reexports.get(module_name)),
            body_ir_pub_reexports: cached_entry(self.body_ir_dependency_pub_reexports.get(module_name)),
            direct_member_partial_projections: cached_entry(
                self.dependency_direct_member_partial_projections.get(module_name),
            ),
            derivable_modules: Arc::new(facts.derivable_modules),
            derivable_trait_identities: Arc::new(facts.derivable_trait_identities),
            module_traits: Arc::new(facts.module_traits),
            trait_rust_derive_paths: Arc::new(facts.trait_rust_derive_paths),
            transitive_public_types: Arc::new(layouts.types),
            transitive_public_traits: Arc::new(layouts.traits),
            compiled_libraries: Arc::from(compiled_libraries),
            public_library_type_identities: Arc::new(public_library_type_identities),
            symbol_rows: Arc::from(facts.symbol_rows),
            checked_rows: None,
            state: Default::default(),
        })
    }

    /// The namespace consumers read of a module whose checked rows the store can hold, built from them by the routine a
    /// restore uses, so a reused module answers its consumers as its own check did; `None` when the rows cannot.
    fn seal_from_rows(
        &mut self,
        module_name: &str,
        module_ast: &Program,
        exports: &Arc<[ExportedSymbol]>,
    ) -> Option<Arc<ModuleDependencyInterface>> {
        let path = self.provider_seal_path(module_name);
        let rows = CheckedNamespaceInterface::from_checked(module_name, &path, module_ast, self).ok()??;
        let interface = rows.interface_from_rows().ok()?;
        self.dependency_exports
            .insert(module_name.to_string(), Arc::clone(exports));
        Some(interface)
    }

    /// Use the registered dependency path when present and otherwise the current module's path or name.
    fn provider_seal_path(&self, module_name: &str) -> Vec<String> {
        self.dependency_module_path_segments
            .get(module_name)
            .cloned()
            .or_else(|| self.current_module_path.clone())
            .unwrap_or_else(|| vec![module_name.to_string()])
    }

    /// Build the current checked module's dependency tables and publish its own checked input contracts before
    /// selecting that provider's partition.
    fn prepare_current_provider_seal(
        &mut self,
        module_name: &str,
        module_ast: &Program,
        public_only: bool,
    ) -> Vec<String> {
        self.register_dependency_derivable_metadata(module_name, module_ast);
        self.cache_dependency_direct_member_symbols(module_name, module_ast, public_only);
        self.cache_dependency_registry_definitions(module_name, module_ast, public_only);
        self.cache_dependency_registry_consts(module_ast, true);
        self.cache_dependency_member_symbols(module_name, module_ast, public_only);
        self.cache_dependency_adoption_traits();
        let module_path = self.provider_seal_path(module_name);
        let provided = self
            .type_info
            .declarations
            .ownership_contracts
            .iter()
            .filter(|(identity, _)| provider_input_contract(identity, &module_path))
            .map(|(identity, contract)| (identity.clone(), contract.clone()));
        self.dependency_input_contracts.extend(provided);
        let own = Arc::clone(&self.private_storage.own);
        self.private_storage.install(module_name, own);
        module_path
    }

    /// Replace dependency lookup caches with the exact selected provider interfaces.
    ///
    /// The caller supplies handles in collected-module closure order. Local declarations, imports, diagnostics and
    /// body facts are not touched; only the dependency layer under those local facts is replaced.
    pub fn install_dependency_interfaces(&mut self, interfaces: &[Arc<ModuleDependencyInterface>]) {
        let _trace = tracing::trace_span!(
            target: "incan::invocation",
            "incan_frontend::install_dependency_interface_tables",
            interfaces = interfaces.len(),
        )
        .entered();
        self.clear_dependency_interface_tables();
        self.install_compiled_dependency_base(interfaces);
        for interface in interfaces {
            self.install_dependency_interface(interface);
        }
        self.refresh_installed_dependency_reexports();
    }

    /// Clear only the dependency-owned tables replaced by an exact interface selection.
    fn clear_dependency_interface_tables(&mut self) {
        self.dependency_exports.clear();
        self.dependency_member_symbols.clear();
        self.dependency_member_type_aliases.clear();
        self.dependency_registry_definitions.clear();
        self.dependency_registry_consts.clear();
        self.dependency_const_witnesses.clear();
        self.dependency_member_keys.clear();
        self.dependency_members_by_record_key.clear();
        self.dependency_member_partial_projections.clear();
        self.dependency_direct_member_symbols.clear();
        self.dependency_direct_member_type_aliases.clear();
        self.dependency_direct_member_identities.clear();
        self.declaration_nominal_scopes.clear();
        self.retained_nominal_carriers.clear();
        self.nominal_scope_index = Default::default();
        self.declaration_callables.clear();
        self.constructor_defaults.clear();
        self.private_storage.clear_dependencies();
        self.dependency_input_contracts.clear();
        self.dependency_method_read_decorators.clear();
        self.dependency_member_reexports.clear();
        self.body_ir_dependency_pub_reexports.clear();
        self.dependency_direct_member_partial_projections.clear();
        self.dependency_derivable_modules.clear();
        self.dependency_derivable_trait_identities.clear();
        self.dependency_module_traits.clear();
        self.dependency_trait_rust_derive_paths.clear();
        self.transitive_pub_types.clear();
        self.transitive_pub_traits.clear();
        self.public_library_type_identities.clear();
        self.cached_pub_libraries.clear();
        self.registered_libraries.forget();
    }

    /// Install one sealed provider while preserving the selected closure's stable order.
    fn install_dependency_interface(&mut self, interface: &ModuleDependencyInterface) {
        let name = interface.module_name.clone();
        self.dependency_exports
            .insert(name.clone(), Arc::clone(&interface.exports));
        self.dependency_member_symbols
            .insert(name.clone(), Arc::clone(&interface.member_symbols));
        self.dependency_member_type_aliases
            .insert(name.clone(), Arc::clone(&interface.member_type_aliases));
        if let Some(definitions) = &interface.registry_definitions {
            self.dependency_registry_definitions
                .insert(name.clone(), definitions.clone());
        }
        self.dependency_registry_consts.extend(
            interface
                .registry_consts
                .iter()
                .map(|(key, value)| (key.clone(), value.clone())),
        );
        self.dependency_const_witnesses.extend(
            interface
                .const_witnesses
                .iter()
                .map(|(key, value)| (key.clone(), *value)),
        );
        for (member, key) in interface.member_keys.iter() {
            if let Some(previous) = self.dependency_member_keys.insert(member.clone(), key.clone())
                && previous != *key
            {
                self.dependency_members_by_record_key.remove(&previous);
            }
            self.dependency_members_by_record_key
                .insert(key.clone(), member.clone());
        }
        self.dependency_member_partial_projections
            .insert(name.clone(), Arc::clone(&interface.member_partial_projections));
        self.dependency_direct_member_symbols
            .insert(name.clone(), Arc::clone(&interface.direct_member_symbols));
        self.dependency_direct_member_type_aliases
            .insert(name.clone(), Arc::clone(&interface.direct_member_type_aliases));
        self.dependency_direct_member_identities
            .insert(name.clone(), Arc::clone(&interface.direct_member_identities));
        self.nominal_type_param_bounds.extend(
            interface
                .nominal_type_param_bounds
                .iter()
                .map(|(key, bounds)| (key.clone(), Arc::clone(bounds))),
        );
        self.declaration_nominal_scopes.extend(
            interface
                .declaration_nominal_scopes
                .iter()
                .map(|(key, value)| (key.clone(), Arc::clone(value))),
        );
        for (identity, key) in interface.retained_nominal_carriers.iter() {
            self.admit_nominal_carrier(identity, key);
        }
        self.declaration_callables.extend(
            interface
                .declaration_callables
                .iter()
                .map(|(key, value)| (key.clone(), value.clone())),
        );
        self.constructor_defaults.0.extend(
            interface
                .constructor_defaults
                .iter()
                .map(|(key, value)| (key.clone(), value.clone())),
        );
        self.private_storage
            .install(&name, Arc::clone(&interface.private_borrows));
        self.dependency_input_contracts.extend(
            interface
                .input_contracts
                .iter()
                .map(|(key, value)| (key.clone(), value.clone())),
        );
        if let Some(chains) = &interface.method_read_decorators {
            self.dependency_method_read_decorators
                .extend(chains.iter().map(|(method, chain)| (method.clone(), chain.clone())));
        }
        self.dependency_member_reexports
            .insert(name.clone(), Arc::clone(&interface.member_reexports));
        self.body_ir_dependency_pub_reexports
            .insert(name.clone(), Arc::clone(&interface.body_ir_pub_reexports));
        self.dependency_module_path_segments
            .insert(name.clone(), interface.module_path.clone());
        self.dependency_direct_member_partial_projections
            .insert(name, Arc::clone(&interface.direct_member_partial_projections));
        self.dependency_derivable_modules.extend(
            interface
                .derivable_modules
                .iter()
                .map(|(key, value)| (key.clone(), value.clone())),
        );
        self.dependency_derivable_trait_identities.extend(
            interface
                .derivable_trait_identities
                .iter()
                .map(|(key, value)| (key.clone(), value.clone())),
        );
        self.dependency_module_traits.extend(
            interface
                .module_traits
                .iter()
                .map(|(key, value)| (key.clone(), value.clone())),
        );
        self.dependency_trait_rust_derive_paths.extend(
            interface
                .trait_rust_derive_paths
                .iter()
                .map(|(key, value)| (key.clone(), value.clone())),
        );
        self.install_transitive_provider_facts(interface);
    }

    /// Restore the published layouts and declaration identities that the selected provider reexports.
    fn install_transitive_provider_facts(&mut self, interface: &ModuleDependencyInterface) {
        append_layouts(&mut self.transitive_pub_types, &interface.transitive_public_types);
        append_layouts(&mut self.transitive_pub_traits, &interface.transitive_public_traits);
        for (name, identity) in interface.public_library_type_identities.iter() {
            self.public_library_type_identities.install_scoped(name, identity);
        }
    }

    /// Install selected interfaces without collecting any provider declaration from source again.
    ///
    /// Dependency symbol rows are replayed in provider and declaration order because checker-wide semantic scans use
    /// the historical arena even though ordinary lookup resolves through immutable module-keyed tables.
    pub fn install_dependency_interfaces_directly(&mut self, interfaces: &[Arc<ModuleDependencyInterface>]) {
        self.install_dependency_interfaces(interfaces);
        let _trace = tracing::trace_span!(
            target: "incan::invocation",
            "incan_frontend::install_dependency_interface_symbols",
            interfaces = interfaces.len(),
        )
        .entered();
        for interface in interfaces {
            self.symbols.begin_dependency_interface_bindings();
            for (symbol, identity) in interface.symbol_rows.iter() {
                self.symbols.replay_dependency_symbol(symbol.clone(), identity.clone());
            }
            self.symbols.finish_dependency_interface_bindings();
        }
    }

    /// Capture only the tables owned by `module_name`, excluding every other provider in the checker's closure.
    fn dependency_interface_snapshot_for(
        &self,
        module_name: &str,
        retained_symbol_rows: Option<&[(Symbol, Option<CanonicalSymbolId>)]>,
        public_library_type_identities: &HashMap<String, PublicLibraryTypeIdentity>,
    ) -> ModuleDependencyInterfaceSnapshot {
        let module_path = self
            .dependency_module_path_segments
            .get(module_name)
            .cloned()
            .unwrap_or_else(|| vec![module_name.to_string()]);
        let direct_member_symbols = self
            .dependency_direct_member_symbols
            .get(module_name)
            .cloned()
            .unwrap_or_default();
        let direct_member_identities = self
            .dependency_direct_member_identities
            .get(module_name)
            .cloned()
            .unwrap_or_default();
        let (transitive_public_types, transitive_public_traits) = provider_transitive_semantics(
            &direct_member_symbols,
            &direct_member_identities,
            |value| value,
            |value| value,
        );
        let tables = vec![
            ordered_module_table("public_exports", module_name, &self.dependency_exports),
            nested_module_table("member_symbols", module_name, &self.dependency_member_symbols),
            nested_module_table("member_type_aliases", module_name, &self.dependency_member_type_aliases),
            module_table(
                "registry_definitions",
                module_name,
                &self.dependency_registry_definitions,
            ),
            filtered_map_table("registry_consts", &self.dependency_registry_consts, |identity| {
                identity_owned_by(identity, &module_path)
            }),
            nested_module_table(
                "member_partial_projections",
                module_name,
                &self.dependency_member_partial_projections,
            ),
            nested_module_table(
                "direct_member_symbols",
                module_name,
                &self.dependency_direct_member_symbols,
            ),
            nested_module_table(
                "direct_member_type_aliases",
                module_name,
                &self.dependency_direct_member_type_aliases,
            ),
            nested_module_table(
                "direct_member_identities",
                module_name,
                &self.dependency_direct_member_identities,
            ),
            filtered_shared_map_table(
                "declaration_nominal_scopes",
                &self.declaration_nominal_scopes,
                |identity| identity_owned_by(identity, &module_path),
            ),
            filtered_map_table(
                "retained_nominal_carriers",
                &self.retained_nominal_carriers,
                |identity| identity_owned_by(identity, &module_path),
            ),
            filtered_map_table("declaration_callables", &self.declaration_callables, |identity| {
                identity_owned_by(identity, &module_path)
            }),
            filtered_map_table("constructor_defaults", &self.constructor_defaults.0, |identity| {
                identity_owned_by(identity, &module_path)
            }),
            filtered_shared_map_table("private_borrows", &self.private_storage.dependencies, |module| {
                module == module_name
            }),
            filtered_map_table("input_contracts", &self.dependency_input_contracts, |identity| {
                provider_input_contract(identity, &module_path)
            }),
            nested_module_table("member_reexports", module_name, &self.dependency_member_reexports),
            nested_module_table(
                "body_ir_pub_reexports",
                module_name,
                &self.body_ir_dependency_pub_reexports,
            ),
            module_table("module_paths", module_name, &self.dependency_module_path_segments),
            nested_module_table(
                "direct_member_partial_projections",
                module_name,
                &self.dependency_direct_member_partial_projections,
            ),
            prefixed_map_table("derivable_modules", &module_path, &self.dependency_derivable_modules),
            prefixed_map_table(
                "derivable_trait_identities",
                &module_path,
                &self.dependency_derivable_trait_identities,
            ),
            prefixed_map_table("module_traits", &module_path, &self.dependency_module_traits),
            prefixed_map_table(
                "trait_rust_derive_paths",
                &module_path,
                &self.dependency_trait_rust_derive_paths,
            ),
            map_table("transitive_public_types", &transitive_public_types),
            map_table("transitive_public_traits", &transitive_public_traits),
            map_table("public_library_type_identities", public_library_type_identities),
            DependencyInterfaceTableSnapshot {
                name: "symbol_rows",
                entries: retained_symbol_rows
                    .into_iter()
                    .flat_map(|rows| rows.iter())
                    .enumerate()
                    .map(|(index, (symbol, identity))| stable_encode(&(index, symbol, identity)))
                    .collect(),
            },
        ];
        ModuleDependencyInterfaceSnapshot {
            version: MODULE_DEPENDENCY_INTERFACE_SNAPSHOT_VERSION,
            tables,
        }
    }
}

/// Whether a canonical declaration belongs to the exact source module being sealed.
fn identity_owned_by(identity: &CanonicalSymbolId, module_path: &[String]) -> bool {
    match &identity.origin {
        SymbolOrigin::Module(path) => path == module_path,
        SymbolOrigin::Package { module_path: path, .. } => path == module_path,
        SymbolOrigin::Builtin | SymbolOrigin::RustCrate(_) => false,
    }
}

/// Whether an ownership contract belongs to a function or method the exact provider path declares.
fn provider_input_contract(identity: &CanonicalSymbolId, module_path: &[String]) -> bool {
    matches!(
        identity.kind,
        SemanticSourceTargetKind::Function | SemanticSourceTargetKind::Method
    ) && identity_owned_by(identity, module_path)
}

/// A cached per-module dependency entry, or the empty entry for a module the cache has not seen.
fn cached_entry<T: Clone + Default>(entry: Option<&T>) -> T {
    entry.cloned().unwrap_or_default()
}

/// Render one module's value from a module-keyed map.
fn module_table<V: Serialize>(
    name: &'static str,
    module_name: &str,
    values: &impl ModuleEntry<V>,
) -> DependencyInterfaceTableSnapshot {
    let entries = values
        .module_entry(module_name)
        .map(|value| vec![stable_encode(&(module_name, value))])
        .unwrap_or_default();
    DependencyInterfaceTableSnapshot { name, entries }
}

/// Render one module's inner member map in deterministic order.
fn nested_module_table<V: Serialize>(
    name: &'static str,
    module_name: &str,
    values: &impl ModuleEntry<Arc<HashMap<String, V>>>,
) -> DependencyInterfaceTableSnapshot {
    let mut entries = values
        .module_entry(module_name)
        .into_iter()
        .flat_map(|members| members.iter())
        .map(|(member, value)| stable_encode(&(member, value)))
        .collect::<Vec<_>>();
    entries.sort();
    DependencyInterfaceTableSnapshot { name, entries }
}

/// Render one module's immutable ordered projection.
fn ordered_module_table<V: Serialize>(
    name: &'static str,
    module_name: &str,
    values: &HashMap<String, Arc<[V]>>,
) -> DependencyInterfaceTableSnapshot {
    let entries = values
        .get(module_name)
        .into_iter()
        .flat_map(|members| members.iter().enumerate())
        .map(|(index, value)| stable_encode(&(index, value)))
        .collect();
    DependencyInterfaceTableSnapshot { name, entries }
}

/// Render entries selected by provider-owned canonical identity.
fn filtered_map_table<K: Serialize, V: Serialize>(
    name: &'static str,
    values: &impl MapEntries<K, V>,
    include: impl Fn(&K) -> bool,
) -> DependencyInterfaceTableSnapshot {
    let mut entries = values
        .entries()
        .filter(|(key, _)| include(key))
        .map(|(key, value)| stable_encode(&(key, value)))
        .collect::<Vec<_>>();
    entries.sort();
    DependencyInterfaceTableSnapshot { name, entries }
}

/// Encode selected map values through their shared inner value rather than pointer identity.
fn filtered_shared_map_table<K: Serialize, V: Serialize>(
    name: &'static str,
    values: &impl MapEntries<K, Arc<V>>,
    include: impl Fn(&K) -> bool,
) -> DependencyInterfaceTableSnapshot {
    let mut entries = values
        .entries()
        .filter(|(key, _)| include(key))
        .map(|(key, value)| stable_encode(&(key, value.as_ref())))
        .collect::<Vec<_>>();
    entries.sort();
    DependencyInterfaceTableSnapshot { name, entries }
}

/// Encode a complete map through each shared value's structural contents rather than pointer identity.
fn shared_map_table<K: Serialize, V: Serialize>(
    name: &'static str,
    values: &impl MapEntries<K, Arc<V>>,
) -> DependencyInterfaceTableSnapshot {
    let mut entries = values
        .entries()
        .map(|(key, value)| stable_encode(&(key, value.as_ref())))
        .collect::<Vec<_>>();
    entries.sort();
    DependencyInterfaceTableSnapshot { name, entries }
}

/// Render module-qualified metadata whose stable key starts with the provider's canonical source path.
fn prefixed_map_table<V: Serialize>(
    name: &'static str,
    module_path: &[String],
    values: &HashMap<String, V>,
) -> DependencyInterfaceTableSnapshot {
    let prefix = format!("{}.", module_path.join("."));
    let exact = module_path.join(".");
    let mut entries = values
        .iter()
        .filter(|(key, _)| *key == &exact || key.starts_with(&prefix))
        .map(|(key, value)| stable_encode(&(key, value)))
        .collect::<Vec<_>>();
    entries.sort();
    DependencyInterfaceTableSnapshot { name, entries }
}

/// Render a map into key-sorted records without relying on its randomized iteration order.
fn map_table<K: Serialize, V: Serialize>(
    name: &'static str,
    values: &impl MapEntries<K, V>,
) -> DependencyInterfaceTableSnapshot {
    let mut entries = values
        .entries()
        .map(|(key, value)| stable_encode(&(key, value)))
        .collect::<Vec<_>>();
    entries.sort();
    DependencyInterfaceTableSnapshot { name, entries }
}

/// Render a module-keyed map whose inner maps also need deterministic ordering.
fn nested_table<V: Serialize>(
    name: &'static str,
    values: &impl MapEntries<String, Arc<HashMap<String, V>>>,
) -> DependencyInterfaceTableSnapshot {
    let mut entries = values
        .entries()
        .flat_map(|(module, members)| {
            members
                .iter()
                .map(move |(member, value)| stable_encode(&(module, member, value)))
        })
        .collect::<Vec<_>>();
    entries.sort();
    DependencyInterfaceTableSnapshot { name, entries }
}

/// Render module-keyed immutable slices while preserving each projection's declared order.
fn ordered_nested_table<V: Serialize>(
    name: &'static str,
    values: &HashMap<String, Arc<[V]>>,
) -> DependencyInterfaceTableSnapshot {
    let mut entries = values
        .iter()
        .flat_map(|(module, members)| {
            members
                .iter()
                .enumerate()
                .map(move |(index, value)| stable_encode(&(module, index, value)))
        })
        .collect::<Vec<_>>();
    entries.sort();
    DependencyInterfaceTableSnapshot { name, entries }
}

/// Common read-only entry view for hash and ordered maps used by interface state.
trait MapEntries<K, V> {
    /// Borrow every key/value pair without imposing iteration order.
    fn entries<'a>(&'a self) -> impl Iterator<Item = (&'a K, &'a V)>
    where
        K: 'a,
        V: 'a;
}

/// A point lookup shared by local maps and layered module inventories.
trait ModuleEntry<V> {
    /// Borrow the selected module's value without scanning the inventory.
    fn module_entry(&self, name: &str) -> Option<&V>;
}

impl<V> ModuleEntry<V> for HashMap<String, V> {
    /// Read the ordinary module map.
    fn module_entry(&self, name: &str) -> Option<&V> {
        self.get(name)
    }
}

impl<V> ModuleEntry<V> for crate::nominal_inventory::NominalInventory<V> {
    /// Read the visible module binding from its local or shared dependency layer.
    fn module_entry(&self, name: &str) -> Option<&V> {
        self.get(name)
    }
}

impl<K, V> MapEntries<K, V> for HashMap<K, V> {
    /// Iterates the hash map itself, in its arbitrary order.
    fn entries<'a>(&'a self) -> impl Iterator<Item = (&'a K, &'a V)>
    where
        K: 'a,
        V: 'a,
    {
        self.iter()
    }
}

impl<K, V> MapEntries<K, V> for std::collections::BTreeMap<K, V> {
    /// Iterates the ordered map itself, in ascending key order.
    fn entries<'a>(&'a self) -> impl Iterator<Item = (&'a K, &'a V)>
    where
        K: 'a,
        V: 'a,
    {
        self.iter()
    }
}

impl<V> MapEntries<String, V> for crate::nominal_inventory::NominalInventory<V> {
    /// Iterate visible local and shared dependency values without materializing a merged map.
    fn entries<'a>(&'a self) -> impl Iterator<Item = (&'a String, &'a V)>
    where
        V: 'a,
    {
        self.iter()
    }
}
