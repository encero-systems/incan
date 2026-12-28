//! Capture source-owned namespaces and their package requirements before transient checker facts retire.

use std::sync::Arc;

use incan_frontend::checker_records::GraphNamespaceInterface;
use incan_frontend::package_paths::{PackagePathBook, PackageRows};
use incan_frontend::parsed_module::ParsedModule;
use incan_frontend::typechecker::TypeChecker;

use super::super::namespace_crumb;
use super::{GraphBodyOutput, PARTIAL_FALLBACK, PendingBodyFallback, PendingNamespaceValue};

impl GraphBodyOutput {
    /// Capture one project-owned module while keeping dependency modules as inputs rather than publication owners.
    ///
    /// Analysis visits authored modules and dependency modules together. Only paths beneath `project_root` belong to
    /// this publication; a dependency's checked bodies remain authenticated dependency facts and must never make a
    /// successful project build fail.
    pub(super) fn capture(
        &mut self,
        module: &ParsedModule,
        checker: &TypeChecker,
        provider: Option<&incan_frontend::typechecker::ModuleDependencyInterface>,
        dependencies: &[String],
        source_package: Option<&str>,
        publication: Option<Arc<incan_frontend::library_publication::ModulePublication>>,
    ) -> Result<(), String> {
        let Some(module_path) = crate::frontend::source_keys::source_key(&self.project_root, &module.file_path) else {
            return Ok(());
        };
        if let Some(closures) = &mut self.import_closures {
            let related = if self.library_owner_census {
                Vec::new()
            } else {
                dependencies.to_vec()
            };
            closures.insert(module_path.clone(), related);
        }
        if !self.library_owner_census
            && (provider.is_some() || publication.is_some())
            && let Some(mut interface) = match provider
                .and_then(|provider| provider.checked_rows())
                .filter(|rows| rows.module_path() == module.path_segments.as_slice())
            {
                // The seal already collected these rows and built the provider from them.
                Some(rows) => rows.as_ref().clone().with_publication(&module.ast, publication)?,
                None => incan_frontend::typechecker::CheckedNamespaceInterface::from_checked_with_publication(
                    &module.name,
                    &module.path_segments,
                    &module.ast,
                    checker,
                    publication,
                )?,
            }
        {
            if let Some(provider) = provider {
                interface.bind_provider_carriers(provider)?;
            }
            let member_owners = interface.lowering_member_owners();
            // One writer names this module's package declarations: its stored interface's, and through the book every
            // member its Body IR values name after the checker is gone.
            let writer = checker.package_path_writer();
            let (published_interface, semantic_interface, identity_proof, interface_owner, pending_interface) =
                if interface.publication().is_some() {
                    let interface = Arc::new(interface);
                    (
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                        Arc::clone(&interface) as Arc<dyn GraphNamespaceInterface>,
                        Some(interface),
                    )
                } else {
                    let (published, package_interfaces) =
                        namespace_crumb::publish_stored(&interface, checker, &writer, source_package)?;
                    let (proof, owner) = namespace_crumb::remember_published(
                        &module_path,
                        &published.interface,
                        interface,
                        package_interfaces,
                        !self.library_owner_census,
                    )?;
                    (published.interface, published.semantic_interface, proof, owner, None)
                };
            let package_roots = incan_driver::body_ir::checked_package_roots(
                &[(module.path_segments.as_slice(), checker.type_info())],
                source_package,
            )
            .into_iter()
            .collect();
            let book = self
                .book
                .get_or_insert_with(|| PackagePathBook::new(Arc::clone(&checker.loaves)));
            writer.record_all(book);
            if let Some(package) = source_package {
                self.own_library.get_or_insert_with(|| package.to_owned());
            }
            self.namespaces.push(PendingNamespaceValue {
                invalid_exit_status: checker.type_info().declarations.invalid_exit_status,
                package_roots,
                interface_owner: Some(interface_owner),
                pending_interface,
                restored_publication: false,
                settled_inputs: Vec::new(),
                module: module_path.clone(),
                identity_proof,
                warnings: checker.warnings().into(),
                stored_callable_evidence: Arc::new(checker.type_info().stored_callable_evidence().clone()),
                interface: published_interface,
                semantic_interface,
                member_owners,
                member_witnesses: Vec::new(),
                call_reads: Vec::new(),
                call_contracts: None,
                body_ir: Vec::new(),
                executable_items: Vec::new(),
                executable_scopes: Vec::new(),
                preparation: None,
                dependencies: dependencies.to_vec(),
                lowering_inputs: Vec::new(),
                rows: PackageRows::default(),
                tables: None,
            });
        }
        self.capture_owner_outputs(module, checker, &module_path)?;
        self.capture_partials(module, &module_path);
        Ok(())
    }

    /// Retain the derived contribution with its admitted namespace for publication after native preparation.
    /// Existing Body IR is attached by the ordinary publication path; no declaration or body is checked again.
    pub(in crate::frontend) fn capture_restored_publication(
        &mut self,
        header: &incan_frontend::checker_records::GraphNamespaceHeader,
        interface: incan_frontend::typechecker::CheckedNamespaceInterface,
        dependencies: &[String],
        package: &str,
    ) {
        if self.path.is_none() {
            return;
        }
        self.own_library.get_or_insert_with(|| package.to_owned());
        if let Some(closures) = &mut self.import_closures {
            closures.insert(header.source.clone(), dependencies.to_vec());
        }
        let member_owners = interface.lowering_member_owners();
        let interface = Arc::new(interface);
        self.namespaces.push(PendingNamespaceValue {
            invalid_exit_status: header.invalid_exit_status,
            package_roots: header.current_package_roots().to_vec(),
            interface_owner: Some(Arc::clone(&interface) as Arc<dyn GraphNamespaceInterface>),
            pending_interface: Some(interface),
            restored_publication: true,
            settled_inputs: Vec::new(),
            module: header.source.clone(),
            identity_proof: Vec::new(),
            warnings: header.current_warnings().into(),
            stored_callable_evidence: Arc::clone(&header.stored_callable_evidence),
            interface: Vec::new(),
            semantic_interface: Vec::new(),
            member_owners,
            member_witnesses: Vec::new(),
            call_reads: Vec::new(),
            call_contracts: None,
            body_ir: Vec::new(),
            executable_items: Vec::new(),
            executable_scopes: Vec::new(),
            preparation: None,
            dependencies: dependencies.to_vec(),
            lowering_inputs: Vec::new(),
            rows: PackageRows::default(),
            tables: None,
        });
    }

    /// A top-level partial has no checked owner record of its own. Its module's namespace witnesses the generated
    /// function, so retain an explicit fallback that asks the next request to check it from source.
    fn capture_partials(&mut self, module: &ParsedModule, module_path: &str) {
        for declaration in &module.ast.declarations {
            if let incan_frontend::ast::Declaration::Partial(partial) = &declaration.node {
                self.fallbacks.push(PendingBodyFallback {
                    module: module_path.to_owned(),
                    name: partial.name.clone(),
                    identity: None,
                    reason: PARTIAL_FALLBACK.into(),
                    artifact_refusals: Vec::new(),
                    dependency_reads: Vec::new(),
                });
            }
        }
    }
}
