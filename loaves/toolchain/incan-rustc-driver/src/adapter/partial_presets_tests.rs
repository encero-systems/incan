//! A partial's copied preset and override each receive the target's call-scoped loan.

use super::{verify_checked_program, verify_program_status};

/// The unchanged behavior case observes the scalar snapshot after changing the original place.
#[test]
fn partial_presets_copy_a_borrowed_scalar_at_construction() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"# behavior: a local partial copies a Copy preset of a borrowed parameter when it is built, so a later change of the place does not reach it
# expect-stdout:
#   2 3

def read(value: Borrowed[int]) -> int:
    """Read an explicitly borrowed input."""
    return int(value)


def main() -> None:
    mut value = 2
    held = partial read(value=value)
    value = 3
    println(f"{held()} {value}")
"#;
    let output = verify_program_status(source, "partial-copy-preset", 0)?;
    assert_eq!(output.stdout, b"2 3\n");
    Ok(())
}

/// Supplied and omitted scalar presets have independent call loans and keep the original snapshot.
#[test]
fn partial_presets_accept_supplied_and_omitted_borrowed_inputs() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(
        r#"def read(value: Borrowed[int]) -> int:
    return int(value)

def main() -> None:
    mut value = 2
    held = partial read(value=value)
    value = 3
    assert held(value=value) == 3
    assert held() == 2
    assert held(value=4) == 4
    assert held() == 2
"#,
        "partial-overrides",
    )
}

/// A retained non-Copy preset from a borrowed input is refused with its source name before native lowering.
#[test]
fn partial_presets_refuse_an_escaping_borrowed_place() -> Result<(), Box<dyn std::error::Error>> {
    use incan_frontend::{lexer, parser, typechecker::TypeChecker};

    let source = r#"def read(items: Borrowed[list[int]]) -> int:
    return len(items)

def escape(items: Borrowed[list[int]]) -> Callable[(Borrowed[list[int]]) -> int]:
    return partial read(items=items)
"#;
    let tokens = lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut checker = TypeChecker::new();
    checker.set_loaves(crate::adapter::fixture_prelude::selected()?);
    let errors = checker
        .check_program(&program)
        .err()
        .ok_or("an escaping borrowed preset was accepted")?;
    let diagnostic = format!("{errors:?}");
    assert!(diagnostic.contains("items"), "{diagnostic}");
    assert!(diagnostic.contains("borrow"), "{diagnostic}");
    Ok(())
}
