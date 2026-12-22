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
    checker.cached_pub_libraries.insert("compiled".into(), ());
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

/// Replay a provider chain whose link inventory visits the consumer before its target. Each pass over that
/// order can only fill one more alias, but the selected declaration is independent of the order links were stored.
#[test]
fn restored_provider_settles_long_source_facades() -> Result<(), Box<dyn std::error::Error>> {
    use crate::ast::{ImportPath, Span};
    use crate::symbols::{ResolvedType, SymbolKind, VariableInfo};
    use crate::typechecker::DependencyMemberReexport;
    use incan_semantics_core::SymbolOrigin;
    use std::collections::HashMap;

    let mut checker = TypeChecker::new();
    for index in 0..24 {
        let module = format!("facade{index}");
        checker.dependency_member_symbols.insert(module.clone(), Arc::default());
        checker.dependency_member_reexports.insert(module, Arc::default());
    }
    let modules = checker.dependency_member_reexports.keys().cloned().collect::<Vec<_>>();
    let head = modules.first().ok_or("missing source facade head")?;
    for (module, target) in modules
        .iter()
        .zip(modules.iter().skip(1).map(String::as_str).chain(["provider"]))
    {
        let links = checker
            .dependency_member_reexports
            .get_mut(module)
            .ok_or("missing facade")?;
        Arc::make_mut(links).insert(
            "value".into(),
            DependencyMemberReexport {
                target_module: ImportPath::simple(vec![target.into()]),
                target_name: "value".into(),
                declaration_origin: SymbolOrigin::Module(vec![module.clone()]),
                declaration_span: Span::new(0, 10),
            },
        );
    }
    checker.dependency_member_symbols.insert(
        "provider".into(),
        Arc::new(HashMap::from([(
            "value".to_owned(),
            SymbolKind::Variable(VariableInfo {
                ty: ResolvedType::Int,
                is_mutable: false,
                is_used: false,
            }),
        )])),
    );

    checker.refresh_installed_dependency_reexports();
    let result = checker.dependency_member_symbol_for_path(&ImportPath::simple(vec![head.clone()]), "value");
    assert!(matches!(result, Some(SymbolKind::Variable(info)) if info.ty == ResolvedType::Int));
    Ok(())
}
