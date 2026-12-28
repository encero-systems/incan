//! Source-owned publication facts that travel with a checked namespace.

use std::collections::BTreeSet;
use std::sync::Arc;

use crate::api_metadata::CheckedApiMetadata;
use crate::library_exports::CheckedNamedExport;
use crate::library_manifest::MadePrivateTypeExport;
use crate::registry_metadata::CheckedRegistryMetadataModule;
use crate::typechecker::{CapabilityDeclarationInfo, ProviderOperationDeclarationInfo};

mod namespace_inputs;
pub(crate) use namespace_inputs::NamespacePublicationInputs;
pub(crate) use namespace_inputs::{NamespaceEntryBinding, NamespaceEntryInputs};

/// A module's complete contribution to its declaring library, before package-wide projection and settlement.
///
/// This is checked declaration data, never a checker snapshot. Native paths are successful queries against the
/// namespace's admitted native dependency context; publication resolves them through that same context. The
/// enclosing namespace owns source, dependency-interface and compiler/settings validity for every field.
#[derive(Clone, Debug)]
pub struct ModulePublication {
    /// Declaring package, checked again when admitting a stored contribution.
    pub package: String,
    /// Exact authored module path, including synthetic module components.
    pub module_path: Vec<String>,
    /// Public export shapes with their defaults, canonical owners and accepted foreign type origins.
    pub exports: Arc<[CheckedNamedExport]>,
    /// One accepted foreign-origin table shared by every export, encoded once for the complete module.
    pub export_origins: Arc<crate::library_exports::CheckedTypeOrigins>,
    /// Public API before package-wide alias projection and stored-callable settlement.
    pub api: CheckedApiMetadata,
    /// Public import aliases under the module's registry publication path.
    pub aliases: CheckedApiMetadata,
    /// Checked registry definitions and entries, including non-public inspection facts.
    pub registries: CheckedRegistryMetadataModule,
    /// Closed registry value types, aligned with entries; the portable registry projection omits these source facts.
    pub registry_types: Vec<Option<Arc<incan_semantics_core::registry_value_types::RegistryValueTypes>>>,
    /// Migration refusals under the module's published path.
    pub made_private_types: Vec<MadePrivateTypeExport>,
    /// Resolved provider operations before package identity projection.
    pub operations: Vec<ProviderOperationDeclarationInfo>,
    /// Resolved public capability declarations before package identity projection.
    pub capabilities: Vec<CapabilityDeclarationInfo>,
    /// Successful native queries plus explicit native import paths.
    pub native_queries: BTreeSet<String>,
    /// Physically admitted source owners' native frame meanings, completed by the same native publication.
    pub native_meanings: Vec<(
        incan_semantics_core::CompilerNodeId,
        Arc<incan_semantics_core::executable_representation::PreparedNativeMeaning>,
    )>,
    /// Explicit public native imports, whose trait and standard-library facts must be retained.
    pub public_native: BTreeSet<String>,
    /// The module's program entry, its module-level `main` with or without `pub`, declared as a public function is.
    /// It is no public export; a project's shared library lists it for the programs of its own package.
    pub program_entry: Option<crate::library_manifest::ProgramEntryExport>,
}

impl ModulePublication {
    /// Refuse crossed module fields and misaligned registry evidence before publication or admission.
    pub fn validate(&self) -> Result<(), String> {
        if self.package.is_empty()
            || self.api.module_path != self.module_path
            || self.registry_types.len() != self.registries.entries.len()
            || !self.public_native.is_subset(&self.native_queries)
            || self.exports.iter().any(|export| {
                !Arc::ptr_eq(&export.identity.type_origins, &self.export_origins)
                    && export.identity.type_origins != self.export_origins
            })
            || self
                .operations
                .windows(2)
                .any(|pair| pair[0].operation >= pair[1].operation)
            || self
                .capabilities
                .windows(2)
                .any(|pair| pair[0].capability >= pair[1].capability)
            || self.native_meanings.windows(2).any(|pair| pair[0].0 >= pair[1].0)
            || self
                .program_entry
                .as_ref()
                .is_some_and(|entry| entry.module_path != self.module_path)
        {
            return Err("checked namespace publication has inconsistent module facts".into());
        }
        Ok(())
    }
}
