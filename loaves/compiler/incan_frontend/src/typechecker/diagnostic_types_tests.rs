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

    let source = r#"type Box[T] = newtype T

def main() -> None:
    value: str = Box[int](7).0
"#;
    let error = one_type_error(source, &[])?;
    assert!(error.message.contains("expected 'str', found 'int'"), "{error:?}");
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

/// Verify that the checked argument must prove the full applied bound, with a source-spelled refusal.
fn assert_applied_bound(check: &str) -> Result<(), Box<dyn std::error::Error>> {
    let header = "model Path:\n    value: int\n\ntrait Payload[T]:\n    def marker(self) -> int\n\nmodel Holder[T with Payload[Path]]:\n    value: T\n\n";
    let source = format!("{header}{check}");
    let program = parse(&source)?;
    let mut checker = TypeChecker::new();
    let errors = checker
        .check_test_program(&program)
        .err()
        .ok_or("expected an unsatisfied bound")?;
    let error = errors
        .iter()
        .find(|error| error.message.contains("requires 'Payload[Path]'"))
        .ok_or_else(|| format!("no applied-bound diagnostic: {errors:?}"))?;
    assert_eq!(code_for_error(error, DiagnosticPhase::Typecheck), "INCAN-T0001");
    if check.contains("[DoesNotAdopt]") {
        assert_eq!(source.get(error.span.start..error.span.end), Some("DoesNotAdopt"));
    }
    Ok(())
}

/// Reject an argument that does not adopt the required instantiation at this position (#3884).
#[test]
fn applied_bound_active_parameter() -> Result<(), Box<dyn std::error::Error>> {
    assert_applied_bound(
        r#"def receive[U](value: Holder[U]) -> None:
    pass

def main() -> None:
    println(1)
"#,
    )
}

/// Reject an argument that does not adopt the required instantiation at this position (#3884).
#[test]
fn applied_bound_adoption() -> Result<(), Box<dyn std::error::Error>> {
    assert_applied_bound(
        r#"pub model DoesNotAdopt:
    pub value: int

pub trait Parent[T with Payload[Path]]:
    def marker(self) -> int

pub model Adopter with Parent[DoesNotAdopt]:
    pub value: int

    def marker(self) -> int:
        return self.value

def main() -> None:
    println(1)
"#,
    )
}

/// Reject an argument that does not adopt the required instantiation at this position (#3884).
#[test]
fn applied_bound_alias_parameter() -> Result<(), Box<dyn std::error::Error>> {
    assert_applied_bound(
        r#"pub model DoesNotAdopt:
    pub value: int

pub type Wrapped[T with Payload[Path]] = list[T]

def receive(value: Wrapped[DoesNotAdopt]) -> None:
    pass

def main() -> None:
    println(1)
"#,
    )
}

/// Reject an argument that does not adopt the required instantiation at this position (#3884).
#[test]
fn applied_bound_alias_target() -> Result<(), Box<dyn std::error::Error>> {
    assert_applied_bound(
        r#"pub model DoesNotAdopt:
    pub value: int

pub type Wrapped = Holder[DoesNotAdopt]

def main() -> None:
    println(1)
"#,
    )
}

/// Reject an argument that does not adopt the required instantiation at this position (#3884).
#[test]
fn applied_bound_applied_bound_argument() -> Result<(), Box<dyn std::error::Error>> {
    assert_applied_bound(
        r#"pub model DoesNotAdopt:
    pub value: int

pub trait Parent[T with Payload[Path]]:
    def marker(self) -> int

pub def receive[T with Parent[DoesNotAdopt]](value: T) -> None:
    pass

def main() -> None:
    println(1)
"#,
    )
}

/// Reject an argument that does not adopt the required instantiation at this position (#3884).
#[test]
fn applied_bound_doubly_nested_bound() -> Result<(), Box<dyn std::error::Error>> {
    assert_applied_bound(
        r#"pub model DoesNotAdopt:
    pub value: int

pub model Envelope[T with Payload[Path]]:
    pub value: T

def receive(value: list[list[Envelope[DoesNotAdopt]]]) -> None:
    pass

def main() -> None:
    println(1)
"#,
    )
}

/// Reject an argument that does not adopt the required instantiation at this position (#3884).
#[test]
fn applied_bound_enum_payload() -> Result<(), Box<dyn std::error::Error>> {
    assert_applied_bound(
        r#"pub model DoesNotAdopt:
    pub value: int

pub enum Choice:
    Value(Holder[DoesNotAdopt])

def main() -> None:
    println(1)
"#,
    )
}

/// Reject an argument that does not adopt the required instantiation at this position (#3884).
#[test]
fn applied_bound_explicit_class() -> Result<(), Box<dyn std::error::Error>> {
    assert_applied_bound(
        r#"pub model DoesNotAdopt:
    pub value: int

pub class Boxed[T with Payload[Path]]:
    pub value: T

def main() -> None:
    value = Boxed[DoesNotAdopt](value=DoesNotAdopt(value=1))
    println(1)
"#,
    )
}

/// Reject an argument that does not adopt the required instantiation at this position (#3884).
#[test]
fn applied_bound_explicit_model() -> Result<(), Box<dyn std::error::Error>> {
    assert_applied_bound(
        r#"pub model DoesNotAdopt:
    pub value: int

def main() -> None:
    value = Holder[DoesNotAdopt](value=DoesNotAdopt(value=1))
    println(1)
"#,
    )
}

/// Reject an argument that does not adopt the required instantiation at this position (#3884).
#[test]
fn applied_bound_explicit_newtype() -> Result<(), Box<dyn std::error::Error>> {
    assert_applied_bound(
        r#"pub model DoesNotAdopt:
    pub value: int

pub type Wrapped[T with Payload[Path]] = newtype T

def main() -> None:
    value = Wrapped[DoesNotAdopt](DoesNotAdopt(value=1))
    println(1)
"#,
    )
}

/// Reject an argument that does not adopt the required instantiation at this position (#3884).
#[test]
fn applied_bound_field() -> Result<(), Box<dyn std::error::Error>> {
    assert_applied_bound(
        r#"pub model DoesNotAdopt:
    pub value: int

pub model Envelope:
    pub value: Holder[DoesNotAdopt]

def main() -> None:
    println(1)
"#,
    )
}

/// Reject an argument that does not adopt the required instantiation at this position (#3884).
#[test]
fn applied_bound_inferred_class() -> Result<(), Box<dyn std::error::Error>> {
    assert_applied_bound(
        r#"pub model DoesNotAdopt:
    pub value: int

pub class Boxed[T with Payload[Path]]:
    pub value: T

def main() -> None:
    value = Boxed(value=DoesNotAdopt(value=1))
    println(1)
"#,
    )
}

/// Reject an argument that does not adopt the required instantiation at this position (#3884).
#[test]
fn applied_bound_inferred_enum() -> Result<(), Box<dyn std::error::Error>> {
    assert_applied_bound(
        r#"pub model DoesNotAdopt:
    pub value: int

pub enum Choice[T with Payload[Path]]:
    Value(T)

def main() -> None:
    value = Choice.Value(DoesNotAdopt(value=1))
    println(1)
"#,
    )
}

/// Reject an argument that does not adopt the required instantiation at this position (#3884).
#[test]
fn applied_bound_inferred_model() -> Result<(), Box<dyn std::error::Error>> {
    assert_applied_bound(
        r#"pub model DoesNotAdopt:
    pub value: int

def main() -> None:
    value = Holder(value=DoesNotAdopt(value=1))
    println(1)
"#,
    )
}

/// Reject an argument that does not adopt the required instantiation at this position (#3884).
#[test]
fn applied_bound_local_annotation() -> Result<(), Box<dyn std::error::Error>> {
    assert_applied_bound(
        r#"pub model DoesNotAdopt:
    pub value: int

def main() -> None:
    value: Option[Holder[DoesNotAdopt]] = None
    println(1)
"#,
    )
}

/// Reject an argument that does not adopt the required instantiation at this position (#3884).
#[test]
fn applied_bound_nested() -> Result<(), Box<dyn std::error::Error>> {
    assert_applied_bound(
        r#"pub model DoesNotAdopt:
    pub value: int

pub trait Parent[T]:
    def marker(self) -> int

pub model Outer[T with Parent[list[Holder[DoesNotAdopt]]]]:
    pub value: T

def main() -> None:
    println(1)
"#,
    )
}

/// Reject an argument that does not adopt the required instantiation at this position (#3884).
#[test]
fn applied_bound_newtype_parameter() -> Result<(), Box<dyn std::error::Error>> {
    assert_applied_bound(
        r#"pub model DoesNotAdopt:
    pub value: int

pub type Wrapped[T with Payload[Path]] = newtype T

def receive(value: Wrapped[DoesNotAdopt]) -> None:
    pass

def main() -> None:
    println(1)
"#,
    )
}

/// Reject an argument that does not adopt the required instantiation at this position (#3884).
#[test]
fn applied_bound_newtype_underlying() -> Result<(), Box<dyn std::error::Error>> {
    assert_applied_bound(
        r#"pub model DoesNotAdopt:
    pub value: int

pub type Wrapped = newtype Holder[DoesNotAdopt]

def main() -> None:
    println(1)
"#,
    )
}

/// Reject an argument that does not adopt the required instantiation at this position (#3884).
#[test]
fn applied_bound_parameter() -> Result<(), Box<dyn std::error::Error>> {
    assert_applied_bound(
        r#"pub model DoesNotAdopt:
    pub value: int

def receive(value: Holder[DoesNotAdopt]) -> None:
    pass

def main() -> None:
    println(1)
"#,
    )
}

/// Reject an argument that does not adopt the required instantiation at this position (#3884).
#[test]
fn applied_bound_return() -> Result<(), Box<dyn std::error::Error>> {
    assert_applied_bound(
        r#"pub model DoesNotAdopt:
    pub value: int

def create() -> Option[Holder[DoesNotAdopt]]:
    return None

def main() -> None:
    println(1)
"#,
    )
}

/// Reject an argument that does not adopt the required instantiation at this position (#3884).
#[test]
fn applied_bound_supertrait() -> Result<(), Box<dyn std::error::Error>> {
    assert_applied_bound(
        r#"pub model DoesNotAdopt:
    pub value: int

pub trait Parent[T with Payload[Path]]:
    def marker(self) -> int

pub trait Child with Parent[DoesNotAdopt]:
    def extra(self) -> int

def main() -> None:
    println(1)
"#,
    )
}

/// Reject an argument that does not adopt the required instantiation at this position (#3884).
#[test]
fn applied_bound_written_class() -> Result<(), Box<dyn std::error::Error>> {
    assert_applied_bound(
        r#"pub model DoesNotAdopt:
    pub value: int

pub class Boxed[T with Payload[Path]]:
    pub value: T

def receive(value: Boxed[DoesNotAdopt]) -> None:
    pass

def main() -> None:
    println(1)
"#,
    )
}

/// Reject an argument that does not adopt the required instantiation at this position (#3884).
#[test]
fn applied_bound_written_enum() -> Result<(), Box<dyn std::error::Error>> {
    assert_applied_bound(
        r#"pub model DoesNotAdopt:
    pub value: int

pub enum Choice[T with Payload[Path]]:
    Value(T)

def receive(value: Choice[DoesNotAdopt]) -> None:
    pass

def main() -> None:
    println(1)
"#,
    )
}

/// Reject an argument that does not adopt the required instantiation at this position (#3884).
#[test]
fn applied_bound_wrong_instantiation() -> Result<(), Box<dyn std::error::Error>> {
    assert_applied_bound(
        r#"model DoesNotAdopt with Payload[int]:
    value: int

    def marker(self) -> int:
        return self.value

def reject(value: Holder[DoesNotAdopt]) -> None:
    pass
"#,
    )
}

/// A union's normalized arm order leaves the diagnostic on the written argument in its own arm (#3884).
#[test]
fn applied_bound_in_union_arm() -> Result<(), Box<dyn std::error::Error>> {
    assert_applied_bound(
        "model DoesNotAdopt:\n    value: int\n\ndef reject(value: int | Holder[DoesNotAdopt]) -> None:\n    pass\n",
    )
}

/// Module-qualified annotations and constructions use the bound of the selected declaration (#3884).
#[test]
fn module_qualified_instantiation_checks_the_provider_bound() -> Result<(), Box<dyn std::error::Error>> {
    let provider = parse(
        r#"
pub trait Payload[T]:
    def marker(self) -> int

pub model Holder[T with Payload[int]]:
    pub value: T

pub model Good with Payload[int]:
    pub value: int

    def marker(self) -> int:
        return self.value

pub model Wrong with Payload[str]:
    pub value: int

    def marker(self) -> int:
        return self.value
"#,
    )?;
    let dependencies = [("provider", &provider)];
    let accepts = parse(
        "import provider as p\n\ndef take(value: p.Holder[p.Good]) -> None:\n    pass\n\ndef main() -> None:\n    take(p.Holder[p.Good](value=p.Good(value=1)))\n",
    )?;
    TypeChecker::new()
        .check_test_program_with_imports(&accepts, &dependencies)
        .map_err(|errors| format!("{errors:?}"))?;

    for (checked, expected_span) in [
        ("def take(value: p.Holder[p.Wrong]) -> None:\n    pass\n", "p.Wrong"),
        (
            "def main() -> None:\n    p.Holder[p.Wrong](value=p.Wrong(value=1))\n",
            "p.Wrong",
        ),
        (
            "def main() -> None:\n    p.Holder(value=p.Wrong(value=1))\n",
            "p.Holder(value=p.Wrong(value=1))",
        ),
    ] {
        let source = format!("import provider as p\n\n{checked}");
        let error = one_type_error(&source, &dependencies)?;
        assert!(error.message.contains("Payload[int]"), "{}", error.message);
        assert_eq!(source.get(error.span.start..error.span.end), Some(expected_span));
    }
    Ok(())
}

/// An applied bound substitutes an argument supplied to the same nominal's earlier parameter (#3884).
#[test]
fn nominal_bound_substitutes_a_sibling_parameter() -> Result<(), Box<dyn std::error::Error>> {
    let declarations = r#"
trait Payload[T]:
    def marker(self) -> int

model Holder[Item, Source with Payload[Item]]:
    source: Source

model Reading with Payload[int]:
    def marker(self) -> int:
        return 1
"#;
    let accepted = format!("{declarations}\ndef keep(value: Holder[int, Reading]) -> None:\n    pass\n");
    TypeChecker::new()
        .check_test_program(&parse(&accepted)?)
        .map_err(|errors| format!("{errors:?}"))?;

    let refused = format!("{declarations}\ndef reject(value: Holder[str, Reading]) -> None:\n    pass\n");
    let error = one_type_error(&refused, &[])?;
    assert!(error.message.contains("Payload[str]"), "{}", error.message);
    assert_eq!(refused.get(error.span.start..error.span.end), Some("Reading"));
    Ok(())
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

/// A trait annotation provides its declared instantiation as a generic bound (#3884).
#[test]
fn a_trait_argument_proves_its_own_instantiation() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
trait Payload[T]:
    def item(self) -> T

model Holder[T with Payload[int]]:
    value: T

def keep(value: Payload[int]) -> None:
    holder = Holder[Payload[int]](value=value)
"#;
    let program = parse(source)?;
    TypeChecker::new()
        .check_test_program(&program)
        .map_err(|errors| format!("{errors:?}").into())
}

/// Publish a small standard Loaf with the same declaring-module and prelude-reexport paths as the installed SDK.
fn published_prelude(
    source: &str,
    module: &str,
    directory: &std::path::Path,
) -> Result<std::sync::Arc<crate::loaf_index::LoafIndex>, Box<dyn std::error::Error>> {
    use crate::api_metadata::{
        CHECKED_API_METADATA_SCHEMA_VERSION, CheckedApiMetadataPackage, collect_checked_api_metadata,
        materialize_checked_api_public_namespaces,
    };
    use crate::library_exports::collect_checked_public_exports;
    use crate::library_manifest::LibraryManifest;
    use crate::loaf_index::LoafIndex;
    use incan_lang::lang::stdlib;

    let package = stdlib::find_namespace(stdlib::STDLIB_PRELUDE_SEGMENT)
        .and_then(|namespace| namespace.package)
        .ok_or("no standard Loaf owns the prelude")?;
    let path: Vec<String> = module.split('.').map(str::to_owned).collect();
    let prelude = vec![stdlib::STDLIB_PRELUDE_SEGMENT.to_owned()];
    let protocols = parse(source)?;
    let names = protocols
        .declarations
        .iter()
        .filter_map(super::declaration_name)
        .collect::<Vec<_>>()
        .join(", ");
    let exports = parse(&format!("pub from {module} import {names}\n"))?;
    let key = path.join("_");

    let mut provider = TypeChecker::new();
    provider.set_current_package_identity(Some(package.to_owned()));
    provider.set_current_module_path(Some(path.clone()));
    provider
        .check_test_program(&protocols)
        .map_err(|errors| format!("{errors:?}"))?;
    let protocol_api = collect_checked_api_metadata(&protocols, &provider, path.clone());
    let protocol_exports = collect_checked_public_exports(&protocols, &provider);

    let mut facade = TypeChecker::new();
    facade.set_current_package_identity(Some(package.to_owned()));
    facade.set_current_module_path(Some(prelude.clone()));
    facade.register_dependency_module_path_segments(&key, path.clone());
    facade
        .check_test_program_with_imports(&exports, &[(&key, &protocols)])
        .map_err(|errors| format!("{errors:?}"))?;
    let prelude_api = collect_checked_api_metadata(&exports, &facade, prelude.clone());
    let prelude_exports = collect_checked_public_exports(&exports, &facade);
    let mut api = CheckedApiMetadataPackage {
        schema_version: CHECKED_API_METADATA_SCHEMA_VERSION,
        package: None,
        modules: vec![protocol_api, prelude_api],
        public_namespaces: Vec::new(),
    };
    materialize_checked_api_public_namespaces(&mut api)?;
    let mut manifest = LibraryManifest::new(package, "0.6.0");
    manifest.contract_metadata.identity_graph.extend_checked_api_exports(
        package,
        &api,
        &[(path, protocol_exports), (prelude, prelude_exports)],
    )?;
    manifest.contract_metadata.api = Some(api);
    std::fs::write(directory.join(format!("{package}.incnlib")), manifest.to_json_string()?)?;
    Ok(std::sync::Arc::new(LoafIndex::new([LoafIndex::standard(
        package, directory,
    )?])?))
}

/// Check a consumer whose generic bounds and adopters come from different source modules.
fn check_prelude_bound(
    module: &str,
    protocols: &str,
    adopter_module: &str,
    adopter: &str,
    bounds: &str,
    main: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let module = module.strip_prefix("std.").ok_or("expected a standard module")?;
    let directory = tempfile::tempdir()?;
    let loaves = published_prelude(protocols, module, directory.path())?;
    let adopter = parse(adopter)?;
    let bounds = parse(bounds)?;
    let dependencies = [(adopter_module, &adopter), ("bounds", &bounds)];
    let mut interfaces = Vec::new();
    for (name, program) in dependencies {
        let path = vec![name.to_owned()];
        let mut provider = TypeChecker::new();
        provider.set_current_module_path(Some(path.clone()));
        provider.set_loaves(std::sync::Arc::clone(&loaves));
        provider
            .check_test_program(program)
            .map_err(|errors| format!("{name}: {errors:?}"))?;
        let exports = crate::module::exported_symbols(program).into();
        interfaces.push(provider.seal_current_module_dependency_interface(name, program, exports, true));
    }
    let mut checker = TypeChecker::new();
    checker.set_loaves(loaves);
    checker.select_dependency_interfaces(interfaces);
    checker
        .check_test_program_with_imports(&parse(main)?, &dependencies)
        .map_err(|errors| format!("{errors:?}").into())
}

/// The standard prelude and an explicit import select the same callable trait declarations.
#[test]
fn prelude_callable_traits_as_bare_bounds() -> Result<(), Box<dyn std::error::Error>> {
    let protocols = r#"
pub trait Callable0[R]:
    def __call__(self) -> R
pub trait Callable1[A, R]:
    def __call__(self, value: A) -> R
pub trait Callable2[A, B, R]:
    def __call__(self, a: A, b: B) -> R
"#;
    check_prelude_bound(
        "std.traits.callable",
        protocols,
        "calls",
        r#"
from std.traits.callable import Callable0, Callable1, Callable2


pub model Seven with Callable0[int]:
    def __call__(self) -> int:
        return 7


pub model Double with Callable1[int, int]:
    def __call__(self, value: int) -> int:
        return value * 2


pub model Sum2 with Callable2[int, int, int]:
    def __call__(self, a: int, b: int) -> int:
        return a + b
"#,
        r#"
"""Generic functions bounded by the prelude's callable traits, with no import: the prelude makes them ambient."""


pub def call0[F with Callable0[int]](f: F) -> int:
    return f()


pub def call1[F with Callable1[int, int]](f: F, x: int) -> int:
    return f(x)


pub def call2[F with Callable2[int, int, int]](f: F, x: int, y: int) -> int:
    return f(x, y)
"#,
        r#"
from bounds import call0, call1, call2
from calls import Double, Seven, Sum2


def main() -> None:
    println(f"{call0(Seven())} {call1(Double(), 21)} {call2(Sum2(), 2, 3)}")
"#,
    )?;
    check_prelude_bound(
        "std.traits.callable",
        protocols,
        "calls",
        r#"
pub model Seven with Callable0[int]:
    def __call__(self) -> int:
        return 7
"#,
        r#"
from std.traits.callable import Callable0 as Zero

pub def invoke[F with Zero[int]](function: F) -> int:
    return function()
"#,
        r#"
from bounds import invoke
from calls import Seven

def main() -> None:
    println(invoke(Seven()))
"#,
    )
}

/// The standard prelude and an explicit import select the same collection trait declarations.
#[test]
fn prelude_collection_traits_as_bare_bounds() -> Result<(), Box<dyn std::error::Error>> {
    check_prelude_bound(
        "std.derives.collection",
        r#"
pub trait Contains[T]:
    def __contains__(self, item: T) -> bool
pub trait Len:
    def __len__(self) -> int
"#,
        "bag",
        r#"
from std.derives.collection import Contains, Len


pub model Bag with Contains[int], Len:
    pub items: list[int]

    def __contains__(self, item: int) -> bool:
        return item in self.items

    def __len__(self) -> int:
        return len(self.items)
"#,
        r#"
"""Generic functions bounded by the prelude's collection protocols, with no import: the prelude makes them ambient."""


pub def has[T with Contains[int]](values: T, item: int) -> bool:
    return item in values


pub def size[T with Len](values: T) -> int:
    return len(values)
"#,
        r#"
from bounds import has, size
from bag import Bag


def main() -> None:
    bag = Bag(items=[1, 2, 3])
    println(f"{has(bag, 2)} {has(bag, 9)} {size(bag)}")
"#,
    )
}

/// The standard prelude and an explicit import select the same indexing trait declarations.
#[test]
fn prelude_indexing_traits_as_bare_bounds() -> Result<(), Box<dyn std::error::Error>> {
    check_prelude_bound(
        "std.traits.indexing",
        r#"
pub trait Index[K, V]:
    def __getitem__(self, key: K) -> V
pub trait IndexMut[K, V]:
    def __setitem__(self, key: K, value: V) -> None
pub trait Sliceable[T]:
    def __getslice__(self, start: Option[int], end: Option[int], step: Option[int]) -> list[T]
"#,
        "letters",
        r#"
from std.traits.indexing import Index, IndexMut, Sliceable


pub model Letters with Index[int, str], IndexMut[int, str], Sliceable[str]:
    pub values: list[str]

    def __getitem__(self, key: int) -> str:
        return self.values[key]

    def __setitem__(self, key: int, value: str) -> None:
        println(f"set {key} {value}")

    def __getslice__(self, start: Option[int], end: Option[int], step: Option[int]) -> list[str]:
        return self.values[0:2]
"#,
        r#"
"""Generic functions bounded by the prelude's indexing traits, with no import: the prelude makes them ambient."""


pub def first[T with Index[int, str]](values: T) -> str:
    return values[0]


pub def replace_first[T with IndexMut[int, str]](mut values: T, value: str) -> None:
    values[0] = value


pub def kept[T with Sliceable[str]](values: T) -> T:
    return values
"#,
        r#"
from bounds import first, kept, replace_first
from letters import Letters


def main() -> None:
    letters = Letters(values=["a", "b", "c"])
    replace_first(Letters(values=["a", "b", "c"]), "z")
    println(f"{first(kept(letters))} {len(letters.values)}")
"#,
    )
}

/// The standard prelude and an explicit import select the same operator trait declarations.
#[test]
fn prelude_operator_traits_as_bare_bounds() -> Result<(), Box<dyn std::error::Error>> {
    check_prelude_bound(
        "std.traits.ops",
        r#"
pub trait Add[R, O]:
    def __add__(self, other: R) -> O
pub trait Sub[R, O]:
    def __sub__(self, other: R) -> O
pub trait Mul[R, O]:
    def __mul__(self, other: R) -> O
pub trait Div[R, O]:
    def __div__(self, other: R) -> O
pub trait Neg[O]:
    def __neg__(self) -> O
pub trait Mod[R, O]:
    def __mod__(self, other: R) -> O
"#,
        "money",
        r#"
from std.traits.ops import Add, Div, Mod, Mul, Neg, Sub


pub model Cents with Add[Cents, Cents], Sub[Cents, Cents], Mul[Cents, Cents], Div[Cents, Cents], Neg[Cents], Mod[Cents, Cents]:
    pub value: int

    def __add__(self, other: Cents) -> Cents:
        return Cents(value=self.value + other.value)

    def __sub__(self, other: Cents) -> Cents:
        return Cents(value=self.value - other.value)

    def __mul__(self, other: Cents) -> Cents:
        return Cents(value=self.value * other.value)

    def __div__(self, other: Cents) -> Cents:
        return Cents(value=self.value // other.value)

    def __neg__(self) -> Cents:
        return Cents(value=0 - self.value)

    def __mod__(self, other: Cents) -> Cents:
        return Cents(value=self.value % other.value)
"#,
        r#"
"""Generic functions bounded by the prelude's operator traits, with no import: the prelude makes them ambient."""


pub def plus[T with Add[T, T]](a: T, b: T) -> T:
    return a + b


pub def minus[T with Sub[T, T]](a: T, b: T) -> T:
    return a - b


pub def times[T with Mul[T, T]](a: T, b: T) -> T:
    return a * b


pub def over[T with Div[T, T]](a: T, b: T) -> T:
    return a / b


pub def negated[T with Neg[T]](a: T) -> T:
    return -a


pub def modulo[T with Mod[T, T]](a: T, b: T) -> T:
    return a % b
"#,
        r#"
from bounds import minus, modulo, negated, over, plus, times
from money import Cents


def main() -> None:
    a = Cents(value=3)
    b = Cents(value=2)
    six = Cents(value=6)
    println(
        f"{plus(a, b).value} {minus(a, b).value} {times(a, b).value} {over(six, b).value} {negated(a).value} "
        + f"{modulo(a, b).value}",
    )
"#,
    )
}

/// A generic callable can obtain a requirement from a trait used in its signature (#196).
#[test]
fn trait_type_in_a_generic_callable_signature_supplies_its_bound() -> Result<(), Box<dyn std::error::Error>> {
    let program = parse(
        r#"
"""Issue #196: infer generic bounds required by trait return types."""


pub trait DataSet[T with Clone]:
    def tag(self) -> T: ...


pub trait BoundedDataSet[T with Clone] with DataSet[T]:
    def bound(self) -> T: ...


pub def upcast_bounded_to_dataset[T](value: BoundedDataSet[T]) -> DataSet[T]:
    return value


pub def upcast_bounded_to_bounded[T](value: BoundedDataSet[T]) -> BoundedDataSet[T]:
    return value


model Holder[T with Clone] with BoundedDataSet:
    value: T

    def tag(self) -> T:
        return self.value

    def bound(self) -> T:
        return self.value


pub def main() -> None:
    holder = Holder(value=5)
    println(upcast_bounded_to_dataset(holder).tag())
    println(upcast_bounded_to_bounded(Holder(value=5)).bound())
"#,
    )?;
    TypeChecker::new()
        .check_test_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;

    let provider_source = r#"
pub trait Mark:
    def mark(self) -> int

pub trait DataSet[T with Mark]:
    def tag(self) -> int

pub model Row[T with Mark] with DataSet[T]:
    pub value: T

    def tag(self) -> int:
        return 1

pub def from_return[T](value: T) -> DataSet[T]:
    return Row(value=value)

pub model Projector:
    pub def from_return[T](self, value: T) -> DataSet[T]:
        return Row(value=value)
"#;
    let provider = parse(provider_source)?;
    let mut checker = TypeChecker::new();
    let module = vec!["provider".to_owned()];
    checker.set_current_module_path(Some(module.clone()));
    checker
        .check_test_program(&provider)
        .map_err(|errors| format!("{errors:?}"))?;

    use crate::api_metadata::{ApiDeclaration, collect_checked_api_metadata};
    let api = collect_checked_api_metadata(&provider, &checker, module);
    let params = api
        .declarations
        .iter()
        .filter_map(|declaration| match declaration {
            ApiDeclaration::Function(function) if function.name == "from_return" => Some(&function.type_params),
            ApiDeclaration::Model(model) if model.name == "Projector" => model
                .methods
                .iter()
                .find(|method| method.name == "from_return")
                .map(|method| &method.type_params),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(params.len(), 2);
    for declaration_params in params {
        let [binder] = declaration_params.as_slice() else {
            return Err("expected one generic binder".into());
        };
        let [bound] = binder.bounds.as_slice() else {
            return Err("expected one checked bound".into());
        };
        assert_eq!(binder.name, "T");
        assert_eq!(bound.name, "Mark");
        assert!(!bound.inferred, "the bound participates in ordinary call conformance");
    }

    for (imports, call) in [
        ("", "from_return(Plain(value=1))"),
        ("", "Projector().from_return(Plain(value=1))"),
        ("from provider import from_return\n", "from_return(Plain(value=1))"),
        (
            "from provider import Projector\n",
            "Projector().from_return(Plain(value=1))",
        ),
    ] {
        let own_declarations = if imports.is_empty() { provider_source } else { "" };
        let source =
            format!("{imports}{own_declarations}\nmodel Plain:\n    value: int\n\ndef main() -> None:\n    {call}\n");
        let external = [("provider", &provider)];
        let dependencies = if imports.is_empty() {
            &[][..]
        } else {
            external.as_slice()
        };
        let error = one_type_error(&source, dependencies)?;
        assert!(
            error.message.contains("requires 'Mark' but got 'Plain'"),
            "{}",
            error.message
        );
    }
    let sibling_binders = parse(
        r#"
trait Mark[Item]:
    def mark(self) -> Item

trait Paired[Source, Target with Mark[Source]]:
    def target(self) -> Target

def keep[Target, Source](pair: Paired[Target, Source]) -> Paired[Target, Source]:
    return pair
"#,
    )?;
    TypeChecker::new()
        .check_test_program(&sibling_binders)
        .map_err(|errors| format!("{errors:?}").into())
}
