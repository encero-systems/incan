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

/// Reading a local newtype's method as a field names its source declaration.
#[test]
fn local_newtype_field_diagnostic_names_the_declaration() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"type Meters = newtype int:
    pub def doubled(self) -> int:
        return self.0 * 2

def main() -> None:
    println(Meters(3).doubled)
"#;
    let error = one_type_error(source, &[])?;
    assert_eq!(error.message, "Type 'Meters' has no field 'doubled'");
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
