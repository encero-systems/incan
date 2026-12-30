//! A Body IR value names each package declaration by its own table's paths: the value a library wrote before it moved
//! a declaration is the value written after, and a read restores the identity the library declares there now.

use incan_semantics_core::stable_identity::package_path::PackageDeclarationPath;
use incan_semantics_core::{CanonicalSymbolId, HirSourceSpan, SemanticSourceTargetKind, SymbolOrigin};

use super::super::{Cell, CheckedNamespaceError, Project};
use super::{AdoptedTables, PackagePathNames, PackagePathResolver, adopt_table, value_table};
use crate::package_paths::PackagePathRefusal;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// A function of the package `remote` declared at `span`.
fn declared(span: HirSourceSpan) -> CanonicalSymbolId {
    CanonicalSymbolId {
        namespace: incan_semantics_core::SymbolNamespace::OrdinaryLexical,
        origin: SymbolOrigin::Package {
            library: "remote".into(),
            module_path: vec!["origin".into()],
        },
        declaration_name: "helper".into(),
        kind: SemanticSourceTargetKind::Function,
        scope_discriminant: None,
        declaration_span: span,
    }
}

/// The function's path, as a writer names it.
fn path(identity: &CanonicalSymbolId) -> Result<PackageDeclarationPath, PackagePathRefusal> {
    PackageDeclarationPath::top_level(identity, None).ok_or(PackagePathRefusal::NotPackage)
}

/// A library that declares the function at `span` now.
fn library(span: HirSourceSpan) -> std::sync::Arc<PackagePathResolver> {
    PackagePathResolver::new(move |_| Ok(declared(span)))
}

/// Write one value holding `identity` with `names`: the value's cell and its table.
fn write(identity: &CanonicalSymbolId, names: &PackagePathNames<'_>) -> TestResult<(Cell, Cell)> {
    let written = PackagePathNames::write(
        Some(names),
        || identity.project(),
        |mut value| value_table(&mut value).map(|table| (value, table)),
    )??;
    Ok(written)
}

/// Read a written value back through `resolver`.
fn read(
    resolver: &std::sync::Arc<PackagePathResolver>,
    (value, table): (Cell, Cell),
) -> Result<(Result<CanonicalSymbolId, String>, AdoptedTables), CheckedNamespaceError> {
    resolver.read(move || {
        let mut value = value;
        adopt_table(table, &mut value)?;
        CanonicalSymbolId::restore(value)
    })
}

/// A move leaves the written value as it was; the read restores the declaration at its current span, and the tables it
/// reports resolve the same only while the declaration stays there.
#[test]
fn a_value_written_before_a_move_is_the_value_after_and_reads_at_the_current_span() -> TestResult {
    let placed = HirSourceSpan::new(10, 40);
    let moved = HirSourceSpan::new(90, 120);
    let names = PackagePathNames::new(&path, Some("local"));
    let before = write(&declared(placed), &names)?;
    let after = write(&declared(moved), &names)?;
    assert_eq!(before, after);
    assert_eq!(names.positioned(), 0);
    let now = library(moved);
    let (restored, tables) = read(&now, before)?;
    assert_eq!(restored?, declared(moved));
    assert_eq!(tables.paths.len(), 1);
    assert!(now.current(&tables));
    assert!(!library(HirSourceSpan::new(200, 230)).current(&tables));
    Ok(())
}

/// A path that names no declaration now refuses the read with its reason.
#[test]
fn a_path_naming_no_declaration_refuses_the_read() -> TestResult {
    let names = PackagePathNames::new(&path, None);
    let written = write(&declared(HirSourceSpan::new(10, 40)), &names)?;
    let absent = PackagePathResolver::new(|_| Err(PackagePathRefusal::Absent));
    assert!(matches!(
        read(&absent, written),
        Err(CheckedNamespaceError::PackagePath(PackagePathRefusal::Absent))
    ));
    Ok(())
}

/// A declaration of the compiled package keeps its span, its value has an empty table, and it is counted.
#[test]
fn an_own_declaration_keeps_its_span_and_is_counted() -> TestResult {
    let placed = HirSourceSpan::new(10, 40);
    let names = PackagePathNames::new(&path, Some("remote"));
    let (value, table) = write(&declared(placed), &names)?;
    assert_eq!(table, Cell::List(Vec::new()));
    assert_eq!(names.positioned(), 1);
    assert_eq!(CanonicalSymbolId::restore(value)?, declared(placed));
    Ok(())
}
