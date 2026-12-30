use std::sync::Arc;

use super::canonical_remapping_tests::parse;
use super::collect_nominal_type_origins;
use super::rust_reexport_chain_tests::{TestResult, installed, published_root};
use crate::diagnostics::CompileError;
use crate::library_manifest::{
    AliasExport, CanonicalIdentityExport, LibraryManifest, NominalTypeOriginExport, TypeRef,
};
use crate::loaf_index::{LoafIdentity, LoafIndex};
use crate::typechecker::TypeChecker;
use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, SemanticSourceTargetKind, SymbolNamespace, SymbolOrigin};

/// Compare origin sharing through the declared publication bytes used by checked-interface consumers.
fn checked_interface_bytes(export: &crate::library_exports::CheckedNamedExport) -> TestResult<Vec<u8>> {
    let manifest = LibraryManifest::from_checked_exports("consumer", "0.1.0", std::slice::from_ref(export));
    Ok(manifest
        .prepare_loaf_facts(&manifest.publication_header()?, None)?
        .records)
}

/// Public declarations that see the same accepted import bindings keep one checked origin table.
#[test]
fn public_exports_share_their_checked_nominal_origins() -> TestResult {
    // ---- Accepted module bindings ----
    let directory = tempfile::tempdir()?;
    let tokens = installed(
        directory.path(),
        &published_root("tokens", "pub type Token = newtype str\n", LoafIndex::default())?,
    )?;
    let program = parse(
        "from pub::tokens import Token\n\npub def first(value: Token) -> Token:\n    return value\n\npub def second(value: Token) -> Token:\n    return value\n",
    )?;
    let mut checker = TypeChecker::new();
    checker.set_current_package_identity(Some("consumer".to_owned()));
    checker.set_loaves(Arc::new(LoafIndex::new([tokens])?));
    checker
        .check_test_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;

    // ---- Shared exported view ----
    let mut pool = crate::library_exports::CheckedTypeOriginPool::default();
    assert!(
        crate::library_exports::collect_checked_public_exports_with_origin_pool(
            &crate::ast::Program::default(),
            &checker,
            &mut pool,
        )
        .is_empty()
    );
    assert!(pool.is_empty(), "a module without exports must retain no origins");
    let exports =
        crate::library_exports::collect_checked_public_exports_with_origin_pool(&program, &checker, &mut pool);
    let [first, second] = exports.as_slice() else {
        return Err("expected two checked public exports".into());
    };
    assert!(
        first
            .identity
            .type_origins
            .values()
            .any(|origin| { origin.provider.name == "tokens" && origin.canonical.declaration_name == "Token" })
    );
    let first_origins = first.identity.type_origins.as_ref();
    let second_origins = second.identity.type_origins.as_ref();
    assert!(std::ptr::eq(first_origins, second_origins));

    // ---- Eager value and binary replay equivalence ----
    let eager = checker.checked_nominal_type_origins();
    assert_eq!(
        first_origins
            .iter()
            .map(|(name, origin)| (name.clone(), origin.clone()))
            .collect::<std::collections::BTreeMap<_, _>>(),
        eager
    );
    for export in &exports {
        let mut reference = export.clone();
        reference.identity.type_origins = Arc::new(eager.clone().into());
        assert_eq!(export.identity, reference.identity);
        let checked = crate::library_manifest::CheckedExportReplay::from_checked("consumer", "0.1.0", export)?;
        let original = crate::library_manifest::CheckedExportReplay::from_checked("consumer", "0.1.0", &reference)?;
        assert_eq!(checked_interface_bytes(export)?, checked_interface_bytes(&reference)?);
        assert_eq!(checked.to_checked()?.identity, original.to_checked()?.identity);
    }

    // ---- Shared payloads across module snapshots ----
    let name = eager.keys().next().ok_or("missing accepted origin")?.clone();
    let repeated = checker.checked_export_type_origins(&mut pool);
    assert!(
        std::ptr::eq(
            first_origins.get(&name).ok_or("first origin")?,
            repeated.get(&name).ok_or("repeated origin")?,
        ),
        "equal module bindings share the same origin payload"
    );
    let original = checker
        .public_library_type_identities
        .get(&name)
        .ok_or("missing binding")?
        .clone();
    checker
        .public_library_type_identities
        .get_mut(&name)
        .ok_or("missing binding")?
        .selected_provider
        .as_mut()
        .ok_or("missing provider")?
        .digest = "sha256:changed".into();
    let changed = checker.checked_export_type_origins(&mut pool);
    assert_ne!(changed.get(&name), first_origins.get(&name));
    checker.public_library_type_identities.insert(name.clone(), original);
    let restored = checker.checked_export_type_origins(&mut pool);
    assert!(std::ptr::eq(
        first_origins.get(&name).ok_or("first origin")?,
        restored.get(&name).ok_or("restored origin")?,
    ));

    // ---- Retained origins across current binding edits ----
    let identity = checker
        .public_library_type_identities
        .get_mut(&name)
        .ok_or("missing binding")?;
    identity.selected_provider.as_mut().ok_or("missing provider")?.name = "other".into();
    let changed = checker.checked_export_type_origins(&mut pool);
    assert!(changed.get(&name).is_none(), "a mismatched provider is not admitted");
    assert_eq!(first_origins.get(&name), eager.get(&name));
    checker.public_library_type_identities.remove(&name);
    assert!(checker.checked_export_type_origins(&mut pool).get(&name).is_none());
    assert_eq!(first_origins.get(&name), eager.get(&name));
    Ok(())
}

/// Trait projections retain checked owners but do not require nominal layout reconstruction.
#[test]
fn trait_alias_origins_are_not_nominal_layout_requests() -> Result<(), Box<dyn std::error::Error>> {
    let mut manifest = LibraryManifest::new("facade", "0.1.0");
    for (name, kind) in [
        ("Unary", SemanticSourceTargetKind::Trait),
        ("Record", SemanticSourceTargetKind::Model),
    ] {
        let identity = CanonicalSymbolId {
            namespace: SymbolNamespace::OrdinaryLexical,
            origin: SymbolOrigin::Package {
                library: "owner".into(),
                module_path: vec!["contracts".into()],
            },
            declaration_name: name.into(),
            kind,
            scope_discriminant: None,
            declaration_span: HirSourceSpan::new(1, 2),
        };
        manifest.exports.aliases.push(AliasExport {
            name: name.into(),
            target_path: vec!["owner".into(), name.into()],
            projected_function: None,
            projected_type: Some(TypeRef::Named {
                name: name.into(),
                origin: Some(NominalTypeOriginExport {
                    provider: LoafIdentity {
                        name: "owner".into(),
                        version: "0.1.0".into(),
                        digest: "sha256:test".into(),
                        feature_projection: Default::default(),
                    },
                    canonical: CanonicalIdentityExport::from_canonical("facade", &identity)
                        .ok_or("missing checked identity")?,
                }),
            }),
        });
    }
    let origins = collect_nominal_type_origins(&manifest);
    assert_eq!(origins.len(), 1, "a checked trait is not a nominal layout request");
    assert!(
        origins
            .values()
            .all(|origin| origin.canonical.declaration_name == "Record")
    );
    assert_eq!(manifest.exports.aliases.len(), 2);
    Ok(())
}

/// Check a consumer that imports the reader while its method's qualified return type belongs to a third Loaf.
fn returned_nominal_diagnostics(expressions: &str) -> TestResult<Vec<CompileError>> {
    let directory = tempfile::tempdir()?;
    let token_source = r#"
pub type Token = newtype str:
    pub def text(self) -> str:
        return self.0

    def __add__(self, suffix: str) -> Token:
        return Token(self.0 + suffix)
"#;
    let reader_source = r#"
import pub::tokens as tokens
from pub::tokens import Token

pub model Reader:
    pub value: str

    pub def token(self) -> tokens.Token:
        return Token(self.value)
"#;
    let tokens = installed(
        directory.path(),
        &published_root("tokens", token_source, LoafIndex::default())?,
    )?;
    let reader = installed(
        directory.path(),
        &published_root("reader", reader_source, LoafIndex::new([tokens.clone()])?)?,
    )?;
    let program = parse(&format!("from pub::reader import Reader\n\n{expressions}"))?;
    let mut checker = TypeChecker::new();
    checker.set_loaves(Arc::new(LoafIndex::new([reader, tokens])?));
    Ok(checker.check_test_program(&program).err().unwrap_or_default())
}

/// The returned newtype has its declared slot and an absent field is diagnosed on the declaration.
#[test]
fn returned_nominal_field_uses_its_declaration() -> TestResult {
    let diagnostics = returned_nominal_diagnostics("def read() -> str:\n    return Reader(value=\"a\").token().0\n")?;
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let diagnostics =
        returned_nominal_diagnostics("def read() -> None:\n    println(Reader(value=\"a\").token().missing)\n")?;
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert_eq!(diagnostics[0].message, "Type 'Token' has no field 'missing'");
    Ok(())
}

/// A checked returned nominal is a closed method receiver even when its type has no consumer binding.
#[test]
fn returned_nominal_method_uses_its_declaration() -> TestResult {
    let diagnostics =
        returned_nominal_diagnostics("def read() -> str:\n    return Reader(value=\"a\").token().text()\n")?;
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let diagnostics = returned_nominal_diagnostics("def read() -> None:\n    Reader(value=\"a\").token().missing()\n")?;
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert_eq!(diagnostics[0].message, "Type 'Token' has no method 'missing(...)'");
    Ok(())
}

/// Operator lookup uses the returned nominal's declaration and retains the operator's nominal result.
#[test]
fn returned_nominal_operator_uses_its_declaration() -> TestResult {
    let diagnostics =
        returned_nominal_diagnostics("def read() -> str:\n    return (Reader(value=\"a\").token() + \"b\").0\n")?;
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    Ok(())
}
