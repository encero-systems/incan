//! A checked namespace reused after its dependency Loaf was rebuilt by an edit elsewhere admits its compiled types
//! under the provider instance this build selects, so they compare with the consumer's own imports (#3581).

use std::collections::BTreeSet;
use std::sync::Arc;

use incan_semantics_core::CanonicalSymbolId;

use super::CheckedNamespaceInterface;
use crate::api_metadata::{
    CHECKED_API_METADATA_SCHEMA_VERSION, CheckedApiMetadataPackage, collect_checked_api_metadata,
    materialize_checked_api_public_namespaces,
};
use crate::library_exports::collect_checked_public_exports;
use crate::library_manifest::LibraryManifest;
use crate::loaf_index::{LoafIdentity, LoafIndex};
use crate::typechecker::{PublicLibraryTypeIdentity, TypeChecker};

/// The Loaf `compiled`, whose module `values` publishes the model `Packet`, as an index of this build would hold it,
/// and the package identity of `Packet` its identity graph publishes.
fn rebuilt_loaf(directory: &std::path::Path) -> Result<(LoafIndex, CanonicalSymbolId), Box<dyn std::error::Error>> {
    let path = vec!["values".to_owned()];
    let source = "pub model Packet:\n    value: int\n";
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let declarations = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut provider = TypeChecker::new();
    provider.set_current_package_identity(Some("compiled".into()));
    provider.set_current_module_path(Some(path.clone()));
    provider
        .check_test_program(&declarations)
        .map_err(|errors| format!("{errors:?}"))?;
    let exports = collect_checked_public_exports(&declarations, &provider);
    let mut api = CheckedApiMetadataPackage {
        schema_version: CHECKED_API_METADATA_SCHEMA_VERSION,
        package: None,
        modules: vec![collect_checked_api_metadata(&declarations, &provider, path.clone())],
        callable_api: Vec::new(),
        public_namespaces: Vec::new(),
    };
    materialize_checked_api_public_namespaces(&mut api)?;
    let mut manifest = LibraryManifest::new("compiled", "1.0.0");
    manifest
        .contract_metadata
        .identity_graph
        .extend_checked_api_exports("compiled", &api, &[(path, exports)])?;
    manifest.contract_metadata.api = Some(api);
    let packet = manifest
        .contract_metadata
        .identity_graph
        .exports
        .iter()
        .find(|export| export.public_name == "Packet")
        .and_then(|export| export.canonical.as_ref()?.hydrate())
        .ok_or("the identity graph publishes no `Packet`")?;
    manifest.write_checked_interface(&directory.join("compiled.incnlib"))?;
    Ok((
        LoafIndex::new([LoafIndex::dependency("compiled", "compiled", directory)?])?,
        packet,
    ))
}

/// A record checked against an earlier instance of `compiled` reopens with that instance and is rebound to the one this
/// build's index selects; with nothing to rebind, the same tables are shared.
#[test]
fn a_reopened_namespace_admits_compiled_types_under_this_builds_instance() -> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let (index, packet) = rebuilt_loaf(directory.path())?;
    let current = index
        .entry("compiled")
        .ok_or("the index holds no `compiled`")?
        .artifact
        .identity
        .clone();
    let earlier = LoafIdentity {
        name: "compiled".into(),
        version: "1.0.0".into(),
        digest: "f".repeat(64),
        feature_projection: BTreeSet::new(),
    };
    assert_ne!(earlier, current);

    let source = "pub def value() -> int:\n    return 7\n";
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let path = vec!["facade".to_owned()];
    let mut checker = TypeChecker::new();
    checker.set_current_module_path(Some(path.clone()));
    checker
        .check_test_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;
    let key = "pub::compiled::values::Packet";
    checker.public_library_type_identities.insert(
        key.into(),
        PublicLibraryTypeIdentity {
            dependency_key: "compiled".into(),
            source_path: vec!["values".into(), "Packet".into()],
            canonical: Some(packet),
            selected_provider: Some(earlier.clone()),
        },
    );
    checker.cached_pub_libraries.insert("compiled".into());
    let recorded = CheckedNamespaceInterface::from_checked("facade", &path, &program, &checker)?
        .ok_or("the facade namespace was not captured")?;
    let reopened = CheckedNamespaceInterface::from_wire_value(recorded.wire_value()?)?.installable()?;
    assert_eq!(
        reopened.public_library_type_identities[key].selected_provider,
        Some(earlier)
    );

    let rebound = reopened.rebound_to(&index);
    assert_eq!(
        rebound.public_library_type_identities[key].selected_provider,
        Some(current)
    );
    assert!(Arc::ptr_eq(&rebound.rebound_to(&index), &rebound));
    assert!(Arc::ptr_eq(&reopened.rebound_to(&LoafIndex::default()), &reopened));
    Ok(())
}
