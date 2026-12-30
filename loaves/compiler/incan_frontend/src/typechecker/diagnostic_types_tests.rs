pub(crate) mod published_prelude;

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

/// Direct and fixed unpack arguments prefer the same overload when only one needs a scalar conversion.
#[test]
fn fixed_call_unpacks_preserve_scalar_overload_ranking() -> Result<(), Box<dyn std::error::Error>> {
    let program = parse(
        r#"type Positive = int[gt=0]

def choose(value: Positive) -> str:
    return "positive"

def choose(value: int) -> int:
    return value

def main() -> None:
    direct: int = choose(5)
    positional: int = choose(*(5,))
    keyword: int = choose(**{"value": 5})
    positive: Positive = 5
    exact: str = choose(**{"value": positive})
"#,
    )?;
    TypeChecker::new()
        .check_test_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;
    Ok(())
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

/// A newtype's bound method is a function value. Printing it fails, and reading its payload retains the source type.
#[test]
fn local_newtype_method_diagnostic_names_the_declaration() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"type Meters = newtype int:
    pub def doubled(self) -> int:
        return self.0 * 2

def main() -> None:
    println(Meters(3).doubled)
"#;
    let error = one_type_error(source, &[])?;
    assert_eq!(error.message, "'println' cannot print a function");
    assert_eq!(code_for_error(&error, DiagnosticPhase::Typecheck), "INCAN-T0103");

    let source = r#"type Box[T] = newtype T

def main() -> None:
    value: str = Box[int](7).0
"#;
    let error = one_type_error(source, &[])?;
    assert!(error.message.contains("expected 'Str', found 'Int'"), "{error:?}");
    Ok(())
}

/// Refuse an invalid generic newtype use at the argument or projection that violates its checked contract.
#[test]
fn generic_newtype_refusals_name_the_written_type() -> Result<(), Box<dyn std::error::Error>> {
    for (expression, message) in [
        ("Box[str](7)", "expected 'Str', found 'Int'"),
        ("Box[int](value=7)", "requires exactly one positional underlying value"),
        ("Box[int](7).1", "Type 'Box' has no field '1'"),
    ] {
        let source = format!("type Box[T] = newtype T\n\ndef main() -> None:\n    value = {expression}\n");
        let error = one_type_error(&source, &[])?;
        assert!(error.message.contains(message), "{error:?}");
        assert_eq!(code_for_error(&error, DiagnosticPhase::Typecheck), "INCAN-T0001");
    }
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

    let field = canonical_public_library_type_name("std/primitives", "primitives::reflection::FieldInfo");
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

/// Report a forwarded requirement at the call that binds it to a concrete type (#3916).
#[test]
fn forwarded_bound_rejects_the_concrete_argument() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
model Plain:
    value: int

def same[T with PartialEq](value: T) -> bool:
    return value == value

def forward[U](value: U) -> bool:
    return same(value)

def main() -> None:
    forward(Plain(value=1))
"#;
    let error = one_type_error(source, &[])?;
    assert!(error.message.contains("Call to 'forward' violates generic bound"));
    assert!(error.message.contains("requires 'PartialEq' but got 'Plain'"));
    Ok(())
}

/// A caller's type parameter bounded by a trait that shares the required trait's name but is another declaration
/// gets a hint naming the declaration the callee requires, not one asking for the bound it already declares.
#[test]
fn a_same_named_bound_of_another_declaration_names_the_required_one() -> Result<(), Box<dyn std::error::Error>> {
    let shapes = parse("pub trait Marker:\n    pass\n\npub def need[T with Marker](value: T) -> None:\n    pass\n")?;
    let source = r#"
from shapes import need

trait Marker:
    pass

def forward[U with Marker](value: U) -> None:
    need(value)
"#;
    let error = one_type_error(source, &[("shapes", &shapes)])?;
    assert!(
        error.message.contains("Call to 'need' violates generic bound"),
        "{}",
        error.message
    );
    let hints = error.hints().join("\n");
    assert!(hints.contains("'U' is declared with a 'Marker' bound"), "{hints}");
    assert!(hints.contains("different declaration"), "{hints}");
    assert!(
        !hints.contains("widen"),
        "the hint asks for a bound 'U' already declares: {hints}"
    );
    Ok(())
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
        assert!(error.message.contains("Payload[Int]"), "{}", error.message);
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
    assert!(error.message.contains("Payload[Str]"), "{}", error.message);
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

/// Trait annotations provide their exact declared and inherited instantiations as generic bounds (#3884).
#[test]
fn a_trait_argument_proves_its_own_instantiation() -> Result<(), Box<dyn std::error::Error>> {
    use crate::symbols::ResolvedType;
    use std::collections::HashMap;

    let source = r#"
trait Payload[T]:
    def item(self) -> T

model Holder[T with Payload[int]]:
    value: T

def keep(value: Payload[int]) -> None:
    holder = Holder[Payload[int]](value=value)
"#;
    let program = parse(source)?;
    let mut checker = TypeChecker::new();
    checker.set_current_module_path(Some(vec!["main".into()]));
    checker
        .check_test_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;

    let transitive = parse(
        r#"
trait Capability:
    def capability(self) -> int: ...

trait Ordered with Capability:
    def ordered(self) -> int: ...

def require_capability[T with Capability](value: T) -> T:
    return value

class Helpers:
    @staticmethod
    pub def require_capability[T with Capability](value: T) -> T:
        return value

def retain(value: Ordered) -> Ordered:
    return Helpers.require_capability(require_capability(value))
"#,
    )?;
    let mut checker = TypeChecker::new();
    checker.set_current_module_path(Some(vec!["main".into()]));
    checker
        .check_test_program(&transitive)
        .map_err(|errors| format!("{errors:?}"))?;

    let mut bound = super::nominal_type_param_bounds::builtin_bound("Capability");
    bound.module_path = Some(vec!["main".into()]);
    for (name, accepts) in [("Capability", true), ("Ordered", true), ("Helpers", false)] {
        assert_eq!(
            checker.type_satisfies_explicit_bound_info(&ResolvedType::Named(name.into()), &bound, &HashMap::new()),
            accepts,
            "{name} against Capability",
        );
    }
    bound.name = "Ordered".into();
    assert!(!checker.type_satisfies_explicit_bound_info(
        &ResolvedType::Named("Capability".into()),
        &bound,
        &HashMap::new(),
    ));
    bound.name = "Capability".into();
    bound.module_path = Some(vec!["unrelated".into()]);
    assert!(!checker.type_satisfies_explicit_bound_info(
        &ResolvedType::Named("Ordered".into()),
        &bound,
        &HashMap::new(),
    ));
    Ok(())
}

/// A manifest-owned program proves inherited trait and `Self` bounds through its package declarations.
#[test]
fn package_owned_program_preserves_supertrait_bound_identity() -> Result<(), Box<dyn std::error::Error>> {
    let program = parse(
        r#"
trait Capability:
    def capability(self) -> int: ...

trait Ordered with Capability:
    def ordered(self) -> int: ...

def require_capability[T with Capability](value: T) -> T:
    return value

class Helpers:
    @staticmethod
    pub def require_capability[T with Capability](value: T) -> T:
        return value

def retain_ordered(value: Ordered) -> Ordered:
    return Helpers.require_capability(require_capability(value))

trait Root[T]:
    pass

def describe_root[T with Root[int]]() -> int:
    return 42

def retain[T with Root[E], E](value: T) -> Option[E]:
    return None

trait Middle[T] with Root[T]:
    pass

trait Leaf with Middle[int]:
    @staticmethod
    def answer() -> int:
        return describe_root[Self]()

    def value(self) -> Option[int]:
        return retain(self)
"#,
    )?;
    let mut checker = TypeChecker::new();
    checker.set_current_module_path(Some(vec!["main".into()]));
    checker.set_current_package_identity(Some("bound_project".into()));
    checker
        .check_test_program(&program)
        .map_err(|errors| format!("{errors:?}"))?;
    assert_eq!(
        checker.resolve_bound_trait_path("Root"),
        Some((vec!["pub".into(), "bound_project".into(), "main".into()], "Root".into())),
    );
    assert_eq!(
        checker.resolve_bound_trait_path("pub::external::bounds::Root"),
        Some((vec!["pub".into(), "external".into(), "bounds".into()], "Root".into(),)),
    );
    Ok(())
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

    assert_trait_signature_bounds_are_published_and_checked()?;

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

/// Verify that checked API metadata and consumers agree on the signature's inferred trait obligations.
fn assert_trait_signature_bounds_are_published_and_checked() -> Result<(), Box<dyn std::error::Error>> {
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
    Ok(())
}
