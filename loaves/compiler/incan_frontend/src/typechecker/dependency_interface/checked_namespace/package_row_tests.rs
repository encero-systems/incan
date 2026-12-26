//! A stored namespace names each package declaration by its path, and is restored with the identity the library
//! declares there now.

use incan_semantics_core::stable_identity::package_path::PackageDeclarationPath;
use incan_semantics_core::{HirSourceSpan, SemanticSourceTargetKind, SymbolOrigin};

use super::wire::{self, NamespaceCell, Project};
use super::{CanonicalSymbolId, CheckedNamespaceInterface, TypeChecker};
use crate::package_paths::PackagePathRefusal;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// A checked namespace whose one export names a package function declared at `span`.
fn facade(span: HirSourceSpan) -> TestResult<CheckedNamespaceInterface> {
    let source = "pub from rust::std::process import id as process_id\n";
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let module_path = vec!["helpers".to_owned()];
    let mut checker = TypeChecker::new();
    checker.set_current_module_path(Some(module_path.clone()));
    checker
        .check_test_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;
    let mut facade = CheckedNamespaceInterface::from_checked("helpers", &module_path, &program, &checker)?
        .ok_or("expected a retained namespace")?;
    let identity = facade
        .identities
        .get_mut("process_id")
        .ok_or("missing alias identity")?;
    identity.kind = SemanticSourceTargetKind::Function;
    identity.origin = SymbolOrigin::Package {
        library: "remote".into(),
        module_path: vec!["origin".into()],
    };
    identity.scope_discriminant = None;
    identity.declaration_span = span;
    Ok(facade)
}

/// The package function's path, as a writer names it.
fn path(identity: &CanonicalSymbolId) -> Result<PackageDeclarationPath, PackagePathRefusal> {
    PackageDeclarationPath::top_level(identity, None).ok_or(PackagePathRefusal::NotPackage)
}

/// A library that declares every path's function at `span` now.
fn declared_at(
    span: HirSourceSpan,
) -> impl Fn(&PackageDeclarationPath) -> Result<CanonicalSymbolId, PackagePathRefusal> {
    move |path| {
        let declaration = path.declaration();
        Ok(CanonicalSymbolId {
            namespace: declaration.namespace,
            origin: declaration.origin.clone(),
            declaration_name: declaration.declaration_name.clone(),
            kind: declaration.kind.clone(),
            scope_discriminant: None,
            declaration_span: span,
        })
    }
}

/// The stored form leaves the package declaration's span out: the namespace stored before its library moved the
/// declaration is the namespace stored after, and it is restored at the declaration's current span.
#[test]
fn a_stored_namespace_names_a_moved_package_declaration_at_its_current_span() -> TestResult {
    let placed = HirSourceSpan::new(10, 40);
    let moved = HirSourceSpan::new(90, 120);
    let before = facade(placed)?.stored_wire_value(path)?.0;
    let (after, libraries) = facade(moved)?.stored_wire_value(path)?;
    assert_eq!(before, after);
    assert_eq!(libraries, std::collections::BTreeSet::from(["remote".to_owned()]));
    let restored = CheckedNamespaceInterface::from_stored_wire_value(before, declared_at(moved))?;
    assert_eq!(
        restored.identities["process_id"],
        facade(moved)?.identities["process_id"]
    );
    Ok(())
}

/// A row is only ever read inside the restore of its own table: read as an ordinary namespace, or as a source span, it
/// is refused.
#[test]
fn a_package_path_row_outside_its_table_is_refused() -> TestResult {
    let stored = facade(HirSourceSpan::new(10, 40))?.stored_wire_value(path)?.0;
    let NamespaceCell::Record(mut fields) = stored.clone() else {
        return Err("a namespace root is a record".into());
    };
    let table = fields.len() - 1;
    fields.remove(table);
    assert!(CheckedNamespaceInterface::from_wire_value(NamespaceCell::Record(fields)).is_err());
    assert!(CheckedNamespaceInterface::from_wire_value(stored).is_err());
    let row = HirSourceSpan {
        start: 0,
        end: 0,
        expansion: Some(incan_semantics_core::PACKAGE_PATH_ROW),
    };
    assert!(HirSourceSpan::restore(row.project()).is_err());
    Ok(())
}

/// A path that resolves to nothing, or to a declaration of another name, fails the restore with its reason; a
/// declaration with no path fails the write.
#[test]
fn a_package_path_that_does_not_resolve_fails_the_restore() -> TestResult {
    let stored = facade(HirSourceSpan::new(10, 40))?.stored_wire_value(path)?.0;
    let absent = CheckedNamespaceInterface::from_stored_wire_value(stored.clone(), |_| Err(PackagePathRefusal::Absent));
    assert!(matches!(
        absent,
        Err(wire::CheckedNamespaceError::PackagePath(PackagePathRefusal::Absent))
    ));
    let renamed = CheckedNamespaceInterface::from_stored_wire_value(stored, |path| {
        let mut identity = declared_at(HirSourceSpan::new(1, 2))(path)?;
        identity.declaration_name = "other".into();
        Ok(identity)
    });
    assert!(renamed.is_err());
    let refused = facade(HirSourceSpan::new(10, 40))?.stored_wire_value(|_| Err(PackagePathRefusal::Binder));
    assert!(matches!(
        refused,
        Err(wire::CheckedNamespaceError::PackagePath(PackagePathRefusal::Binder))
    ));
    Ok(())
}

/// A resolver whose identity still carries a row marker fails the restore with a refusal, not a panic.
#[test]
fn a_resolved_identity_that_carries_a_row_marker_fails_the_restore() -> TestResult {
    let stored = facade(HirSourceSpan::new(10, 40))?.stored_wire_value(path)?.0;
    let marked = HirSourceSpan {
        start: 0,
        end: 0,
        expansion: Some(incan_semantics_core::PACKAGE_PATH_ROW),
    };
    let restored = CheckedNamespaceInterface::from_stored_wire_value(stored, declared_at(marked));
    let Err(wire::CheckedNamespaceError::Restore(reason)) = restored else {
        return Err(format!("a marked resolved identity was not refused: {restored:?}").into());
    };
    assert!(reason.contains("carries a row marker"), "{reason}");
    Ok(())
}

/// A namespace naming no package declaration is stored as it always was.
#[test]
fn a_namespace_without_package_declarations_is_stored_unchanged() -> TestResult {
    let mut local = facade(HirSourceSpan::new(10, 40))?;
    let identity = local.identities.get_mut("process_id").ok_or("missing alias identity")?;
    identity.origin = SymbolOrigin::Module(vec!["helpers".into()]);
    assert_eq!(local.stored_wire_value(path)?.0, local.wire_value()?);
    Ok(())
}

/// A namespace checked without a library publication whose two declarations belong to `first` and `second`.
fn declared_by(first: &str, second: &str) -> TestResult<CheckedNamespaceInterface> {
    let source = "pub def one() -> int:\n    return 1\n\npub def two() -> int:\n    return 2\n";
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let module_path = vec!["helpers".to_owned()];
    let mut checker = TypeChecker::new();
    checker.set_current_module_path(Some(module_path.clone()));
    checker
        .check_test_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;
    let mut rows = CheckedNamespaceInterface::from_checked("helpers", &module_path, &program, &checker)?
        .ok_or("expected a retained namespace")?;
    for (name, library) in [("one", first), ("two", second)] {
        rows.identities
            .get_mut(name)
            .ok_or("missing declaration identity")?
            .origin = SymbolOrigin::Package {
            library: library.into(),
            module_path: module_path.clone(),
        };
    }
    Ok(rows)
}

/// Rows checked without a publication name their package only through their declarations: rows whose declarations
/// name two packages are refused, and rows of one package restore only into a build of that package.
#[test]
fn rows_without_a_publication_restore_only_into_the_one_package_they_declare() -> TestResult {
    assert!(declared_by("shelf", "other")?.installable().is_err());
    let installed = declared_by("shelf", "shelf")?.installable()?;
    assert!(installed.declares_only_package(Some("shelf")));
    assert!(!installed.declares_only_package(Some("other")));
    assert!(!installed.declares_only_package(None));
    Ok(())
}
