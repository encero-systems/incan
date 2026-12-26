//! A consumer's reference to a package declaration names it by path, its id too: a library edit that grows the
//! declaration leaves the written reference as it was, and the read addresses the declaration where the library
//! collects it now, which is where lowering looks for it.

use incan_semantics_core::body_ir::{
    ArgumentBinding, ConstructorTarget, FieldlessEnumVariantTarget, NominalPatternTarget, ValueEnumVariantTarget,
};
use incan_semantics_core::stable_identity::package_path::PackageDeclarationPath;
use incan_semantics_core::{
    CanonicalSymbolId, CompilerNodeId, HirSourceSpan, SemanticSourceTargetKind, SymbolNamespace, SymbolOrigin,
};

use super::super::super::package_tables::{PackagePathNames, PackagePathResolver, adopt_table, value_table};
use super::super::super::{Cell, Project};
use crate::package_paths::PackagePathRefusal;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// The module the package `remote` declares everything in, as its Body IR names it.
const MODULE: &str = "remote::origin";
/// Where the library declares each declaration before its edit.
const PLACED: usize = 10;
/// How far the edit grows each declaration.
const GROWTH: usize = 25;

/// The declaration `name` of kind `kind` in the package `remote`, at its place before the edit, grown by `growth`.
fn declared(name: &str, kind: SemanticSourceTargetKind, growth: usize) -> CanonicalSymbolId {
    let (start, end) = match kind {
        SemanticSourceTargetKind::Variant => (PLACED + 20, PLACED + 30 + growth),
        _ => (PLACED, PLACED + 80 + growth),
    };
    CanonicalSymbolId {
        namespace: SymbolNamespace::OrdinaryLexical,
        origin: SymbolOrigin::Package {
            library: "remote".into(),
            module_path: vec!["origin".into()],
        },
        declaration_name: name.into(),
        kind,
        scope_discriminant: None,
        declaration_span: HirSourceSpan::new(start, end),
    }
}

/// The id Body IR collects for `identity`'s declaration.
fn id(identity: &CanonicalSymbolId) -> CompilerNodeId {
    CompilerNodeId::declaration_at(MODULE, identity.declaration_span)
}

/// A declaration's path; this test names each declaration as a top-level one.
fn path(identity: &CanonicalSymbolId) -> Result<PackageDeclarationPath, PackagePathRefusal> {
    PackageDeclarationPath::top_level(identity, None).ok_or(PackagePathRefusal::NotPackage)
}

/// The library after its edit: every declaration the path names, grown.
fn library() -> std::sync::Arc<PackagePathResolver> {
    PackagePathResolver::new(|path| {
        let declaration = path.declaration();
        Ok(declared(
            &declaration.declaration_name,
            declaration.kind.clone(),
            GROWTH,
        ))
    })
}

/// Write `value` with `names`: its cell and its table.
fn write<T: Project>(value: &T, names: &PackagePathNames<'_>) -> TestResult<(Cell, Cell)> {
    Ok(PackagePathNames::write(
        Some(names),
        || value.project(),
        |mut cell| value_table(&mut cell).map(|table| (cell, table)),
    )??)
}

/// Read a written value back through the library after its edit.
fn read<T: Project>((value, table): (Cell, Cell)) -> TestResult<T> {
    let (restored, _) = library().read(move || {
        let mut value = value;
        adopt_table(table, &mut value)?;
        T::restore(value)
    })?;
    Ok(restored?)
}

/// Write `before` and `after`, the same reference before and after the library's edit, and check that the stored
/// reference is unchanged and reads back as `after`.
fn kept_across_the_edit<T: Project + PartialEq + std::fmt::Debug>(before: &T, after: &T) -> TestResult {
    let names = PackagePathNames::new(&path, Some("local"));
    let written = write(before, &names)?;
    assert_eq!(written, write(after, &names)?);
    assert_eq!(names.positioned(), 0);
    assert_eq!(&read::<T>(written)?, after);
    Ok(())
}

/// A constructor of a library class.
fn constructor(growth: usize) -> ConstructorTarget {
    let canonical = declared("Writer", SemanticSourceTargetKind::Class, growth);
    ConstructorTarget {
        name: "Writer".into(),
        direct_declaration_id: Some(id(&canonical)),
        canonical: Some(canonical),
        canonical_field_layout: Some(vec!["prefix".into()]),
        binding: ArgumentBinding::UnresolvedPositional,
    }
}

/// A fieldless member of a library enum.
fn fieldless(growth: usize) -> FieldlessEnumVariantTarget {
    let owner = declared("Color", SemanticSourceTargetKind::Enum, growth);
    let member = declared("Member", SemanticSourceTargetKind::Variant, growth);
    FieldlessEnumVariantTarget {
        enum_declaration_id: id(&owner),
        variant_declaration_id: id(&member),
        enum_canonical: owner,
        variant_canonical: member,
        enum_name: "Color".into(),
        variant_name: "Member".into(),
    }
}

/// A valued member of a library enum.
fn valued(growth: usize) -> ValueEnumVariantTarget {
    let FieldlessEnumVariantTarget {
        enum_declaration_id,
        enum_canonical,
        variant_declaration_id,
        variant_canonical,
        enum_name,
        variant_name,
    } = fieldless(growth);
    ValueEnumVariantTarget {
        enum_declaration_id,
        enum_canonical,
        variant_declaration_id,
        variant_canonical,
        enum_name,
        variant_name,
    }
}

/// A structural pattern over a library model.
fn pattern(growth: usize) -> NominalPatternTarget {
    let canonical = declared("Writer", SemanticSourceTargetKind::Model, growth);
    NominalPatternTarget {
        direct_declaration_id: id(&canonical),
        canonical,
        name: "Writer".into(),
    }
}

#[test]
fn a_constructor_of_a_grown_library_class_addresses_it_where_it_is_now() -> TestResult {
    kept_across_the_edit(&constructor(0), &constructor(GROWTH))
}

#[test]
fn a_fieldless_member_of_a_grown_library_enum_addresses_it_where_it_is_now() -> TestResult {
    kept_across_the_edit(&fieldless(0), &fieldless(GROWTH))
}

#[test]
fn a_valued_member_of_a_grown_library_enum_addresses_it_where_it_is_now() -> TestResult {
    kept_across_the_edit(&valued(0), &valued(GROWTH))
}

#[test]
fn a_pattern_over_a_grown_library_model_addresses_it_where_it_is_now() -> TestResult {
    kept_across_the_edit(&pattern(0), &pattern(GROWTH))
}

/// A declaration of the compiled package keeps its span and its whole id.
#[test]
fn an_own_class_constructor_keeps_its_id() -> TestResult {
    let names = PackagePathNames::new(&path, Some("remote"));
    let (value, table) = write(&constructor(0), &names)?;
    assert_eq!(table, Cell::List(Vec::new()));
    assert_eq!(ConstructorTarget::restore(value)?, constructor(0));
    Ok(())
}

/// No declaration id beside a path-named identity is stored by its span: one spelled from another span is written as
/// its module too, and reads back addressing the declaration the path names, where the library has it now.
#[test]
fn no_id_beside_a_path_is_stored_by_its_span() -> TestResult {
    let mut otherwise = constructor(0);
    otherwise.direct_declaration_id = Some(CompilerNodeId::declaration_span(MODULE, 0, 1));
    kept_across_the_edit(&otherwise, &constructor(GROWTH))
}

/// The cell of field `id` in a written record, unwrapped from its option when it is one.
fn field(cell: &Cell, id: u64) -> TestResult<Cell> {
    let Cell::Record(fields) = cell else {
        return Err("a written reference is not a record".into());
    };
    match fields.iter().find(|(field, _)| *field == id) {
        Some((_, Cell::Some(inner))) => Ok((**inner).clone()),
        Some((_, value)) => Ok(value.clone()),
        None => Err(format!("a written reference has no field {id:#x}").into()),
    }
}

/// Each declaration id a reference to a library declaration writes has the one shape the executable schema gives a
/// compiler node id, its kind and its path, so the stored namespace's encoder admits it.
#[test]
fn a_declaration_id_named_by_its_path_has_the_shape_of_every_node_id() -> TestResult {
    let names = PackagePathNames::new(&path, Some("local"));
    let [owner_id, _, member_id, ..] = super::VARIANT_FIELDS;
    let written = [
        field(&write(&constructor(0), &names)?.0, 0xa6b05d0bcaad)?,
        field(&write(&pattern(0), &names)?.0, 0xa6b05d0bcaad)?,
        field(&write(&fieldless(0), &names)?.0, owner_id)?,
        field(&write(&valued(0), &names)?.0, member_id)?,
    ];
    for id in written {
        assert_eq!(CompilerNodeId::restore(id.clone())?.project(), id);
    }
    Ok(())
}
