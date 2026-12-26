//! The authority catalog of an executable unit: the checked capability declarations its launch policy resolves against.

use incan_frontend::typechecker::TypeCheckInfo;
use incan_semantics_core::authority::CapabilityGrantDeclaration;

use super::{BTreeMap, CanonicalSymbolId, CompilationAnalysis, CompilationSession, LibraryManifest, UnitKind};

/// Retain the checked capability declarations needed for policy resolution on executable units.
pub(super) fn executable_capabilities(
    kind: UnitKind,
    modules: &[incan_frontend::parsed_module::ParsedModule],
    analysis: &CompilationAnalysis,
    session: &CompilationSession,
) -> Vec<CapabilityGrantDeclaration> {
    if kind == UnitKind::Library {
        return Vec::new();
    }
    let loaves = session.loaves();
    let runtime_package = incan_lang::lang::stdlib::STDLIB_NAMESPACES
        .iter()
        .find(|entry| entry.name == incan_lang::lang::stdlib::STDLIB_RUNTIME)
        .and_then(|entry| entry.package);
    let runtime = runtime_package.and_then(|package| loaves.manifest(package));
    let manifests = runtime.into_iter().chain(
        loaves
            .provider_operation_entries()
            .map(|entry| entry.artifact.manifest.as_ref()),
    );
    let checked = modules
        .iter()
        .filter_map(|module| analysis.type_info_for_path(&module.file_path));
    catalog_capabilities(manifests, checked, |capability| {
        loaves.capability_declaration(capability)
    })
}

/// The capabilities an executable's catalog names, each once by its identity: those the runtime and every Loaf with
/// provider operations declare, the capability each of their operations requires, those the checked modules declare,
/// and the capability each provider operation of the checked modules requires. An operation reaches the executable
/// through a Loaf's manifest or through the package's own checked sources alike, as a test of the Loaf that declares
/// the capability does; `declaration` reads a required capability's checked declaration from the Loaf that publishes
/// it. A catalog entry grants nothing: it only lets a launch policy name the capability.
fn catalog_capabilities<'a>(
    manifests: impl Iterator<Item = &'a LibraryManifest>,
    checked: impl Iterator<Item = &'a TypeCheckInfo>,
    declaration: impl Fn(&CanonicalSymbolId) -> Option<&'a CapabilityGrantDeclaration>,
) -> Vec<CapabilityGrantDeclaration> {
    let mut selected = BTreeMap::new();
    let mut select = |declared: &CapabilityGrantDeclaration| {
        selected
            .entry(declared.identity.clone())
            .or_insert_with(|| declared.clone());
    };
    for manifest in manifests {
        let provider = &manifest.contract_metadata.provider;
        provider.capability_declarations.iter().for_each(&mut select);
        for operation in &provider.operation_descriptors {
            if let Some(required) = declaration(&operation.required_capability) {
                select(required);
            }
        }
    }
    for info in checked {
        for declared in info.declarations.capabilities.values() {
            select(&declared.grant_declaration(declared.capability.clone()));
        }
        for operation in info.declarations.provider_operations.values() {
            if let Some(required) = declaration(&operation.required_capability) {
                select(required);
            }
        }
    }
    selected.into_values().collect()
}

#[cfg(test)]
#[path = "executable_catalog_tests.rs"]
mod tests;
