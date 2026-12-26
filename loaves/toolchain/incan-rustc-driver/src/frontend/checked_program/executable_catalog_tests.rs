//! An executable's catalog names the capability every provider operation compiled into it requires.

use std::collections::BTreeMap;

use incan_frontend::typechecker::{ProviderOperationDeclarationInfo, TypeCheckInfo};
use incan_semantics_core::authority::CapabilityGrantDeclaration;
use incan_semantics_core::{HirSourceSpan, SemanticSourceTargetKind, SymbolNamespace, SymbolOrigin};

use super::{CanonicalSymbolId, catalog_capabilities};

/// A module-level declaration of the package `cap_probe`.
fn declared(name: &str, kind: SemanticSourceTargetKind, start: usize) -> CanonicalSymbolId {
    CanonicalSymbolId {
        namespace: SymbolNamespace::OrdinaryLexical,
        origin: SymbolOrigin::Package {
            library: "cap_probe".to_owned(),
            module_path: vec!["lib".to_owned()],
        },
        declaration_name: name.to_owned(),
        kind,
        scope_discriminant: None,
        declaration_span: HirSourceSpan {
            start,
            end: start + 1,
            expansion: None,
        },
    }
}

/// A test of the package that declares a capability declares a provider operation requiring it in its own checked
/// source. No Loaf manifest carries that operation, and the catalog still names the capability, read from the Loaf
/// that publishes it; a capability no operation requires is not added.
#[test]
fn a_provider_operation_of_the_checked_sources_names_its_capability() {
    let touch = declared("touch", SemanticSourceTargetKind::Capability, 10);
    let unused = declared("unused", SemanticSourceTargetKind::Capability, 20);
    let operation = declared("touched", SemanticSourceTargetKind::Function, 30);
    let published = [touch.clone(), unused].map(|identity| CapabilityGrantDeclaration {
        identity,
        scope: BTreeMap::new(),
    });
    let mut info = TypeCheckInfo::default();
    info.declarations.provider_operations.insert(
        operation.clone(),
        ProviderOperationDeclarationInfo {
            operation,
            required_capability: touch.clone(),
            runtime_requirements: Vec::new(),
        },
    );
    let catalog = catalog_capabilities(std::iter::empty(), std::iter::once(&info), |capability| {
        published.iter().find(|declared| &declared.identity == capability)
    });
    let named: Vec<&CanonicalSymbolId> = catalog.iter().map(|declared| &declared.identity).collect();
    assert_eq!(named, vec![&touch], "the catalog names {named:?}");
}
