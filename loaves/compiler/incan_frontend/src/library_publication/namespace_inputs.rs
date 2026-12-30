//! Retain admitted declaration inputs; project a library contribution only when a library consumer asks for it.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::api_metadata::CheckedApiMetadata;
use crate::ast::{Declaration, ImportKind, Program, Visibility};
use crate::library_exports::{CheckedNamedExport, CheckedTypeOrigins};
use crate::typechecker::{ProviderOperationDeclarationInfo, RegistryArtifacts, TypeChecker};

#[path = "namespace_inputs/api.rs"]
mod api;

/// The declaration facts a consumer interface alone cannot recover. Export collection already produced `exports`
/// while constructing the namespace API; retaining that buffer does not run its producer again. Registry inputs
/// remain checked source facts, rather than a package-facing registry projection. No expression or statement state
/// belongs here. The namespace's source, dependencies and compiler profile govern this record too.
#[derive(Clone, Debug)]
pub(crate) struct NamespacePublicationInputs {
    pub(crate) exports: Arc<[CheckedNamedExport]>,
    pub(crate) private_aliases: Vec<(usize, crate::api_metadata::ApiAlias)>,
    pub(crate) export_origins: Arc<CheckedTypeOrigins>,
    pub(crate) registry: RegistryArtifacts,
    pub(crate) operations: BTreeMap<incan_semantics_core::CanonicalSymbolId, ProviderOperationDeclarationInfo>,
    pub(crate) generated_members: BTreeSet<incan_semantics_core::CanonicalSymbolId>,
    pub(crate) native_queries: BTreeSet<String>,
    pub(crate) entry: Option<NamespaceEntryInputs>,
}

/// The private `main` signature is absent from the public namespace API. Keep the existing binding and symbol,
/// rather than projecting a library entry in every program request.
#[derive(Clone, Debug)]
pub(crate) struct NamespaceEntryInputs {
    pub(crate) binding: crate::typechecker::FunctionBindingInfo,
    pub(crate) function: NamespaceEntryBinding,
    /// The producer's optional declaration fact, retained unchanged rather than recomputed in the package reader.
    pub(crate) source_identity: Option<incan_semantics_core::stable_identity::StableDeclarationId>,
    pub(crate) ownership: Option<crate::ownership_metadata::CheckedOwnershipContract>,
    pub(crate) span: crate::ast::Span,
    pub(crate) invalid_exit_status: Option<i64>,
}

/// The checked entry binding before any library-facing callable projection.
#[derive(Clone, Debug)]
pub(crate) enum NamespaceEntryBinding {
    /// An ordinary function or the selected overload at its authored span.
    Function(crate::symbols::FunctionInfo),
    /// A declaration whose module binding is the checked result of applying decorators.
    Decorated(crate::typechecker::DecoratedFunctionBindingInfo),
}

impl NamespaceEntryInputs {
    /// Retain the completed entry binding and its producer-owned source identity during the existing API walk. The
    /// sparse publication reader cannot reconstruct that identity from a package-facing binding.
    fn capture(span: crate::ast::Span, checker: &TypeChecker) -> Option<Self> {
        let binding = checker.type_info().declarations.function_bindings_by_span.get(&span)?;
        let symbol = checker.lookup_symbol(incan_lang::lang::conventions::ENTRYPOINT_NAME)?;
        let mut function = match &symbol.kind {
            crate::symbols::SymbolKind::Function(function) => NamespaceEntryBinding::Function(function.clone()),
            crate::symbols::SymbolKind::FunctionOverloads(overloads) => {
                NamespaceEntryBinding::Function(overloads.iter().find(|overload| overload.span == span)?.info.clone())
            }
            crate::symbols::SymbolKind::Variable(_) => NamespaceEntryBinding::Decorated(
                checker
                    .type_info()
                    .declarations
                    .decorated_function_bindings_by_span
                    .get(&span)?
                    .clone(),
            ),
            _ => return None,
        };
        let (params, bounds) = match &mut function {
            NamespaceEntryBinding::Function(info) => (&info.type_params, &mut info.type_param_bound_details),
            NamespaceEntryBinding::Decorated(info) => (&info.type_params, &mut info.type_param_bound_details),
        };
        for param in params {
            let inferred = checker.inferred_type_param_bounds(incan_lang::lang::conventions::ENTRYPOINT_NAME, param);
            if !inferred.is_empty() {
                bounds.entry(param.clone()).or_default().extend_from_slice(inferred);
            }
        }
        Some(NamespaceEntryInputs {
            source_identity: binding
                .identity
                .as_ref()
                .and_then(|owner| checker.type_info().declarations.source_identities.get(owner))
                .cloned(),
            ownership: binding
                .identity
                .as_ref()
                .and_then(|owner| checker.type_info().declarations.ownership_contracts.get(owner))
                .cloned(),
            binding: binding.clone(),
            function,
            span,
            invalid_exit_status: checker.type_info().declarations.invalid_exit_status,
        })
    }
}

impl NamespacePublicationInputs {
    /// Retain the completed declaration products without constructing or admitting a library contribution.
    /// Immutable export-origin payloads are shared; source registry facts own their retained rows.
    pub(crate) fn capture(
        entry: Option<crate::ast::Span>,
        checker: &TypeChecker,
        exports: Vec<CheckedNamedExport>,
        private_aliases: Vec<(usize, crate::api_metadata::ApiAlias)>,
    ) -> Self {
        let export_origins = exports
            .first()
            .map(|export| Arc::clone(&export.identity.type_origins))
            .unwrap_or_default();
        let registry = &checker.type_info().registry;
        let generated_members = checker
            .type_info()
            .calls
            .compiler_generated_member_identities
            .keys()
            .cloned()
            .collect();
        Self {
            exports: exports.into(),
            private_aliases,
            export_origins,
            generated_members,
            registry: RegistryArtifacts {
                definitions: registry.definitions.clone(),
                descriptions: registry.descriptions.clone(),
                explicit_entries: registry.explicit_entries.clone(),
                ..RegistryArtifacts::default()
            },
            operations: checker
                .type_info()
                .declarations
                .provider_operations
                .iter()
                .map(|(owner, operation)| (owner.clone(), operation.clone()))
                .collect(),
            native_queries: checker.observed_rust_metadata_queries(),
            entry: entry.and_then(|span| NamespaceEntryInputs::capture(span, checker)),
        }
    }

    /// Project retained facts under the declaring package and the selected entry's registry path. Source syntax
    /// supplies only authored imports and migration annotations; its exact revision is admitted by the namespace.
    /// Nothing here checks declarations, evaluates a body or recomputes the producer's entry identity.
    pub(crate) fn project(
        &self,
        api: CheckedApiMetadata,
        program: &Program,
        package: &str,
        registry_path: Vec<String>,
        published_path: &[String],
        entry_reader: impl FnOnce() -> Result<TypeChecker, String>,
    ) -> Result<super::ModulePublication, String> {
        // ---- Checked registry and native import declarations ----
        let registries =
            crate::registry_metadata::collect_registry_artifacts(&self.registry, registry_path.clone(), package);
        let registry_types = registries
            .entries
            .iter()
            .map(|entry| entry.owner_types.clone())
            .collect();
        let mut native_queries = self.native_queries.clone();
        let mut public_native = BTreeSet::new();
        for declaration in &program.declarations {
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
        // ---- Optional private program entry ----
        let program_entry = if let Some(entry) = &self.entry {
            let mut reader = entry_reader()?;
            reader.symbols.define_import_binding(
                crate::symbols::Symbol {
                    name: incan_lang::lang::conventions::ENTRYPOINT_NAME.to_owned(),
                    kind: match &entry.function {
                        NamespaceEntryBinding::Function(info) => crate::symbols::SymbolKind::Function(info.clone()),
                        NamespaceEntryBinding::Decorated(info) => {
                            reader
                                .type_info
                                .declarations
                                .decorated_function_bindings_by_span
                                .insert(entry.span, info.clone());
                            crate::symbols::SymbolKind::Variable(crate::symbols::VariableInfo {
                                ty: info.ty.clone(),
                                is_mutable: false,
                                is_used: true,
                            })
                        }
                    },
                    span: entry.span,
                    scope: 0,
                },
                entry.binding.identity.clone(),
            );
            reader
                .type_info
                .declarations
                .function_bindings_by_span
                .insert(entry.span, entry.binding.clone());
            reader.type_info.declarations.invalid_exit_status = entry.invalid_exit_status;
            if let (Some(owner), Some(identity)) = (&entry.binding.identity, &entry.source_identity) {
                reader
                    .type_info
                    .declarations
                    .source_identities
                    .insert(owner.clone(), identity.clone());
            }
            if let (Some(owner), Some(contract)) = (&entry.binding.identity, &entry.ownership) {
                reader
                    .type_info
                    .declarations
                    .ownership_contracts
                    .insert(owner.clone(), contract.clone());
            }
            crate::api_metadata::checked_program_entry(program, &reader, package, api.module_path.clone())
        } else {
            None
        };
        // ---- Public API and contribution ----
        let contribution = super::ModulePublication {
            package: package.to_owned(),
            module_path: api.module_path.clone(),
            exports: Arc::clone(&self.exports),
            export_origins: Arc::clone(&self.export_origins),
            api,
            aliases: crate::api_metadata::collect_checked_api_alias_metadata(program, registry_path),
            registries,
            registry_types,
            made_private_types: crate::library_exports::collect_checked_made_private_types(program, published_path),
            operations: self.operations.values().cloned().collect(),
            capabilities: Vec::new(),
            native_queries,
            public_native,
            program_entry,
        };
        contribution.validate()?;
        Ok(contribution)
    }
}
