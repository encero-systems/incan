//! The Loaf a library unit publishes (DD-0007): its library manifest, its executable representation and its native
//! closure, written beside the unit's rlib in the profile's artifact directory.
//!
//! The library unit's own checking pass supplies every fact. [`PublicationFacts`] reads each module's checker while
//! [`crate::session::CompilationSession::analyze_unit`] visits it; nothing here checks again.

mod exports;
mod staged;
pub(crate) mod vocab;

use incan_loaf_names::artifact_stem;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::Arc;

use sha2::{Digest, Sha256};

use crate::error::{CliError, CliResult};
use crate::session::CompilationAnalysis;
use crate::unit::UnitDescription;

use exports::{LibraryReexportResolver, module_key};
use incan_frontend::api_metadata::{
    CHECKED_API_METADATA_SCHEMA_VERSION, CheckedApiMetadata, CheckedApiMetadataPackage, CheckedApiPackageIdentity,
    collect_checked_api_alias_metadata, collect_checked_api_metadata, materialize_api_alias_projections,
    materialize_checked_api_public_namespaces, present_checked_api_type_names, validate_checked_api_docstrings,
};
use incan_frontend::ast::{Declaration, ImportKind, Visibility};
use incan_frontend::contract_metadata::{CanonicalModelBundle, ContractMetadataPackage};
use incan_frontend::diagnostics;
use incan_frontend::library_exports::{
    CheckedNamedExport, CheckedTypeOriginPool, collect_checked_made_private_types,
    collect_checked_public_exports_with_origin_pool,
};
use incan_frontend::library_manifest::fact_set::FACT_SET_EXTENSION;
use incan_frontend::library_manifest::install_record::LoafInstallRecord;
use incan_frontend::library_manifest::public_identities::public_executable_identities;
use incan_frontend::library_manifest::{
    CanonicalIdentityExport, ExecutableRepresentationExport, LibraryManifest, LibraryRustAbi, MadePrivateTypeExport,
    NativeUnionExport, NativeUnionOwnerExport, PackageInternalExports, ProviderOperationMetadata, TypeRef,
};
use incan_frontend::loaf_index::{LoafNativeClosure, NativeAnchors};
use incan_frontend::parsed_module::ParsedModule;
use incan_frontend::registry_metadata::{
    CHECKED_REGISTRY_METADATA_SCHEMA_VERSION, CheckedRegistryMetadataModule, CheckedRegistryMetadataPackage,
    CheckedRegistryPackageIdentity, LIBRARY_REGISTRY_ENTRY_MODULE, collect_checked_registry_metadata,
    materialize_registry_reexport_projections,
};
use incan_frontend::rust_abi_cache::NativeDeclaration;
use incan_frontend::typechecker::{TypeCheckInfo, TypeChecker};
use incan_lang::interop::{RustItemKind, RustItemMetadata};
use incan_semantics_core::authority::CapabilityGrantDeclaration;
use incan_semantics_core::body_ir::BodyIrModule;
use incan_semantics_core::body_ir::NativeUnionDeclaration;
use incan_semantics_core::executable_representation::{
    EXECUTABLE_REPRESENTATION_VERSION, ExecutableDeclaration, PreparedSurface, PublicationSource, SurfaceFragments,
    SurfaceReader, prepare_surface_fragments,
};
use incan_semantics_core::{CanonicalSymbolId, IncanType, SemanticSourceTargetKind};
pub use staged::{LoafPublicationStage, StagedLoafPublication};

/// Encoded Loaf artifacts, ready for immediate writing or private staging before native compilation.
pub struct PreparedLoafPublication {
    name: String,
    surface: Vec<u8>,
    checked_bodies: Vec<u8>,
    graph: Option<Vec<u8>>,
    closure: Vec<u8>,
    /// The semantic facts consumers that only compile against this library are keyed on (RFC 179), bound to the
    /// manifest bytes by their digest.
    facts: Vec<u8>,
    fact_set: Vec<u8>,
    manifest: Vec<u8>,
    /// The standard host catalog available to native Rust harnesses that cannot publish Incan declarations.
    host_catalog: Option<Vec<u8>>,
}

impl PreparedLoafPublication {
    /// Publish the prepared artifact set beside a successfully compiled rlib, with the manifest written last.
    pub fn write(self, dir: &Path) -> CliResult<()> {
        for (name, contents) in self.members() {
            let path = dir.join(name);
            match contents {
                Some(bytes) => write_member(&path, &bytes)?,
                None => withdraw_member(&path)?,
            }
        }
        Ok(())
    }

    /// Move each encoded member in publication order. An absent optional member withdraws its older view, and
    /// the manifest closes the set as its completeness marker.
    fn members(self) -> [(String, Option<Vec<u8>>); 8] {
        let stem = artifact_stem(&self.name);
        let checked = incan_frontend::loaf_index::CHECKED_BODY_ARCHIVE_EXTENSION;
        [
            (format!("{stem}.incnbody"), Some(self.surface)),
            (
                format!("{stem}.{checked}"),
                (!self.checked_bodies.is_empty()).then_some(self.checked_bodies),
            ),
            (format!("{stem}.incngraph"), self.graph),
            (format!("{stem}.native.json"), Some(self.closure)),
            (format!("{stem}.{FACT_SET_EXTENSION}"), Some(self.fact_set)),
            (format!("{stem}.incnfacts"), Some(self.facts)),
            (
                format!("{stem}{}", incan_semantics_core::authority::AUTHORITY_CATALOG_SUFFIX),
                self.host_catalog,
            ),
            (format!("{stem}.incnlib"), Some(self.manifest)),
        ]
    }
}

/// Write one encoded artifact at the chosen private or final path.
fn write_member(path: &Path, bytes: &[u8]) -> CliResult<()> {
    fs::write(path, bytes).map_err(|error| CliError::failure(format!("cannot write {}: {error}", path.display())))
}

/// Remove an optional artifact that this completed publication no longer supplies.
fn withdraw_member(path: &Path) -> CliResult<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(CliError::failure(format!(
            "cannot withdraw {}: {error}",
            path.display()
        ))),
    }
}

/// What a library unit's checking pass collects for its publication, one module at a time.
pub struct PublicationFacts {
    /// The package identity every declaration of the unit carries.
    package: String,
    /// Checked public exports by source module, in checking order.
    exports_by_source_module: Vec<(Vec<String>, Vec<CheckedNamedExport>)>,
    /// One immutable payload for each accepted name and provider/declaration value across this publication.
    type_origins: CheckedTypeOriginPool,
    /// Migration refusals for private nominal types, across every checked source module.
    made_private_types: Vec<MadePrivateTypeExport>,
    /// Checked API metadata, one per module.
    api_modules: Vec<CheckedApiMetadata>,
    /// The `pub from … import` aliases each module declares, under its registry module path.
    alias_modules: Vec<CheckedApiMetadata>,
    /// Checked registries and entries, one per module.
    registry_modules: Vec<CheckedRegistryMetadataModule>,
    /// Checked provider operations, projected to the compiled package identity domain.
    provider_operations: BTreeMap<CanonicalSymbolId, ProviderOperationMetadata>,
    /// Public capability declarations in the same resolved package domain as operation requirements.
    capability_declarations: BTreeMap<CanonicalSymbolId, CapabilityGrantDeclaration>,
    /// Whether the manifest describes the source package for inspection rather than publication: it keeps the
    /// unit's non-public registries and names the entry module's registries by its source file (`lib` for `lib.incn`,
    /// `main` for `main.incn`), as RFC 113's source-package inspection does.
    inspection: bool,
    /// Source metadata renders understandable type names after deriving checked identities.
    readable_api: bool,
    /// First inspected fact per exact canonical query path, shared across module visits until ABI publication.
    rust_items: BTreeMap<String, Arc<RustItemMetadata>>,
    rust_declarations: BTreeMap<String, NativeDeclaration>,
    /// The unit-wide extraction is shared by all checked modules and contributes its storage records once.
    retained_thread_safety: bool,
    /// Storage owners already visited through the library's Rust re-exports.
    reexported_storage_owners: BTreeSet<String>,
}

impl PublicationFacts {
    /// Facts for the library unit of `package`.
    pub fn new(package: &str) -> Self {
        Self {
            package: package.to_string(),
            exports_by_source_module: Vec::new(),
            type_origins: CheckedTypeOriginPool::default(),
            made_private_types: Vec::new(),
            api_modules: Vec::new(),
            alias_modules: Vec::new(),
            registry_modules: Vec::new(),
            provider_operations: BTreeMap::new(),
            capability_declarations: BTreeMap::new(),
            rust_items: BTreeMap::new(),
            rust_declarations: BTreeMap::new(),
            retained_thread_safety: false,
            reexported_storage_owners: BTreeSet::new(),
            inspection: false,
            readable_api: false,
        }
    }

    /// Describe the source package for inspection instead of publication (see the `inspection` field).
    pub fn for_inspection(mut self, inspection: bool) -> Self {
        self.inspection = inspection;
        self
    }

    /// Select the authored entry when source metadata includes its public API.
    pub fn selected_vocabulary_source(unit: &UnitDescription) -> CliResult<Option<std::path::PathBuf>> {
        vocab::selected_vocabulary_source(unit)
    }

    /// Present checked type names for documentation without changing the saved declaration identities.
    pub fn for_checked_metadata(mut self) -> Self {
        self.readable_api = true;
        self
    }

    /// Collect one checked module's public exports, API metadata and registries.
    ///
    /// A registry declared in the unit's entry module is published under the module path `lib`, or under its source
    /// file's name for an inspection; a migration tombstone from that same module is published at the package root
    /// because that is where consumers import its former name.
    pub fn visit(&mut self, module: &ParsedModule, checker: &TypeChecker, entry: bool) {
        self.collect_native_rust_items(module, checker);
        self.collect_provider_operations(checker.type_info());
        self.collect_capability_declarations(checker.type_info());
        let exports = collect_checked_public_exports_with_origin_pool(&module.ast, checker, &mut self.type_origins);
        let published_module_path = if entry {
            Vec::new()
        } else {
            module.path_segments.clone()
        };
        self.made_private_types
            .extend(collect_checked_made_private_types(&module.ast, &published_module_path));
        let registry_path = match (entry, self.inspection) {
            (false, _) => module.path_segments.clone(),
            (true, false) => vec![LIBRARY_REGISTRY_ENTRY_MODULE.to_string()],
            (true, true) => module
                .file_path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .map(|stem| vec![stem.to_string()])
                .unwrap_or_else(|| module.path_segments.clone()),
        };
        self.api_modules.push(collect_checked_api_metadata(
            &module.ast,
            checker,
            module.path_segments.clone(),
        ));
        self.alias_modules
            .push(collect_checked_api_alias_metadata(&module.ast, registry_path.clone()));
        self.registry_modules.push(collect_checked_registry_metadata(
            checker.type_info(),
            registry_path,
            &self.package,
        ));
        self.exports_by_source_module
            .push((module.path_segments.clone(), exports));
    }

    /// Publish grant scope from checked declarations; the provider's source spelling does not select grant authority.
    fn collect_capability_declarations(&mut self, info: &TypeCheckInfo) {
        for checked in info
            .declarations
            .capabilities
            .values()
            .filter(|checked| checked.is_public)
        {
            if let Some(identity) = CanonicalIdentityExport::from_canonical(&self.package, &checked.capability)
                .and_then(|identity| identity.hydrate())
            {
                self.capability_declarations
                    .entry(identity.clone())
                    .or_insert_with(|| checked.grant_declaration(identity));
            }
        }
    }

    /// Collect checked authority requirements in the same identity domain as the manifest's public API.
    fn collect_provider_operations(&mut self, info: &TypeCheckInfo) {
        for checked in info.declarations.provider_operations.values() {
            let Some(operation) = CanonicalIdentityExport::from_canonical(&self.package, &checked.operation)
                .and_then(|identity| identity.hydrate())
            else {
                continue;
            };
            let Some(required_capability) =
                CanonicalIdentityExport::from_canonical(&self.package, &checked.required_capability)
                    .and_then(|identity| identity.hydrate())
            else {
                continue;
            };
            self.provider_operations
                .entry(operation.clone())
                .or_insert_with(|| ProviderOperationMetadata {
                    operation,
                    required_capability,
                    runtime_requirements: checked.runtime_requirements.clone(),
                });
        }
    }

    /// Retain each exact queried native surface once across checked modules, sharing its inspected metadata until the
    /// Loaf publishes its owned ABI payload. The first record for a canonical path wins, matching
    /// `LibraryRustAbi::from_items`; retaining ABI facts does not grant a source-visible import binding.
    /// Retain the bounded extraction's structural records even if this Loaf did not ask a thread-safety question.
    /// The consumer can then prove the property for a published carrier and its private parts. Private ordinary
    /// trait snapshots are excluded because the consumer can add implementations and associated definitions.
    fn collect_native_rust_items(&mut self, module: &ParsedModule, checker: &TypeChecker) {
        let mut paths = checker.observed_rust_metadata_queries();
        if !self.retained_thread_safety {
            paths.extend(checker.loaves.extracted_thread_safety_paths().map(str::to_owned));
            self.retained_thread_safety = true;
        }
        let mut public_paths = BTreeSet::new();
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
                    public_paths.insert(canonical.clone());
                }
                paths.insert(canonical);
            }
        }
        paths.extend(checker.loaves.reexported_thread_safety_paths(
            public_paths.iter().map(String::as_str),
            &mut self.reexported_storage_owners,
        ));
        for path in paths {
            // The installed toolchain already supplies these complete ABI caches; copying them into every Loaf
            // inflates manifests without adding a dependency-owned fact.
            if !public_paths.contains(&path)
                && (!path.contains("::") || matches!(path.split("::").next(), Some("std" | "core" | "alloc")))
            {
                continue;
            }
            if let Some(metadata) = checker.rust_item_metadata_for_path(&path) {
                // A private trait snapshot describes the producer's native closure, not implementations a later
                // consumer adds. Let that consumer inspect its own closure instead of shadowing it with this snapshot.
                if !public_paths.contains(&path) && matches!(&metadata.kind, RustItemKind::Trait(_)) {
                    continue;
                }
                self.rust_items
                    .entry(metadata.canonical_path.clone())
                    .or_insert(metadata);
                if let Some(declaration) = checker.loaves.rust_abi_origin(&path) {
                    self.rust_declarations
                        .entry(path)
                        .or_insert_with(|| Arc::unwrap_or_clone(declaration));
                }
            }
        }
    }

    /// Build the Loaf's library manifest: the entry module's public names, its checked API and identity graph, its
    /// public registries, prepared vocabulary and publishable contract models. `modules` are the unit's checked
    /// modules, for diagnostics. Their analysis identifies the declarations named by checked API type carriers.
    pub fn library_manifest(
        mut self,
        modules: &[ParsedModule],
        entry: &ParsedModule,
        unit: &UnitDescription,
        analysis: &CompilationAnalysis,
        model_bundles: &[CanonicalModelBundle],
    ) -> CliResult<LibraryManifest> {
        materialize_api_alias_projections(&mut self.api_modules);
        // A project's shared library is checked as its program is: it publishes no API, so its docstrings are free.
        let documented = if unit.program_checks {
            &self.api_modules[..0]
        } else {
            &self.api_modules[..]
        };
        let docstring_errors = rendered_docstring_errors(documented, modules, analysis)?;
        if !docstring_errors.is_empty() {
            return Err(CliError::failure(docstring_errors.trim_end()));
        }

        let mut manifest = self.entry_exports(entry, unit, analysis)?;
        self.made_private_types.sort_by(|left, right| {
            left.module_path
                .cmp(&right.module_path)
                .then_with(|| left.name.cmp(&right.name))
        });
        manifest.made_private_types = std::mem::take(&mut self.made_private_types);
        manifest.vocab = vocab::prepared_registration(unit)?;
        manifest.rust_abi = LibraryRustAbi::from_items(
            std::mem::take(&mut self.rust_items)
                .into_values()
                .map(Arc::unwrap_or_clone)
                .collect(),
        );
        if let Some(abi) = &mut manifest.rust_abi {
            abi.declarations = std::mem::take(&mut self.rust_declarations);
        }
        // A project's shared library publishes its package-internal section; no other Loaf does (DD-0007). It lists
        // the defaults its public family leaves required, which the units of its own package may omit.
        if unit.program_checks {
            let mut section = PackageInternalExports::new();
            for (module_path, exports) in &self.exports_by_source_module {
                section = section.with_source_defaults(&self.package, exports);
                if let Some(module) = modules.iter().find(|module| &module.path_segments == module_path) {
                    section = section.with_member_partials(&self.package, &module.ast, exports);
                }
            }
            manifest.package_internal = Some(section);
        }
        retain_feature_requirements(&mut manifest, modules, unit);
        manifest.contract_metadata.models = ContractMetadataPackage::new(
            model_bundles
                .iter()
                .filter(|bundle| bundle.publishable)
                .cloned()
                .collect(),
        );

        self.publish_checked_api(&mut manifest, unit, analysis)?;

        // ---- Public registries ----
        materialize_registry_reexport_projections(&mut self.registry_modules, &self.alias_modules);
        let inspection = self.inspection;
        for module in &mut self.registry_modules {
            if !inspection {
                module.registries.retain(|registry| registry.public);
                module.entries.retain(|entry| entry.registry_public);
            }
        }
        self.registry_modules
            .retain(|module| !module.registries.is_empty() || !module.entries.is_empty());
        manifest.contract_metadata.registry = Some(CheckedRegistryMetadataPackage {
            schema_version: CHECKED_REGISTRY_METADATA_SCHEMA_VERSION,
            package: Some(CheckedRegistryPackageIdentity {
                name: self.package.clone(),
                version: Some(unit.version.clone()),
            }),
            modules: self.registry_modules,
        });
        Ok(manifest)
    }

    /// Resolve the entry's public names before publishing the contracts of those declarations.
    fn entry_exports(
        &self,
        entry: &ParsedModule,
        unit: &UnitDescription,
        analysis: &CompilationAnalysis,
    ) -> CliResult<LibraryManifest> {
        let selected = LibraryReexportResolver::new(&self.exports_by_source_module)
            .resolve(entry)
            .map_err(|errors| {
                let rendered = errors
                    .iter()
                    .map(|error| {
                        diagnostics::format_error(entry.file_path.to_string_lossy().as_ref(), &entry.source, error)
                    })
                    .collect::<String>();
                CliError::failure(rendered.trim_end())
            })?;
        let mut manifest = LibraryManifest::from_checked_exports(&self.package, &unit.version, &selected);
        drop(selected);
        manifest.contract_metadata.record_package = unit.record_package_identity();
        let stored_callables = &analysis.stored_callable_contracts;
        for model in &mut manifest.exports.models {
            stored_callables.publish_fields(&mut model.fields);
        }
        for class in &mut manifest.exports.classes {
            stored_callables.publish_fields(&mut class.fields);
        }
        let methods = manifest
            .exports
            .models
            .iter_mut()
            .flat_map(|owner| &mut owner.methods)
            .chain(manifest.exports.classes.iter_mut().flat_map(|owner| &mut owner.methods))
            .chain(manifest.exports.enums.iter_mut().flat_map(|owner| &mut owner.methods))
            .chain(manifest.exports.traits.iter_mut().flat_map(|owner| &mut owner.methods))
            .chain(
                manifest
                    .exports
                    .newtypes
                    .iter_mut()
                    .flat_map(|owner| &mut owner.methods),
            );
        for method in methods {
            stored_callables.publish_member_return(method.canonical.as_ref(), &mut method.return_type);
        }
        for function in &mut manifest.exports.functions {
            if let Some(owner) = manifest
                .contract_metadata
                .identity_graph
                .canonical_for_public_name(&function.name)
            {
                stored_callables.publish_return(&owner, &mut function.return_type);
            }
        }
        Ok(manifest)
    }

    /// Publish the checked API and attach only the provider operations and witnesses the API exposes.
    fn publish_checked_api(
        &mut self,
        manifest: &mut LibraryManifest,
        unit: &UnitDescription,
        analysis: &CompilationAnalysis,
    ) -> CliResult<()> {
        let stored_callables = &analysis.stored_callable_contracts;
        let mut api = CheckedApiMetadataPackage {
            schema_version: CHECKED_API_METADATA_SCHEMA_VERSION,
            package: Some(CheckedApiPackageIdentity {
                name: self.package.clone(),
                version: Some(unit.version.clone()),
            }),
            modules: std::mem::take(&mut self.api_modules),
            public_namespaces: Vec::new(),
        };
        materialize_checked_api_public_namespaces(&mut api)
            .map_err(|error| CliError::failure(format!("failed to publish checked module namespaces: {error}")))?;
        manifest
            .contract_metadata
            .identity_graph
            .extend_checked_api_exports(&self.package, &api, &self.exports_by_source_module)
            .map_err(|error| CliError::failure(format!("failed to publish checked module identities: {error}")))?;
        let provider_operations = &mut manifest.contract_metadata.provider.operation_descriptors;
        for export in &manifest.contract_metadata.identity_graph.exports {
            if self.provider_operations.is_empty() {
                break;
            }
            if let Some(identity) = export.canonical.as_ref().and_then(CanonicalIdentityExport::hydrate)
                && let Some(descriptor) = self.provider_operations.remove(&identity)
            {
                provider_operations.push(descriptor);
            }
        }
        provider_operations.sort_unstable_by(|left, right| left.operation.cmp(&right.operation));
        manifest.contract_metadata.provider.capability_declarations = std::mem::take(&mut self.capability_declarations)
            .into_values()
            .collect();
        if self.inspection && self.readable_api {
            for module in &mut api.modules {
                let checked = checked_api_module(analysis, &module.module_path)?;
                present_checked_api_type_names(module, checked);
            }
        }
        for module in &mut api.modules {
            for declaration in &mut module.declarations {
                let methods = match declaration {
                    incan_frontend::api_metadata::ApiDeclaration::Function(function) => {
                        stored_callables.publish_api_return(&module.module_path, function);
                        continue;
                    }
                    incan_frontend::api_metadata::ApiDeclaration::Model(model) => {
                        stored_callables.publish_fields(&mut model.fields);
                        &mut model.methods
                    }
                    incan_frontend::api_metadata::ApiDeclaration::Class(class) => {
                        stored_callables.publish_fields(&mut class.fields);
                        &mut class.methods
                    }
                    incan_frontend::api_metadata::ApiDeclaration::Enum(owner) => &mut owner.methods,
                    incan_frontend::api_metadata::ApiDeclaration::Trait(owner) => &mut owner.methods,
                    incan_frontend::api_metadata::ApiDeclaration::Newtype(owner) => &mut owner.methods,
                    _ => continue,
                };
                for method in methods {
                    stored_callables.publish_member_return(method.canonical.as_ref(), &mut method.return_type);
                }
            }
        }
        manifest.contract_metadata.api = Some(api);
        let exposed = public_executable_identities(manifest);
        manifest.contract_metadata.stored_callable_witnesses = stored_callables.published_witnesses(&self.package);
        manifest.contract_metadata.stored_callable_witnesses.retain(|witness| {
            witness
                .slot
                .hydrate()
                .is_some_and(|identity| exposed.contains(&identity))
        });
        Ok(())
    }
}

/// Retain the selected feature projection and source-gated export requirements for consumer diagnostics. Inactive
/// names supply remedies only; they remain absent from the checked public exports and executable publication.
fn retain_feature_requirements(manifest: &mut LibraryManifest, modules: &[ParsedModule], unit: &UnitDescription) {
    let provider = &mut manifest.contract_metadata.provider;
    provider.active_features = unit.active_features.clone();
    provider.public_features = unit
        .declared_features
        .iter()
        .map(|name| (name.clone(), Default::default()))
        .collect();
    provider.fact_requirements = modules
        .iter()
        .flat_map(|module| module.gated_exports.iter().cloned())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
}

/// Select the executable declarations and native storage bindings from the producing Loaf's own checked Body IR.
pub fn prepare_executable_surface(
    manifest: &LibraryManifest,
    bodies: &[BodyIrModule],
    native_storage: bool,
) -> CliResult<PreparedSurface> {
    let surface = prepare_executable_fragments(manifest, bodies, native_storage)?;
    let mut archive = Vec::new();
    let mut encoded = surface.encode(
        manifest,
        native_storage,
        |_| None,
        &BTreeMap::new(),
        bodies,
        &mut archive,
    )?;
    encoded.checked_bodies = archive;
    Ok(encoded)
}

/// Checked Loaf fragments and the exact public identities used to select them.
pub struct LoafSurfaceFragments {
    public: BTreeSet<CanonicalSymbolId>,
    /// Checked declarations that remain owned by the producer until its plan is ready.
    pub fragments: SurfaceFragments,
}

impl LoafSurfaceFragments {
    /// Encode checked fragments with their emitted items, and stream the checked bodies that `bodies` holds to the
    /// caller's archive sink.
    pub fn encode<'native>(
        self,
        manifest: &LibraryManifest,
        native_storage: bool,
        native_export: impl Fn(&CanonicalSymbolId) -> Option<&'native str>,
        sources: &BTreeMap<&str, PublicationSource<'_>>,
        bodies: &[BodyIrModule],
        checked_archive: &mut dyn std::io::Write,
    ) -> CliResult<PreparedSurface> {
        let linked_layout = |fragment: &mut ExecutableDeclaration| {
            if let ExecutableDeclaration::CompiledCallableFrame {
                frame, native_symbol, ..
            } = fragment
            {
                *native_symbol = frame.canonical.as_ref().and_then(&native_export).map(str::to_owned);
                return None;
            }
            if let Some(model) = fragment.nominal_mut()
                && model.canonical.kind == SemanticSourceTargetKind::Newtype
                && !model.type_parameters.is_empty()
                && native_export(&model.canonical).is_some()
                && let Some(path) = incan_semantics_core::body_ir::loaf_item_path(&model.canonical)
            {
                model.native_item = path;
            }
            incan_frontend::body_ir::publish_linked_layout(fragment)
        };
        let surface = self
            .fragments
            .encode_to(
                &manifest.name,
                &manifest.version,
                &self.public,
                native_storage.then_some(&linked_layout),
                sources,
                native_storage.then_some(bodies),
                checked_archive,
            )
            .map_err(|error| {
                CliError::failure(format!(
                    "failed to encode the executable representation of {}: {error}",
                    manifest.name
                ))
            })?;
        if tracing::enabled!(target: "incan::invocation", tracing::Level::DEBUG) {
            let reader = SurfaceReader::open(&surface.bytes).map_err(|error| CliError::failure(error.to_string()))?;
            tracing::debug!(target: "incan::invocation", package = %manifest.name, coverage = ?reader.index().declarations, "published governed coverage");
        }
        Ok(surface)
    }
}

/// Select the checked fragments and native static bindings before the Loaf's plan is built.
/// Dependency modules contribute receiver frames selected by checked class edges. Publication still limits its
/// declaration inventory to the package that owns the manifest.
pub fn prepare_executable_fragments(
    manifest: &LibraryManifest,
    bodies: &[BodyIrModule],
    native_storage: bool,
) -> CliResult<LoafSurfaceFragments> {
    // A Body IR gap refuses publication of that executable body. A compiled export can independently publish its
    // declaration frame, because consumers call its rlib item rather than instantiate its implementation.
    let public = public_executable_identities(manifest);
    let unrepresentable = bodies
        .iter()
        .flat_map(|module| module.bodies.iter())
        .filter(|body| body.first_representation_gap().is_some())
        .filter_map(|body| body.canonical.clone())
        .collect::<BTreeSet<_>>();
    let fragments = prepare_surface_fragments(bodies, &manifest.name, &public, &unrepresentable, native_storage)
        .map_err(|error| {
            CliError::failure(format!(
                "failed to produce the executable representation of {}: {error}",
                manifest.name
            ))
        })?;
    Ok(LoafSurfaceFragments { public, fragments })
}

/// Report each unavailable public declaration once, using the same audit that selected the published surface.
pub fn report_uncovered_declarations(
    manifest: &LibraryManifest,
    surface: &PreparedSurface,
    sources: &BTreeMap<&str, PublicationSource<'_>>,
) {
    use incan_frontend::{ast::Span, diagnostics::CompileError};
    use incan_semantics_core::{SemanticSourceTargetKind, canonical_module_identity};

    for refusal in &surface.uncovered {
        let Some(owner) = canonical_module_identity(&refusal.identity) else {
            continue;
        };
        let Some(source) = sources.get(owner.as_str()) else {
            continue;
        };
        let detail = refusal
            .form
            .as_deref()
            .map_or_else(|| refusal.reason.to_string(), str::to_owned);
        let hint = match refusal.identity.kind {
            SemanticSourceTargetKind::Function
            | SemanticSourceTargetKind::Method
            | SemanticSourceTargetKind::Partial => {
                "Programs cannot call this declaration until its body compiles. Fix the form here and rebuild the Loaf."
            }
            _ => {
                "Programs that need this declaration's executable representation cannot use it until the Loaf can publish it."
            }
        };
        let warning = CompileError::warning(
            format!(
                "Loaf `{}` version {} could not publish `{}`: {detail}",
                manifest.name, manifest.version, refusal.identity.declaration_name,
            ),
            Span::new(refusal.span.start, refusal.span.end),
        )
        .with_stable_code("INCAN-N0101")
        .with_primary_label("publication stopped here")
        .with_hint(hint);
        crate::diagnostics::render_module_warnings(source.file, source.text, &[warning]);
    }
}

/// Prepare a Loaf's artifact set using the same executable surface that selected its native bindings.
/// The native closure names inputs from the current home's `anchors`, so homes sharing a bakery publish the same
/// closure bytes. The caller transfers its optional encoded graph. The manifest stays the final completeness marker.
pub fn prepare_loaf_publication(
    dir: &Path,
    mut manifest: LibraryManifest,
    prepared_surface: PreparedSurface,
    closure: &LoafNativeClosure,
    anchors: &NativeAnchors,
    graph: Option<Vec<u8>>,
    install: Option<&LoafInstallRecord>,
    mut position_records: Vec<incan_frontend::library_manifest::compiler_records::CompilerRecord>,
    authored_sources: Option<&incan_frontend::library_manifest::compiler_records::AuthoredDeclarationSources>,
) -> CliResult<PreparedLoafPublication> {
    let name = manifest.name.clone();
    let PreparedSurface {
        mut bytes,
        receiver_bytes,
        checked_bodies,
        declaration_facts,
        ..
    } = prepared_surface;
    let receiver_section = if receiver_bytes.is_empty() {
        None
    } else {
        let offset = u64::try_from(bytes.len())
            .map_err(|error| CliError::failure(format!("executable declaration section is too large: {error}")))?;
        let section = incan_frontend::library_manifest::ClassReceiverSectionExport {
            offset,
            declaration_digest: hex::encode(Sha256::digest(&bytes)),
            receiver_digest: hex::encode(Sha256::digest(&receiver_bytes)),
        };
        bytes.extend(receiver_bytes);
        Some(section)
    };
    let surface = bytes;
    manifest.contract_metadata.executable_representation = Some(ExecutableRepresentationExport {
        representation_version: EXECUTABLE_REPRESENTATION_VERSION,
        content_digest: hex::encode(Sha256::digest(&surface)),
        receiver_section,
    });
    let index_reexports = install.is_some();
    retain_public_rust_paths(&mut manifest);
    let rust_records = manifest
        .prepare_native_records()
        .map_err(|error| CliError::failure(error.to_string()))?;
    let has_rust = !rust_records.is_empty();
    position_records.extend(rust_records);

    // ---- Native closure and manifest ----
    let published = closure
        .published(dir, anchors)
        .map_err(|error| CliError::failure(format!("cannot publish the native closure of {name}: {error}")))?;
    let closure = serde_json::to_vec_pretty(&published)
        .map_err(|error| CliError::failure(format!("cannot encode the native closure of {name}: {error}")))?;
    let install = install
        .map(|install| {
            manifest.prepare_install_record_with_sources(install, index_reexports && has_rust, authored_sources)
        })
        .transpose()
        .map_err(|error| CliError::failure(format!("cannot encode the install record of {name}: {error}")))?;
    let encoded = manifest
        .publication_header()
        .map_err(|error| CliError::failure(format!("invalid library publication for {name}: {error}")))?;
    let facts = manifest
        .prepare_loaf_publication_facts_with_sources(
            &encoded,
            install,
            Some(&surface),
            Some(&declaration_facts),
            position_records,
            authored_sources,
        )
        .map_err(|error| CliError::failure(format!("cannot encode the facts of {name}: {error}")))?;
    let host_catalog = (manifest.name == incan_lang::lang::stdlib::HOST_AUTHORITY_PACKAGE)
        .then(|| serde_json::to_vec(&manifest.contract_metadata.provider.capability_declarations))
        .transpose()
        .map_err(|error| CliError::failure(format!("cannot encode the authority catalog of {name}: {error}")))?;
    Ok(PreparedLoafPublication {
        name,
        surface,
        checked_bodies,
        graph,
        closure,
        manifest: encoded,
        facts: facts.receipt,
        fact_set: facts.records,
        host_catalog,
    })
}

/// Prepare and immediately write a Loaf publication for callers that do not cross native compilation.
pub fn write_loaf(
    dir: &Path,
    manifest: LibraryManifest,
    bodies: &[BodyIrModule],
    closure: &LoafNativeClosure,
    anchors: &NativeAnchors,
    graph: Option<&[u8]>,
) -> CliResult<()> {
    let surface = prepare_executable_surface(&manifest, bodies, false)?;
    prepare_loaf_publication(
        dir,
        manifest,
        surface,
        closure,
        anchors,
        graph.map(<[u8]>::to_vec),
        None,
        Vec::new(),
        None,
    )?
    .write(dir)
}

/// Mark the native paths that enter a consumer's public name resolution before its own Rust scope.
fn retain_public_rust_paths(manifest: &mut LibraryManifest) {
    let Some(abi) = &mut manifest.rust_abi else { return };
    abi.binding_paths = manifest
        .contract_metadata
        .identity_graph
        .exports
        .iter()
        .filter_map(|export| {
            let path = export.target_path()?;
            (path.first().is_some_and(|root| root == "rust")).then(|| path[1..].join("::"))
        })
        .collect();
}

/// Record the lowering's actual native union definitions in the manifest that authenticates their rlib. The semantic
/// carrier and ordered members retain canonical nominal keys; no consumer spelling participates in publication.
pub fn publish_native_unions(manifest: &mut LibraryManifest, unions: Vec<NativeUnionDeclaration>) -> CliResult<()> {
    manifest.contract_metadata.native_unions = unions
        .into_iter()
        .map(|declaration| {
            Ok(NativeUnionExport {
                owner: NativeUnionOwnerExport::ContainingArtifact,
                rust_name: declaration.rust_item,
                closure_items: declaration.closure_items,
                closure_members: declaration.closure_members,
                members: declaration
                    .members
                    .iter()
                    .map(native_union_member)
                    .collect::<CliResult<_>>()?,
                semantic_type: Some(declaration.ty),
                local_nominals: Default::default(),
                checked_projection: None,
            })
        })
        .collect::<CliResult<_>>()?;
    Ok(())
}

/// Encode an admitted native payload without shortening its canonical nominal leaves. Union publication must refuse
/// an unrepresentable payload rather than make a new layout from an approximate type.
fn native_union_member(ty: &IncanType) -> CliResult<TypeRef> {
    Ok(match ty {
        IncanType::Primitive(primitive) => TypeRef::Named {
            name: primitive.to_string(),
            origin: None,
        },
        IncanType::Named(name) => TypeRef::Named {
            name: name.clone(),
            origin: None,
        },
        IncanType::Generic { base, args } => TypeRef::Applied {
            name: base.clone(),
            args: args.iter().map(native_union_member).collect::<CliResult<_>>()?,
            origin: None,
        },
        IncanType::Tuple(elements) => TypeRef::Tuple {
            elements: elements.iter().map(native_union_member).collect::<CliResult<_>>()?,
        },
        IncanType::Function { params, return_type } => TypeRef::Function {
            params: params
                .iter()
                .map(|parameter| native_union_member(&parameter.ty))
                .collect::<CliResult<_>>()?,
            return_type: Box::new(native_union_member(return_type)?),
        },
        _ => return Err(CliError::failure(format!("cannot publish native union payload {ty}"))),
    })
}

/// Borrow the exact module's nominal facts for the type references its checker projected into the API.
fn checked_api_module<'a>(analysis: &'a CompilationAnalysis, module_path: &[String]) -> CliResult<&'a TypeCheckInfo> {
    analysis.type_info_for_module_path(module_path).ok_or_else(|| {
        CliError::failure(format!(
            "missing checked type facts for API module `{}`",
            module_key(module_path)
        ))
    })
}

/// Render checked API docstring refusals with their source spans and the declaring module's type names.
fn rendered_docstring_errors(
    documented: &[CheckedApiMetadata],
    modules: &[ParsedModule],
    analysis: &CompilationAnalysis,
) -> CliResult<String> {
    let diagnostics = validate_checked_api_docstrings(documented, |path| checked_api_module(analysis, path))?;
    Ok(diagnostics
        .into_iter()
        .map(|diagnostic| {
            match modules
                .iter()
                .find(|module| module.path_segments == diagnostic.module_path)
            {
                Some(module) => diagnostics::format_error(
                    module.file_path.to_string_lossy().as_ref(),
                    &module.source,
                    &diagnostic.error,
                ),
                None => format!("{}\n", diagnostic.error.message),
            }
        })
        .collect::<String>())
}
