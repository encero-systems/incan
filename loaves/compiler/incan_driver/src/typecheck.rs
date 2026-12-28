//! Typecheck orchestration over a collected module graph, and the C-binding verification that runs with it.
//!
//! This is the one place the driver calls the typechecker for a whole program; single-module callers go through
//! the session. Nothing here renders: diagnostics come back as values.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use crate::backend::c_abi::{CAbiVerificationPlan, ClangToolchain, verify_checked_c_binding};
use crate::body_ir::CallableInputChecks;
use crate::diagnostics::{
    CliDiagnostic, CliDiagnosticFailure, CliDiagnosticSource, module_file_name, parser_warning_diagnostics,
    render_module_warnings, typecheck_diagnostic_phase, typecheck_warning_diagnostics,
};
use crate::modules::{SourceModuleImports, register_module_path_segments};
use crate::unit::{ProgramEntryCheck, UnitDescription};
use incan_frontend::checker_records::{NamespaceLoafInterfaces, RecordAdapterFault};
use incan_frontend::loaf_index::LoafIndex;
use incan_frontend::module::{ExportedSymbol, exported_symbols};
use incan_frontend::parsed_module::ParsedModule;
use incan_frontend::typechecker::{
    CBindingDescriptor, DependencyInterfacePreparationCache, ModuleDependencyInterface, NominalNamePool,
    StoredCallableContracts, TypeCheckInfo, VocabularyPackage,
};
use incan_frontend::{diagnostics, typechecker};
use incan_lang::lang::standard_packages::StandardPackageNamespacePolicy;
use incan_semantics_core::SymbolOrigin;
use loaf_interfaces::{LoadedInterfaces, loaded_loaf_interface};
use namespace_restore::{restore_namespaces, trace_refused};

#[cfg(test)]
mod collection_tests;
mod loaf_interfaces;
mod namespace_restore;
#[cfg(test)]
mod namespace_restore_tests;
mod program_entries;
pub(crate) mod receiver_inheritance;
use receiver_inheritance::SourceReceivers;

/// Products retained from one dependency-safe typechecking pass.
pub struct TypecheckedModules {
    /// One result per input module, in input order.
    pub type_infos: Vec<Arc<TypeCheckInfo>>,
    /// Source uses that require a decision from the unit's settled callable frames.
    pub(crate) callable_inputs: CallableInputChecks,
    /// Storage guaranteed by the complete declaring compilation.
    pub(crate) stored_callable_contracts: StoredCallableContracts,
    /// Source receiver obligations kept separately from ordinary declaration witnesses.
    pub(crate) source_receivers: Vec<Option<Arc<SourceReceivers>>>,
    /// Whole-module Body IR selected with an installable namespace interface, aligned with `type_infos`.
    pub namespace_bodies: Vec<Option<incan_semantics_core::body_ir::BodyIrModule>>,
    /// External package declarations witnessed by restored modules before their type facts were released.
    pub namespace_package_roots: std::collections::BTreeSet<incan_semantics_core::CanonicalSymbolId>,
    /// The checked headers of complete Body IR namespaces admitted in this pass.
    pub lowering_namespaces: Vec<Arc<incan_frontend::checker_records::GraphNamespaceHeader>>,
    /// Selected headers aligned with `type_infos`. Checking installs only the interfaces its consumers use.
    pub header_admitted: Vec<Option<incan_frontend::checker_records::GraphNamespaceAdmission>>,
    /// Non-fatal parser and typechecker diagnostics, for reports that expose them.
    ///
    /// Ordered by module, then by parser-before-typechecker within each module, so a machine-readable report is
    /// byte-stable across runs of the same source.
    pub warnings: Vec<CliDiagnostic>,
}

/// A pass that ended with diagnostics, and the products of every module it checked or restored. A module whose
/// check failed holds an empty type record; a caller keeps only modules that neither failed nor read a failed one.
pub struct TypecheckFailure {
    /// The diagnostics, as a pass without products reports them.
    pub failure: CliDiagnosticFailure,
    /// The products of the pass, aligned with its modules; absent when the pass stopped before checking them.
    pub partial: Option<Box<TypecheckedModules>>,
}

impl From<CliDiagnosticFailure> for TypecheckFailure {
    /// A failure with no products: the pass stopped before checking its modules.
    fn from(failure: CliDiagnosticFailure) -> Self {
        Self { failure, partial: None }
    }
}

impl TypecheckedModules {
    /// The products of the modules `kept` selects, in their order. A kept module reads only kept modules, so its
    /// facts are unchanged; settled storage guarantees and admitted namespaces stay as the whole pass settled them.
    pub fn retain_modules(self, kept: &[bool]) -> Self {
        /// Move the retained products from a module-aligned list in their original module order.
        fn kept_items<T>(items: Vec<T>, kept: &[bool]) -> Vec<T> {
            items
                .into_iter()
                .zip(kept)
                .filter(|(_, keep)| **keep)
                .map(|(item, _)| item)
                .collect()
        }
        Self {
            type_infos: kept_items(self.type_infos, kept),
            callable_inputs: self.callable_inputs.retain_modules(kept),
            stored_callable_contracts: self.stored_callable_contracts,
            source_receivers: kept_items(self.source_receivers, kept),
            namespace_bodies: kept_items(self.namespace_bodies, kept),
            namespace_package_roots: self.namespace_package_roots,
            lowering_namespaces: self.lowering_namespaces,
            header_admitted: kept_items(self.header_admitted, kept),
            warnings: self.warnings,
        }
    }
}

/// Which products the caller consumes after checking each module.
pub(crate) enum TypecheckOutput {
    /// Preserve the full checked facts for compilation and interactive source analysis. `observed` names the module
    /// whose own checker the observer must see, for its editor document: no namespace header stands in for it.
    Full { observed: Option<usize> },
    /// Preserve checked source facts without verifying C bindings against the native toolchain.
    SourceMetadata,
    /// Report diagnostics and optionally observe a specific source module.
    Diagnostics {
        /// The module whose own checker the observer must see: no namespace header stands in for it.
        observed: Option<usize>,
    },
}

/// Typecheck a collected graph in dependency-safe order against the program's Loaves, retaining one result for every
/// input module. Full and diagnostic checks verify C bindings against `c_abi_plan` (the host when absent). The
/// request's entry contract controls process-signature validation without changing module checking or reuse.
/// A library unit passes its `package`, the identity of every declaration it checks (DD-0007). `visit` sees each
/// module's checker once it is checked and receives the exact sealed dependency interface on success. Editors also
/// receive partial facts from checks that report errors.
///
/// Ordering is intentional: session analysis also needs an identity-keyed representation for synthetic modules that
/// share a source file path.
pub(crate) fn typecheck_modules(
    modules: &[ParsedModule],
    imports: &SourceModuleImports,
    unit: &UnitDescription,
    entry_check: ProgramEntryCheck,
    loaves: &Arc<LoafIndex>,
    own_standard_package: Option<&'static StandardPackageNamespacePolicy>,
    package: Option<&str>,
    c_abi_plan: Option<&CAbiVerificationPlan>,
    visit: &mut dyn FnMut(&ParsedModule, &typechecker::TypeChecker, Option<&ModuleDependencyInterface>),
    body_reuse: &dyn crate::session::CallableBodySource,
    graph_body_records: &incan_frontend::checker_records::GraphBodyRecords,
    output: TypecheckOutput,
) -> Result<TypecheckedModules, TypecheckFailure> {
    let defer_warnings = matches!(&output, TypecheckOutput::Diagnostics { .. });
    let (verify_c_bindings, observed) = match output {
        TypecheckOutput::Full { observed } => (true, observed),
        TypecheckOutput::SourceMetadata => (false, None),
        TypecheckOutput::Diagnostics { observed } => (true, observed),
    };
    let _trace = tracing::trace_span!(target: "incan::invocation", "incan_driver::typecheck_modules").entered();
    // A stored value names package declarations by path, resolved against these Loaves, before any namespace is read.
    let package_paths = graph_body_records.bind_loaves(loaves);
    let mut context = CheckContext {
        program_entries: program_entries::selected_sources(unit, &entry_check),
        package_paths,
        modules,
        unit,
        loaves,
        own_standard_package,
        vocabulary_package: vocabulary_package(unit, modules, own_standard_package),
        package,
        diagnostic_package_name: (!unit.standalone_script).then(|| Arc::from(unit.package.as_str())),
        graph_body_records,
        body_reuse,
        cycle_peers: imports.cycle_peers(),
        check_receivers: modules.iter().any(receiver_inheritance::has_extension),
        declared: unit.rust_crates.iter().cloned().collect(),
        not_prepared: not_prepared_loaves(unit),
        dependency_preparations: DependencyInterfacePreparationCache::default(),
        nominal_names: NominalNamePool::default(),
        dependency_exports: modules.iter().map(|_| std::cell::OnceCell::new()).collect(),
        memory_trace: incan_frontend::trace_flags::enabled(incan_frontend::trace_flags::Category::TypecheckMemory),
    };
    let mut products = CheckProducts::new(modules.len(), defer_warnings);
    record_rename_conflicts(modules, unit, &mut products.diagnostics);
    let mut namespace_records = context.namespace_records().map_err(typecheck_failure)?;
    if let Some(record) = observed.and_then(|index| namespace_records.get_mut(index)) {
        *record = None;
    }
    // A namespace that cannot be restored leaves the reused set and its module is checked again, which can make
    // another reused namespace read; each round only shrinks the set, so this ends.
    let (restored, checked_dependencies, last_readers) = loop {
        let restored = restored_components(&namespace_records, context.cycle_peers);
        for interface in products.dependency_interfaces.iter_mut() {
            *interface = None;
        }
        let (checked_dependencies, last_readers) = imports.checker_dependencies(&restored);
        // Only a namespace a checked module reads, or a library publishes, is restored before checking. Lowering
        // restores the rest when it reads them, and sends a module whose restore it refuses back to be checked.
        let selected = namespace_records
            .iter()
            .enumerate()
            .filter(|(index, _)| restored[*index])
            .filter_map(|(index, row)| {
                let admitted = row.as_ref()?;
                let read = last_readers[index].is_some();
                (read || package.is_some())
                    .then(|| (index, modules[index].file_path.as_path(), admitted.interface(), read))
            })
            .collect::<Vec<_>>();
        let mut refused = Vec::new();
        for (index, outcome) in restore_namespaces(&selected, loaves).map_err(typecheck_failure)? {
            match outcome {
                // Source declarations have the same exact owner in every request that compiles them.
                Ok(Some(installed)) if !installed.declares_only_package(unit.source_package().or(package)) => {
                    refused.push((
                        index,
                        "the stored namespace declares another package than this build".into(),
                    ));
                }
                Ok(Some(installed)) => products.dependency_interfaces[index] = Some(installed),
                Ok(None) => {}
                Err(reason) => refused.push((index, reason)),
            }
        }
        if refused.is_empty() {
            break (restored, checked_dependencies, last_readers);
        }
        for (index, reason) in refused {
            trace_refused(&modules[index].file_path, &reason);
            namespace_records[index] = None;
        }
    };
    let interfaces_to_release = interface_release_points(&last_readers, context.cycle_peers);
    for (((idx, module), namespace), dep_indexes) in modules
        .iter()
        .enumerate()
        .zip(namespace_records)
        .zip(checked_dependencies)
    {
        // A cycle shares its declaration environment. Restore it only if every member has an authenticated
        // interface and Body IR for the current logical module. Any missing member takes the entire component
        // through the ordinary component interface builder.
        if let Some(admitted) = namespace
            && restored[idx]
        {
            if context.program_entries.contains(module.file_path.as_path()) {
                let errors = program_entries::retained_signature_errors(module, &admitted, unit.source_package())
                    .map_err(typecheck_failure)?;
                products.diagnostics.extend(
                    errors
                        .into_iter()
                        .map(|error| CliDiagnostic::in_module(module, error, diagnostics::DiagnosticPhase::Typecheck)),
                );
            }
            let publication_info = if package.is_some() {
                admitted
                    .interface()
                    .publication_type_info(loaves)
                    .map_err(typecheck_failure)?
            } else {
                None
            };
            products.admit_namespace(idx, module, admitted, publication_info.unwrap_or_default());
        } else {
            context.check_module(&mut products, idx, dep_indexes, visit);
        }
        if !restored[idx] && context.program_entries.contains(module.file_path.as_path()) {
            products.diagnostics.extend(
                program_entries::signature_errors(module, &products.type_infos[idx])
                    .into_iter()
                    .map(|error| CliDiagnostic::in_module(module, error, diagnostics::DiagnosticPhase::Typecheck)),
            );
        }
        if context.program_entries.contains(module.file_path.as_path()) {
            products.diagnostics.extend(
                program_entries::linked_signature_errors(module, unit, loaves)
                    .into_iter()
                    .map(|error| CliDiagnostic::in_module(module, error, diagnostics::DiagnosticPhase::Typecheck)),
            );
        }
        let retired = release_checked_interfaces(
            &interfaces_to_release[idx],
            &mut products,
            &mut context.dependency_exports,
            &restored,
            &last_readers,
        );
        trace_typecheck_memory(
            context.memory_trace,
            "released",
            &module.file_path,
            dep_indexes.len(),
            retired,
        );
    }

    if products.diagnostics.is_empty() {
        if verify_c_bindings {
            verify_checked_c_bindings(
                modules,
                unit,
                &mut products.type_infos,
                c_abi_plan,
                &mut products.diagnostics,
            );
        }
    }
    products.finish(modules, unit.source_package().or(package))
}

/// Publish conflicts that can be seen only across the unit's authored declarations.
fn record_rename_conflicts(modules: &[ParsedModule], unit: &UnitDescription, diagnostics: &mut Vec<CliDiagnostic>) {
    if modules.len() < 2 {
        return;
    }
    let module_asts = modules
        .iter()
        .map(|module| (module.path_segments.as_slice(), &module.ast));
    for (index, error) in
        typechecker::declaration_rename_conflicts(module_asts, unit.record_package_identity().as_ref(), true)
    {
        let module = &modules[index];
        let phase = typecheck_diagnostic_phase(module, &error);
        diagnostics.push(CliDiagnostic::in_module(module, error, phase));
    }
}

/// Retire the pass-owned tables and their exports after all of their readers have finished.
fn release_checked_interfaces(
    providers: &[usize],
    products: &mut CheckProducts,
    dependency_exports: &mut [std::cell::OnceCell<Arc<[ExportedSymbol]>>],
    restored: &[bool],
    last_readers: &[Option<usize>],
) -> usize {
    let mut retired = 0;
    for &provider in providers {
        let interface = products.dependency_interfaces[provider].take();
        debug_assert!(
            interface.is_some()
                || (restored[provider] && last_readers[provider].is_none())
                || !products.diagnostics.is_empty()
        );
        retired += usize::from(interface.is_some());
        drop(dependency_exports[provider].take());
    }
    retired
}

/// Keep each pass-owned interface through its observer, its import cycle, and its last transitive reader.
fn interface_release_points(last_readers: &[Option<usize>], cycle_peers: &[Vec<usize>]) -> Vec<Vec<usize>> {
    let mut releases = vec![Vec::new(); last_readers.len()];
    for (provider, (reader, peers)) in last_readers.iter().zip(cycle_peers).enumerate() {
        let last = reader.iter().chain(peers).copied().fold(provider, usize::max);
        releases[last].push(provider);
    }
    releases
}

/// The Loaves the unit was not prepared against, by name and by key.
fn not_prepared_loaves(unit: &UnitDescription) -> std::collections::HashSet<String> {
    let mut not_prepared = unit
        .not_prepared_loaves
        .iter()
        .cloned()
        .collect::<std::collections::HashSet<_>>();
    not_prepared.extend(
        unit.loaves
            .iter()
            .filter(|loaf| unit.not_prepared_loaves.contains(&loaf.name))
            .flat_map(|loaf| [loaf.key.clone(), loaf.name.clone()]),
    );
    not_prepared
}

/// A typecheck refusal that belongs to no one module.
fn typecheck_failure(message: String) -> CliDiagnosticFailure {
    CliDiagnosticFailure::single(
        "",
        "",
        diagnostics::CompileError::new(message, Default::default()),
        diagnostics::DiagnosticPhase::Typecheck,
    )
}

/// Which modules restore whole: a complete namespace record whose cycle peers are all complete too.
fn restored_components(namespace_records: &[Option<NamespaceAdmission>], cycle_peers: &[Vec<usize>]) -> Vec<bool> {
    let complete = namespace_records.iter().map(Option::is_some).collect::<Vec<_>>();
    complete
        .iter()
        .enumerate()
        .map(|(index, &whole)| whole && cycle_peers[index].iter().all(|&peer| complete[peer]))
        .collect()
}

/// The inputs one typecheck pass reads, and the checkers it configures from them.
struct CheckContext<'a> {
    /// Borrowed source paths that selected this request's process entries during collection.
    program_entries: std::collections::HashSet<&'a Path>,
    modules: &'a [ParsedModule],
    unit: &'a UnitDescription,
    loaves: &'a Arc<LoafIndex>,
    own_standard_package: Option<&'static StandardPackageNamespacePolicy>,
    vocabulary_package: Option<Arc<VocabularyPackage>>,
    package: Option<&'a str>,
    /// One manifest label shared by this pass's checkers without granting their symbols package ownership.
    diagnostic_package_name: Option<Arc<str>>,
    graph_body_records: &'a incan_frontend::checker_records::GraphBodyRecords,
    /// The request's one resolver of package paths, which every stored namespace's table is resolved through.
    package_paths: Arc<incan_frontend::package_paths::PackagePathResolver>,
    body_reuse: &'a dyn crate::session::CallableBodySource,
    cycle_peers: &'a [Vec<usize>],
    check_receivers: bool,
    declared: std::collections::HashSet<String>,
    not_prepared: std::collections::HashSet<String>,
    dependency_preparations: DependencyInterfacePreparationCache,
    /// The nominal bindings that the scopes of this pass's modules share.
    nominal_names: NominalNamePool,
    /// The ordinary checker is the only consumer of source exports. Fully restored modules outside every checked
    /// dependency closure contribute no lookup table or copied export declaration.
    dependency_exports: Vec<std::cell::OnceCell<Arc<[ExportedSymbol]>>>,
    memory_trace: bool,
}

/// Select the same source-module domain the vocabulary's library publishes, excluding unrelated adapter scripts.
fn vocabulary_package(
    unit: &UnitDescription,
    modules: &[ParsedModule],
    standard: Option<&StandardPackageNamespacePolicy>,
) -> Option<Arc<VocabularyPackage>> {
    unit.vocab_entry.as_ref()?;
    let script = unit.source_root.join("main.incn");
    let library = unit.source_root.join("lib.incn");
    let modules = modules
        .iter()
        .filter(|module| {
            module.file_path.starts_with(&unit.source_root)
                && module.file_path != script
                && !unit.excluded_sources.contains(&module.file_path)
                && (module.file_path == library
                    || standard.is_none_or(|policy| {
                        module
                            .path_segments
                            .first()
                            .is_some_and(|root| policy.namespace_roots.contains(&root.as_str()))
                    }))
        })
        .map(|module| module.path_segments.clone())
        .collect();
    Some(Arc::new(VocabularyPackage {
        name: unit.package.clone(),
        modules,
    }))
}

/// What one typecheck pass produces, module by module.
struct CheckProducts {
    defer_warnings: bool,
    diagnostics: Vec<CliDiagnostic>,
    warnings: Vec<CliDiagnostic>,
    type_infos: Vec<Arc<TypeCheckInfo>>,
    stored_callable_evidence: Vec<Option<Arc<incan_frontend::typechecker::StoredCallableEvidence>>>,
    callable_inputs: CallableInputChecks,
    source_receivers: Vec<Option<Arc<SourceReceivers>>>,
    namespace_bodies: Vec<Option<incan_semantics_core::body_ir::BodyIrModule>>,
    namespace_package_roots: std::collections::BTreeSet<incan_semantics_core::CanonicalSymbolId>,
    lowering_namespaces: Vec<Arc<incan_frontend::checker_records::GraphNamespaceHeader>>,
    header_admitted: Vec<Option<incan_frontend::checker_records::GraphNamespaceAdmission>>,
    dependency_interfaces: Vec<Option<Arc<ModuleDependencyInterface>>>,
}

/// A checked module's checker and its newly sealed interface.
type CheckedModule = (typechecker::TypeChecker, Option<Arc<ModuleDependencyInterface>>);

impl CheckContext<'_> {
    /// The exported symbols of one module, computed on first use.
    fn exports(&self, index: usize) -> Arc<[ExportedSymbol]> {
        Arc::clone(self.dependency_exports[index].get_or_init(|| exported_symbols(&self.modules[index].ast).into()))
    }

    /// A checker configured for `module` with the unit's crates, package identities, Loaves and body records.
    fn configured_checker(&self, module: &ParsedModule) -> typechecker::TypeChecker {
        let mut checker = typechecker::TypeChecker::new();
        checker.set_declared_crate_names(self.declared.clone());
        checker.set_current_module_path(Some(module.path_segments.clone()));
        checker.set_current_package_identity(self.package.or_else(|| self.unit.source_package()).map(str::to_owned));
        checker.set_diagnostic_package_name(self.diagnostic_package_name.clone());
        checker.set_record_package_identity(self.unit.record_package_identity());
        checker.set_record_identity_absence(self.unit.record_identity_absence());
        checker.set_project_library(self.unit.project_library.clone());
        checker.set_program_entry_module(self.unit.library_entry_module(&module.file_path));
        register_module_path_segments(&mut checker, self.modules);
        checker.set_loaves(Arc::clone(self.loaves));
        checker.set_dependency_interface_preparation_cache(self.dependency_preparations.clone());
        checker.set_nominal_name_pool(self.nominal_names.clone());
        checker.set_not_prepared_loaves(self.not_prepared.clone());
        if let Some(policy) = self.own_standard_package {
            checker.set_own_standard_package(policy);
        }
        if let Some(package) = &self.vocabulary_package {
            checker.set_vocabulary_package(Arc::clone(package));
        }
        checker.set_graph_body_records(self.graph_body_records.clone());
        checker
    }

    /// Each module's admitted graph namespace, if the request offers one that belongs to it. A module path can be
    /// physical while the project root is spelled as given, so the root is tried in both forms, as a check does; the
    /// key is the project-relative path with `/` between components.
    fn namespace_records(&self) -> Result<Vec<Option<NamespaceAdmission>>, String> {
        let project_root = self.unit.project_root.as_path();
        let physical_root = match incan_loaf_names::physical(project_root) {
            Ok(root) => Some(root),
            Err(error) if incan_loaf_names::is_unaddressable(&error) => return Err(error.to_string()),
            Err(_) => None,
        };
        let roots = std::iter::once(project_root)
            .chain(physical_root.as_deref())
            .collect::<Vec<_>>();
        let mut interfaces = LoadedInterfaces::default();
        self.modules
            .iter()
            .map(|module| {
                let source = roots
                    .iter()
                    .find_map(|root| module.file_path.strip_prefix(root).ok())
                    .map(incan_loaf_names::portable);
                let Some(source) = source else { return Ok(None) };
                let refused = |error| format!("graph namespace `{source}` refused: {error:?}");
                if !self
                    .offered_loaf_interfaces_current(&source, &mut interfaces)
                    .map_err(refused)?
                {
                    return Ok(None);
                }
                // An unchanged namespace is admitted by its header when the request offers one; its frame is opened
                // only for the interfaces a checked module installs, or by a consumer that lowers it.
                let admitted = match self.graph_body_records.namespace_admission(&source).map_err(refused)? {
                    Some(header) => Some(NamespaceAdmission::Header(header)),
                    None => self
                        .graph_body_records
                        .namespace(&source)
                        .map_err(refused)?
                        .map(NamespaceAdmission::Record),
                };
                let admitted =
                    admitted.filter(|admitted| admitted.interface().belongs_to(&module.name, &module.path_segments));
                // Its package roots name rows of its table: one whose path no longer resolves has the module checked.
                Ok(admitted.filter(|admitted| match admitted.header().resolve_package_roots(&self.package_paths) {
                    Ok(_) => true,
                    Err(refusal) => {
                        tracing::debug!(target: "incan::invocation", module = source.as_str(), reason = refusal.reason(), "incan_driver::package_path_refused");
                        false
                    }
                }))
            })
            .collect()
    }

    /// Whether every Loaf interface the request names for a namespace it selected by a key alone is the interface this
    /// unit loaded. A namespace a source graph selected names none, and its receipts witness what it read; a row of
    /// another model admits nothing. A namespace that fails this is checked, not refused. `interfaces` holds what the
    /// check already read of each Loaf.
    fn offered_loaf_interfaces_current(
        &self,
        source: &str,
        interfaces: &mut LoadedInterfaces,
    ) -> Result<bool, RecordAdapterFault> {
        Ok(match self.graph_body_records.namespace_loaf_interfaces(source)? {
            NamespaceLoafInterfaces::NotOffered => true,
            NamespaceLoafInterfaces::Unreadable => false,
            NamespaceLoafInterfaces::Named(named) => {
                interfaces.current(&named, |key| loaded_loaf_interface(self.loaves, key))
            }
        })
    }

    /// Check one module against its dependencies and record its facts, interface or diagnostics.
    fn check_module(
        &self,
        products: &mut CheckProducts,
        idx: usize,
        dep_indexes: &[usize],
        visit: &mut dyn FnMut(&ParsedModule, &typechecker::TypeChecker, Option<&ModuleDependencyInterface>),
    ) {
        let module = &self.modules[idx];
        let deps_for_module = dep_indexes
            .iter()
            .map(|dep_idx| (self.modules[*dep_idx].name.as_str(), &self.modules[*dep_idx].ast))
            .collect::<Vec<_>>();
        let _module_trace = tracing::trace_span!(
            target: "incan::invocation",
            "incan_driver::typecheck_module",
            module = %module.file_path.display(),
            declarations = module.ast.declarations.len(),
            dependencies = deps_for_module.len(),
        )
        .entered();

        // Parser warnings were already rendered at parse time; collect them here so both warning classes reach
        // machine-readable reports from one deterministic sweep.
        products.warnings.extend(parser_warning_diagnostics(module));
        // The members of an import cycle read each other's interfaces, so those come before the first member's check.
        if !self.cycle_peers[idx].is_empty() && products.dependency_interfaces[idx].is_none() {
            self.build_component_interfaces(products, idx, dep_indexes, &deps_for_module);
        }
        let checked = self.checked_module(products, idx, dep_indexes, &deps_for_module, visit);
        match checked {
            Ok((checker, interface)) => {
                if let Some(interface) = interface {
                    products.dependency_interfaces[idx] = Some(interface);
                }
                visit(module, &checker, products.dependency_interfaces[idx].as_deref());
                let mut input_checks = checker.callable_input_checks();
                let receivers = self
                    .check_receivers
                    .then(|| SourceReceivers::checked(module, &checker))
                    .flatten();
                products.source_receivers.push(receivers);
                let info = Arc::new(checker.into_type_info());
                input_checks.extend(info.call_overlap_checks());
                products.callable_inputs.record(idx, input_checks);
                products.callable_inputs.record_place_aliases(idx, &info);
                products.type_infos.push(info);
                products.namespace_bodies.push(None);
            }
            Err(errs) => {
                // A module with errors still declares what its readers import. Without an interface, each of them would
                // collect every module it depends on from source.
                if products.dependency_interfaces[idx].is_none() {
                    self.build_component_interfaces(products, idx, dep_indexes, &deps_for_module);
                }
                products.type_infos.push(Arc::default());
                products.source_receivers.push(None);
                products.namespace_bodies.push(None);
                products.diagnostics.extend(errs.into_iter().map(|error| {
                    let phase = typecheck_diagnostic_phase(module, &error);
                    CliDiagnostic::in_module(module, error, phase)
                }));
            }
        }
    }

    /// Run the configured checker over one module, surfacing its warnings and sealing its interface on success.
    fn checked_module(
        &self,
        products: &mut CheckProducts,
        idx: usize,
        dep_indexes: &[usize],
        deps_for_module: &[(&str, &incan_frontend::ast::Program)],
        visit: &mut dyn FnMut(&ParsedModule, &typechecker::TypeChecker, Option<&ModuleDependencyInterface>),
    ) -> Result<CheckedModule, Vec<diagnostics::CompileError>> {
        let module = &self.modules[idx];
        let exports_for_module = dep_indexes
            .iter()
            .map(|dep_idx| (self.modules[*dep_idx].name.clone(), self.exports(*dep_idx)))
            .collect();
        let interfaces_for_module = dep_indexes
            .iter()
            .map(|dep_idx| products.dependency_interfaces[*dep_idx].as_ref().map(Arc::clone))
            .collect::<Option<Vec<_>>>()
            .unwrap_or_default();
        let mut checker = self.configured_checker(module);
        if let Some(reuse) = self.body_reuse.select(module) {
            checker.set_callable_body_reuse(reuse);
        }
        checker.select_dependency_interfaces(interfaces_for_module);

        // A standard package checks its complete source before publishing its public checked facade.
        let checked = if self.own_standard_package.is_some() {
            checker.check_standard_package_with_imports_and_exports(&module.ast, deps_for_module, exports_for_module)
        } else {
            checker.check_with_imports_and_exports(&module.ast, deps_for_module, exports_for_module)
        };
        trace_typecheck_memory(
            self.memory_trace,
            "checked",
            module.file_path.as_path(),
            deps_for_module.len(),
            0,
        );
        // Warnings accumulate on the checker whether or not checking succeeded, so surface them from both arms: a
        // module that also has an error should not hide its warnings from the user or from the report.
        products.record_typecheck_warnings(module, checker.warnings());
        if checked.is_err() {
            let evidence = checker.type_info().stored_callable_evidence();
            if !evidence.is_empty() {
                products.stored_callable_evidence[idx] = Some(Arc::new(evidence.clone()));
            }
            visit(module, &checker, None);
        }
        checked.map(|()| {
            let interface =
                (products.dependency_interfaces[idx].is_none() && self.cycle_peers[idx].is_empty()).then(|| {
                    checker.seal_current_module_dependency_interface(
                        &module.name,
                        &module.ast,
                        self.exports(idx),
                        self.own_standard_package.is_none(),
                    )
                });
            (checker, interface)
        })
    }

    /// Build the interfaces of the import cycle `idx` belongs to in one component, from its external dependencies.
    fn build_component_interfaces(
        &self,
        products: &mut CheckProducts,
        idx: usize,
        dep_indexes: &[usize],
        deps_for_module: &[(&str, &incan_frontend::ast::Program)],
    ) {
        let mut component_indexes = Vec::with_capacity(self.cycle_peers[idx].len() + 1);
        component_indexes.push(idx);
        component_indexes.extend(self.cycle_peers[idx].iter().copied());
        component_indexes.sort_unstable();
        let external_interfaces = dep_indexes
            .iter()
            .filter(|dep_idx| !component_indexes.contains(dep_idx))
            .filter_map(|dep_idx| products.dependency_interfaces[*dep_idx].as_ref().map(Arc::clone))
            .collect::<Vec<_>>();
        let mut builder = self.configured_checker(&self.modules[component_indexes[0]]);
        builder.install_dependency_interfaces_directly(&external_interfaces);
        let component = component_indexes
            .iter()
            .map(|component_idx| {
                (
                    self.modules[*component_idx].name.as_str(),
                    &self.modules[*component_idx].ast,
                    self.exports(*component_idx),
                )
            })
            .collect::<Vec<_>>();
        let built = builder.build_dependency_interface_component(
            &component,
            deps_for_module,
            self.own_standard_package.is_none(),
        );
        debug_assert_eq!(built.len(), component_indexes.len());
        for (component_idx, interface) in component_indexes.into_iter().zip(built) {
            products.dependency_interfaces[component_idx] = Some(interface);
        }
    }
}

impl CheckProducts {
    /// Empty products for `count` modules.
    fn new(count: usize, defer_warnings: bool) -> Self {
        Self {
            diagnostics: Vec::new(),
            defer_warnings,
            warnings: Vec::new(),
            type_infos: Vec::with_capacity(count),
            stored_callable_evidence: vec![None; count],
            callable_inputs: CallableInputChecks::default(),
            source_receivers: Vec::with_capacity(count),
            namespace_bodies: Vec::with_capacity(count),
            namespace_package_roots: std::collections::BTreeSet::new(),
            lowering_namespaces: Vec::new(),
            header_admitted: vec![None; count],
            dependency_interfaces: vec![None; count],
        }
    }

    /// A module restored whole from its admitted namespace: its Body IR and header, or its header alone.
    fn admit_namespace(
        &mut self,
        idx: usize,
        module: &ParsedModule,
        admitted: NamespaceAdmission,
        publication_info: Arc<TypeCheckInfo>,
    ) {
        self.stored_callable_evidence[idx] = Some(Arc::clone(match &admitted {
            NamespaceAdmission::Header(header) => &header.stored_callable_evidence,
            NamespaceAdmission::Record(record) => &record.header.stored_callable_evidence,
        }));
        self.warnings.extend(parser_warning_diagnostics(module));
        self.record_typecheck_warnings(
            module,
            match &admitted {
                NamespaceAdmission::Header(header) => header.current_warnings(),
                NamespaceAdmission::Record(record) => record.header.current_warnings(),
            },
        );
        self.type_infos.push(publication_info);
        self.source_receivers.push(None);
        match admitted {
            NamespaceAdmission::Record(record) => {
                self.namespace_bodies.push(Some(record.body_ir));
                self.lowering_namespaces.push(Arc::clone(&record.header));
                self.namespace_package_roots
                    .extend(record.header.current_package_roots().iter().cloned());
            }
            NamespaceAdmission::Header(header) => {
                self.namespace_bodies.push(None);
                self.header_admitted[idx] = Some(header);
            }
        }
    }

    /// Deliver the selected module warnings to the console and structured report using the current source path.
    fn record_typecheck_warnings(&mut self, module: &ParsedModule, warnings: &[diagnostics::CompileError]) {
        if !self.defer_warnings {
            render_module_warnings(&module_file_name(module), &module.source, warnings);
        }
        self.warnings.extend(typecheck_warning_diagnostics(module, warnings));
    }

    /// The pass's products, or its diagnostics with every module's source for rendering them, and the products
    /// beside them.
    fn finish(
        mut self,
        modules: &[ParsedModule],
        package: Option<&str>,
    ) -> Result<TypecheckedModules, TypecheckFailure> {
        let evidence = self
            .type_infos
            .iter()
            .zip(&self.stored_callable_evidence)
            .zip(modules)
            .map(|((info, retained), module)| {
                (
                    retained.as_deref().unwrap_or_else(|| info.stored_callable_evidence()),
                    !consumes_stored_callable_guarantees(module),
                )
            });
        let (stored_callable_contracts, errors) = StoredCallableContracts::settle(evidence);
        self.diagnostics.extend(errors.into_iter().map(|(index, error)| {
            let module = &modules[index];
            let phase = typecheck_diagnostic_phase(module, &error);
            CliDiagnostic::in_module(module, error, phase)
        }));
        let diagnostics = std::mem::take(&mut self.diagnostics);
        let warnings = std::mem::take(&mut self.warnings);
        let checked = TypecheckedModules {
            type_infos: self.type_infos,
            callable_inputs: self.callable_inputs,
            stored_callable_contracts,
            source_receivers: self.source_receivers,
            namespace_bodies: self.namespace_bodies,
            lowering_namespaces: self.lowering_namespaces,
            namespace_package_roots: self.namespace_package_roots,
            header_admitted: self.header_admitted,
            warnings: Vec::new(),
        };
        if diagnostics.is_empty() {
            return Ok(TypecheckedModules { warnings, ..checked });
        }
        let failure = CliDiagnosticFailure {
            diagnostics,
            related_sources: modules
                .iter()
                .map(|module| {
                    let origin = package
                        .map(|library| SymbolOrigin::Package {
                            library: library.to_string(),
                            module_path: module.path_segments.clone(),
                        })
                        .unwrap_or_else(|| SymbolOrigin::Module(module.path_segments.clone()));
                    (origin, CliDiagnosticSource::of_module(module))
                })
                .collect(),
            warnings,
        };
        Err(TypecheckFailure {
            failure,
            partial: Some(Box::new(checked)),
        })
    }
}

/// Emit one opt-in memory snapshot around a module check so retained checker state and allocator-held pages can be
/// distinguished without affecting ordinary compiler output.
fn trace_typecheck_memory(enabled: bool, stage: &str, module: &Path, dependencies: usize, retired: usize) {
    if !enabled {
        return;
    }
    let footprint = incan_platform_clock::current_process_footprint()
        .map(|bytes| bytes.to_string())
        .unwrap_or_else(|error| format!("unavailable:{error}"));
    let live = incan_platform_clock::current_process_live_allocated()
        .map(|bytes| bytes.to_string())
        .unwrap_or_else(|error| format!("unavailable:{error}"));
    incan_frontend::trace_line!(
        incan_frontend::trace_flags::Category::TypecheckMemory,
        "typecheck memory: stage={stage} module={} dependencies={dependencies} retired={retired} footprint={footprint} live={live}",
        module.display()
    );
}

/// Verify every checked C descriptor against the host or explicitly selected target before any code generation.
///
/// The typechecker has already established the source contract. This phase only checks those explicit facts against
/// the declared header for the target; it neither imports arbitrary headers nor performs library discovery.
fn verify_checked_c_bindings(
    modules: &[ParsedModule],
    unit: &UnitDescription,
    type_infos: &mut [Arc<TypeCheckInfo>],
    selected_plan: Option<&CAbiVerificationPlan>,
    diagnostics_out: &mut Vec<CliDiagnostic>,
) {
    let mut bindings = Vec::new();
    for (module_index, (module, type_info)) in modules.iter().zip(type_infos.iter()).enumerate() {
        let mut module_bindings = type_info.c_abi.bindings.values().cloned().collect::<Vec<_>>();
        module_bindings.sort_by(|left, right| left.class_name.cmp(&right.class_name));
        bindings.extend(
            module_bindings
                .into_iter()
                .map(|binding| (module_index, module, binding)),
        );
    }
    if bindings.is_empty() {
        return;
    }
    // A unit verifying against a declared interop target (`--interop-target`) uses that target's plan; otherwise the
    // host's.
    let declared = match (selected_plan, &unit.c_abi_target) {
        (None, Some(target)) => Some(CAbiVerificationPlan::declared(target)),
        _ => None,
    };
    let plan = match declared {
        Some(Ok(plan)) => Some(plan),
        Some(Err(refusal)) => {
            for (_, module, binding) in bindings {
                diagnostics_out.push(binding_refusal(module, binding.span, refusal.message.clone()));
            }
            return;
        }
        None => selected_plan.cloned().or_else(CAbiVerificationPlan::host),
    };
    let Some(plan) = plan else {
        let message = "checked C bindings currently require a Linux x86-64, Windows x86-64 or macOS arm64 host verification target";
        for (_, module, binding) in bindings {
            diagnostics_out.push(binding_refusal(module, binding.span, message.to_string()));
        }
        return;
    };
    let toolchain = match ClangToolchain::discover(&plan) {
        Ok(toolchain) => toolchain,
        Err(error) => {
            for (_, module, binding) in bindings {
                diagnostics_out.push(binding_refusal(module, binding.span, error.to_string()));
            }
            return;
        }
    };
    let mut clove_configurations = BTreeMap::new();
    for (module_index, module, binding) in bindings {
        let (verification_binding, binding_plan, clove_library) = if !binding.configuration.is_empty() {
            match resolve_clove_binding(unit, &binding, &plan, &mut clove_configurations) {
                Ok((resolved, clove_plan, library)) => (resolved, clove_plan, Some(library)),
                Err(message) => {
                    diagnostics_out.push(binding_refusal(module, binding.span, message));
                    continue;
                }
            }
        } else {
            (
                resolve_package_owned_c_binding_header(unit, &binding),
                plan.clone(),
                None,
            )
        };
        match verify_checked_c_binding(&toolchain, &binding_plan, &verification_binding) {
            Ok(receipt) => {
                let c_abi = &mut Arc::make_mut(&mut type_infos[module_index]).c_abi;
                c_abi.verified_bindings.insert(binding.class_name.clone());
                if let Some(library) = clove_library {
                    c_abi.clove_libraries.insert(binding.class_name.clone(), library);
                }
                let enum_values = &mut c_abi.enum_values;
                for ((enumeration, variant), value) in receipt.enum_values() {
                    enum_values.insert(
                        (binding.class_name.clone(), enumeration.clone(), variant.clone()),
                        *value,
                    );
                }
            }
            Err(error) => {
                diagnostics_out.push(binding_refusal(module, binding.span, error.to_string()));
            }
        }
    }
}

/// A checked C binding's refusal at its span in `module`.
fn binding_refusal(module: &ParsedModule, span: incan_frontend::ast::Span, message: String) -> CliDiagnostic {
    CliDiagnostic::in_module(
        module,
        diagnostics::CompileError::type_error(message, span),
        diagnostics::DiagnosticPhase::Typecheck,
    )
}

/// Resolve a `c.loaf_library` binding against the Clove the unit describes (RFC 159).
///
/// The binding's header must be one of the Clove's public headers, verification uses the named configuration's
/// definitions and the Clove's include roots (as the archive was compiled), and one unit links one configuration of
/// each Clove, because two configurations of one library define the same symbols.
fn resolve_clove_binding(
    unit: &UnitDescription,
    binding: &CBindingDescriptor,
    plan: &CAbiVerificationPlan,
    selected: &mut BTreeMap<String, String>,
) -> Result<(CBindingDescriptor, CAbiVerificationPlan, String), String> {
    let loaf = &binding.system_library;
    let Some(clove) = unit.cloves.iter().find(|clove| &clove.name == loaf) else {
        let reached = unit
            .cloves
            .iter()
            .map(|clove| format!("`{}`", clove.name))
            .collect::<Vec<_>>();
        let known = if reached.is_empty() {
            "it reaches none".to_string()
        } else {
            format!("it reaches {}", reached.join(", "))
        };
        return Err(format!(
            "`c.loaf_library(\"{loaf}\")` names no Clove this unit reaches ({known}); a Clove is a Loaf with a `[c]` facet: the project itself or a path dependency"
        ));
    };
    let Some(configuration) = clove
        .configurations
        .iter()
        .find(|configuration| configuration.name == binding.configuration)
    else {
        let declared = clove
            .configurations
            .iter()
            .map(|configuration| format!("`{}`", configuration.name))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!(
            "unknown configuration `{}` of Clove `{loaf}`; it declares {declared}",
            binding.configuration
        ));
    };
    if let Some(previous) = selected.get(loaf)
        && previous != &binding.configuration
    {
        return Err(format!(
            "Clove `{loaf}` is linked in configurations `{previous}` and `{}` in one link closure; two configurations of one library define the same symbols",
            binding.configuration
        ));
    }
    selected.insert(loaf.clone(), binding.configuration.clone());
    if !clove.public_headers.contains(&binding.header) {
        return Err(format!(
            "`{}` is not a public header of Clove `{loaf}`; it exposes {}",
            binding.header,
            clove.public_headers.join(", ")
        ));
    }
    let mut resolved = binding.clone();
    resolved.header = clove.root.join(&binding.header).to_string_lossy().into_owned();
    Ok((
        resolved,
        plan.with_clove(&configuration.definitions, &clove.include),
        clove.library.clone(),
    ))
}

/// Resolve a package-declared header before passing its spelling to Clang.
///
/// Checked bindings keep the authored, package-relative header spelling in their public descriptor. The verifier alone
/// needs a concrete file location. Restricting this translation to a header the package declares (the unit's
/// `c_headers`) prevents an arbitrary relative binding path from becoming an ambient include-directory search.
fn resolve_package_owned_c_binding_header(unit: &UnitDescription, binding: &CBindingDescriptor) -> CBindingDescriptor {
    if Path::new(&binding.header).is_absolute() || !unit.c_headers.contains(&binding.header) {
        return binding.clone();
    }
    let mut resolved = binding.clone();
    resolved.header = unit.project_root.join(&binding.header).to_string_lossy().into_owned();
    resolved
}

/// How one unchanged namespace was admitted: by its header, with its interface frame opened on installation, or by its
/// complete record, Body IR included.
enum NamespaceAdmission {
    Header(incan_frontend::checker_records::GraphNamespaceAdmission),
    Record(incan_frontend::checker_records::GraphNamespaceRecord),
}

impl NamespaceAdmission {
    /// The admitted header.
    fn header(&self) -> &incan_frontend::checker_records::GraphNamespaceHeader {
        match self {
            Self::Header(header) => header,
            Self::Record(record) => &record.header,
        }
    }

    /// The admitted declaration surface.
    fn interface(&self) -> &Arc<dyn incan_frontend::checker_records::GraphNamespaceInterface> {
        &self.header().interface
    }
}

/// Whether a module only consumes the stored callable guarantees of the modules it is checked with: a module that
/// declares a module-level `main`, a program's entry, or a test module. It is a consumer in every compilation it is
/// part of, also when another module imports it, so no program or test changes what the library guarantees.
fn consumes_stored_callable_guarantees(module: &ParsedModule) -> bool {
    crate::testing::discovery::is_named_test_file(&module.file_path)
        || module.ast.declarations.iter().any(|declaration| {
            matches!(
                &declaration.node,
                incan_frontend::ast::Declaration::Function(function)
                    if function.name == incan_lang::lang::conventions::ENTRYPOINT_NAME
            )
        })
}
