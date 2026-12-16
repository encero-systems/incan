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

/// Public declarations that see the same accepted import bindings keep one checked origin table.
#[test]
fn public_exports_share_their_checked_nominal_origins() -> TestResult {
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

    let exports = crate::library_exports::collect_checked_public_exports(&program, &checker);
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
    let first_origins: &std::collections::BTreeMap<_, _> = &first.identity.type_origins;
    let second_origins: &std::collections::BTreeMap<_, _> = &second.identity.type_origins;
    assert!(std::ptr::eq(first_origins, second_origins));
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
