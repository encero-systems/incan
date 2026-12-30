//! A provider operation's denial carrier is the standard runtime Loaf's `CapabilityDenied`, matched by the package that
//! declares it: seen from another package, or declared in the runtime Loaf's own unit, as its tests see it. A model
//! of that name that another package declares is not the carrier.

use incan_lang::lang::stdlib;
use incan_semantics_core::body_ir::NominalDeclaration;
use incan_semantics_core::record_identity::RecordPackageIdentity;
use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, SemanticSourceTargetKind, SymbolOrigin};

use crate::provider_calls::is_runtime_model;

/// The scoped name of the standard runtime Loaf.
fn runtime_package() -> String {
    stdlib::HOST_AUTHORITY_PACKAGE.to_owned()
}

/// A `CapabilityDenied` model declared in the source module `runtime.capabilities` of the unit being lowered, whose
/// admitted package is `package`.
fn own_unit_model(package: Option<&str>) -> NominalDeclaration {
    let mut declaration = super::nominal_tables::model(stdlib::CAPABILITY_DENIED_TYPE_NAME, 0);
    declaration.canonical = CanonicalSymbolId::module_declaration(
        vec!["runtime".into(), "capabilities".into()],
        stdlib::CAPABILITY_DENIED_TYPE_NAME,
        SemanticSourceTargetKind::Model,
        HirSourceSpan::new(0, 10),
    );
    declaration.record_package_identity = package.map(|scoped_name| RecordPackageIdentity {
        registry_id: format!("sha256:{}", "0".repeat(64)),
        scoped_name: scoped_name.to_owned(),
    });
    declaration
}

/// A `CapabilityDenied` model that the package `library` publishes, as a consumer of that package sees it.
fn published_model(library: &str) -> NominalDeclaration {
    let mut declaration = own_unit_model(None);
    declaration.canonical.origin = SymbolOrigin::Package {
        library: library.to_owned(),
        module_path: vec!["runtime".into(), "capabilities".into()],
    };
    declaration
}

/// The runtime Loaf's `CapabilityDenied` is the carrier whether the code that names it is outside the Loaf or inside.
#[test]
fn the_runtime_loafs_own_capability_denied_is_the_denial_carrier() {
    let name = stdlib::CAPABILITY_DENIED_TYPE_NAME;
    assert!(is_runtime_model(&published_model(&runtime_package()), name));
    assert!(is_runtime_model(&own_unit_model(Some(&runtime_package())), name));
}

/// A model named `CapabilityDenied` that another package declares, or that a unit with no admitted package declares,
/// is not the carrier: the name alone never selects it.
#[test]
fn a_capability_denied_of_another_package_is_not_the_denial_carrier() {
    let name = stdlib::CAPABILITY_DENIED_TYPE_NAME;
    assert!(!is_runtime_model(&published_model("acme/runtime"), name));
    assert!(!is_runtime_model(&own_unit_model(Some("acme/runtime")), name));
    assert!(!is_runtime_model(&own_unit_model(None), name));
    let mut other_name = own_unit_model(Some(&runtime_package()));
    other_name.canonical.declaration_name = "Denied".into();
    assert!(!is_runtime_model(&other_name, name));
}
