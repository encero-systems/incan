mod published_prelude;

use super::TypeChecker;
use crate::ast::Program;
use crate::diagnostics::{CompileError, DiagnosticPhase, code_for_error, format_error};

/// Parse a diagnostic fixture without losing lexer or parser errors.
fn parse(source: &str) -> Result<Program, Box<dyn std::error::Error>> {
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    Ok(crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?)
}

/// Check a diagnostic fixture with its source dependencies and retain its one structured error.
fn one_type_error(source: &str, dependencies: &[(&str, &Program)]) -> Result<CompileError, Box<dyn std::error::Error>> {
    let program = parse(source)?;
    let mut checker = TypeChecker::new();
    let check = if dependencies.is_empty() {
        checker.check_test_program(&program)
    } else {
        checker.check_test_program_with_imports(&program, dependencies)
    };
    let errors = check.err().ok_or("expected one type error")?;
    assert_eq!(errors.len(), 1, "the check has one owning diagnostic");
    errors.into_iter().next().ok_or_else(|| "missing type error".into())
}

/// Plain enum construction keeps source type names in non-generic and generic mismatch diagnostics (#2763).
#[test]
fn plain_enum_construction_keeps_source_names_in_mismatch_diagnostics() -> Result<(), Box<dyn std::error::Error>> {
    let cases = [
        (
            "Color",
            "enum Color:\n    Red(int)\n    Blue\n\ndef name(text: str) -> str:\n    return text\n\ndef main() -> None:\n    color = Color.Red(1)\n    println(name(color))\n",
            "Argument 'text' of 'name' has type mismatch: expected 'Str', found 'Color'",
        ),
        (
            "RecordState[Tombstone]",
            "model Page:\n    number: int\n\nmodel Tombstone:\n    serial: int\n\nenum RecordState[T]:\n    Present(T)\n    Deleted(T)\n\ndef read(state: RecordState[Page]) -> None:\n    pass\n\ndef main() -> None:\n    state = RecordState.Deleted(Tombstone(serial=1))\n    read(state)\n",
            "Argument 'state' of 'read' has type mismatch: expected 'RecordState[Page]', found 'RecordState[Tombstone]'",
        ),
    ];

    for (source_type, source, message) in cases {
        let error = one_type_error(source, &[])?;
        assert_eq!(code_for_error(&error, DiagnosticPhase::Typecheck), "INCAN-T0001");
        assert_eq!(error.message, message);
        assert_eq!(error.actual(), Some(source_type));
        assert!(
            !error.notes().is_empty(),
            "the parameter declaration explains the mismatch"
        );
        assert!(!error.hints().is_empty(), "the diagnostic names a source-level fix");
        let rendered = format_error("case.incn", source, &error);
        assert!(rendered.contains("case.incn"));
        assert!(rendered.contains('^'));
        assert!(rendered.contains("= hint:"));
        assert!(rendered.contains(source_type));
    }
    Ok(())
}

/// Member and iterator diagnostics involving an imported newtype use the provider declaration's name.
#[test]
fn imported_newtype_diagnostics_name_the_declaration() -> Result<(), Box<dyn std::error::Error>> {
    let paths = parse("pub type Path = newtype str:\n    pub def text(self) -> str:\n        return self.0\n")?;
    let program = parse("import paths\n\ndef main() -> None:\n    println(paths.Path(\"a/b.txt\").text())\n")?;
    TypeChecker::new()
        .check_test_program_with_imports(&program, &[("paths", &paths)])
        .map_err(|errors| format!("{errors:?}"))?;
    let source = "import paths\n\ndef main() -> None:\n    println(paths.Path(\"a/b.txt\").name)\n";
    let error = one_type_error(source, &[("paths", &paths)])?;
    assert_eq!(error.message, "Type 'Path' has no field 'name'");
    assert_eq!(code_for_error(&error, DiagnosticPhase::Typecheck), "INCAN-T0001");
    let source = "import paths\n\ndef main() -> None:\n    paths.Path(\"a/b.txt\").missing()\n";
    let error = one_type_error(source, &[("paths", &paths)])?;
    assert_eq!(error.message, "Type 'Path' has no method 'missing(...)'");
    assert_eq!(code_for_error(&error, DiagnosticPhase::Typecheck), "INCAN-T0001");
    assert_eq!(
        source.get(error.span.start..error.span.end),
        Some("paths.Path(\"a/b.txt\").missing()")
    );
    let source = "import paths\n\ndef main() -> None:\n    [1, 2].iter().take(paths.Path(\"a\"))\n";
    let error = one_type_error(source, &[("paths", &paths)])?;
    assert_eq!(error.message, "Type mismatch: expected 'int', found 'Path'");
    Ok(())
}

/// Reading a local newtype's method without a call names both the method and its source declaration.
#[test]
fn local_newtype_method_diagnostic_names_the_declaration() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"type Meters = newtype int:
    pub def doubled(self) -> int:
        return self.0 * 2

def main() -> None:
    println(Meters(3).doubled)
"#;
    let error = one_type_error(source, &[])?;
    assert_eq!(
        error.message,
        "The method 'doubled' of 'Meters' cannot be read as a value without a call"
    );
    assert!(error.hints().iter().any(|hint| hint.contains("() => value.doubled()")));
    assert_eq!(code_for_error(&error, DiagnosticPhase::Typecheck), "INCAN-T0001");
    Ok(())
}

/// An argument mismatch names a newtype nested in a collection, including its repair hint.
#[test]
fn argument_diagnostic_names_the_imported_newtype_in_a_list() -> Result<(), Box<dyn std::error::Error>> {
    let paths = parse("pub type Path = newtype str\n")?;
    let source = r#"import paths

def read(count: int) -> None:
    pass

def main() -> None:
    read([paths.Path("a/b.txt")])
"#;
    let error = one_type_error(source, &[("paths", &paths)])?;
    assert_eq!(
        error.message,
        "Argument 'count' of 'read' has type mismatch: expected 'Int', found 'List[Path]'"
    );
    assert_eq!(error.actual(), Some("List[Path]"));
    assert_eq!(code_for_error(&error, DiagnosticPhase::Typecheck), "INCAN-T0001");
    assert!(
        error
            .hints()
            .iter()
            .any(|hint| hint.contains("change parameter 'count' to accept 'List[Path]'"))
    );
    Ok(())
}

/// A None receiver is shown as written and the repair refers to slicing a different value.
#[test]
fn a_none_slice_diagnostic_names_none() -> Result<(), Box<dyn std::error::Error>> {
    let error = one_type_error("def main() -> None:\n    part = None[0:1]\n", &[])?;
    assert_eq!(error.message, "Type 'None' has no method '__getslice__(...)'");
    assert_eq!(error.hints(), ["Slice a value whose type supports slicing"]);
    Ok(())
}

/// A nested installed nominal carrier is displayed by its source name in either diagnostic style.
#[test]
fn a_frozen_list_diagnostic_names_the_reflection_declaration() {
    use crate::symbols::ResolvedType;
    use crate::typechecker::canonical_public_library_type_name;

    let field = canonical_public_library_type_name("incan_stdlib_primitives", "primitives::reflection::FieldInfo");
    let ty = ResolvedType::FrozenList(Box::new(ResolvedType::Named(field)));
    let checker = TypeChecker::new();
    assert_eq!(checker.diagnostic_type(&ty), "FrozenList[FieldInfo]");
    assert_eq!(checker.diagnostic_source_type(&ty), "FrozenList[FieldInfo]");
}

/// Compare a bound argument's diagnostic to the ordinary annotation diagnostic for the same spelling.
fn assert_unknown_bound_argument(declaration: &str) -> Result<(), Box<dyn std::error::Error>> {
    let paths = parse("pub type Path = newtype str\n")?;
    let dependencies = [("paths", &paths)];
    for spelling in ["paths.DefinitelyMissing", "DefinitelyMissing"] {
        let control = format!("import paths\n\ndef accept(value: {spelling}) -> None:\n    pass\n");
        let expected = one_type_error(&control, &dependencies)?;
        let tail = declaration.replace("MISSING", spelling);
        let source = format!("import paths\n\ntrait Payload[T]:\n    def item(self) -> T\n\n{tail}");
        let error = one_type_error(&source, &dependencies)?;
        assert_eq!(error.message, expected.message);
        assert_eq!(source.get(error.span.start..error.span.end), Some(spelling));
    }
    Ok(())
}

/// Require a generic bound head to name its unknown spelling and point to it, including a module qualifier.
fn assert_unknown_bound_name(declaration: &str) -> Result<(), Box<dyn std::error::Error>> {
    let paths = parse("pub type Path = newtype str\n")?;
    for spelling in ["paths.DefinitelyMissing", "DefinitelyMissing"] {
        let tail = declaration.replace("MISSING", spelling);
        let source = format!("import paths\n\n{tail}");
        let error = one_type_error(&source, &[("paths", &paths)])?;
        assert_eq!(error.message, format!("Unknown symbol '{spelling}'"));
        assert_eq!(source.get(error.span.start..error.span.end), Some(spelling));
    }
    Ok(())
}

/// A model's plain bound is checked even when it has no methods.
#[test]
fn model_bound_names_are_checked() -> Result<(), Box<dyn std::error::Error>> {
    assert_unknown_bound_name("model Holder[T with MISSING]:\n    value: T\n")
}

/// A model's applied bound checks its argument in the declaration's scope.
#[test]
fn model_bound_arguments_are_checked() -> Result<(), Box<dyn std::error::Error>> {
    assert_unknown_bound_argument("model Holder[T with Payload[MISSING]]:\n    value: T\n")
}

/// Checking an applied bound reaches a type nested inside more than one generic argument.
#[test]
fn nested_bound_arguments_are_checked() -> Result<(), Box<dyn std::error::Error>> {
    assert_unknown_bound_argument("model Holder[T with Payload[list[list[MISSING]]]]:\n    value: T\n")
}

/// A class's applied bound is checked with its type parameters in scope.
#[test]
fn class_bound_arguments_are_checked() -> Result<(), Box<dyn std::error::Error>> {
    assert_unknown_bound_argument("class Holder[T with Payload[MISSING]]:\n    value: T\n")
}

/// An enum's applied bound is checked with its type parameters in scope.
#[test]
fn enum_bound_arguments_are_checked() -> Result<(), Box<dyn std::error::Error>> {
    assert_unknown_bound_argument("enum Holder[T with Payload[MISSING]]:\n    Value(T)\n")
}

/// A concrete method checks its own bound even when the body does not use it.
#[test]
fn method_bound_names_are_checked() -> Result<(), Box<dyn std::error::Error>> {
    assert_unknown_bound_name(
        "model Holder:\n    value: int\n\n    def item[T with MISSING](self, value: T) -> None:\n        pass\n",
    )
}

/// An abstract trait method checks the bounds written in its signature.
#[test]
fn abstract_method_bound_names_are_checked() -> Result<(), Box<dyn std::error::Error>> {
    assert_unknown_bound_name("trait Holder:\n    def item[T with MISSING](self, value: T) -> None\n")
}

/// An imported builtin bound and its ambient spelling prove the same requirement across declaration scopes.
#[test]
fn ambient_and_imported_clone_prove_the_same_bound() -> Result<(), Box<dyn std::error::Error>> {
    use super::nominal_type_param_bounds::builtin_bound;
    use incan_lang::lang::{stdlib, traits};

    let name = traits::as_str(traits::TraitId::Clone);
    let path = stdlib::trait_method_module_segments(name).ok_or("Clone has no declared module")?;
    let ambient = builtin_bound(name);
    let mut imported = builtin_bound("Clonable");
    imported.source_name = Some(name.to_string());
    imported.module_path = Some(path.iter().map(|component| (*component).to_string()).collect());

    assert!(TypeChecker::new().type_bound_names_match(&ambient, &imported));
    Ok(())
}
