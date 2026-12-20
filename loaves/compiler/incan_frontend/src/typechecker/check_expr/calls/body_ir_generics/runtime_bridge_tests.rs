//! A runtime callback bound closes a call's type parameters from a function item and from a callable value alike.

use crate::ast::Program;
use crate::typechecker::TypeChecker;

/// A provider module whose `arm` learns its value and result types only from the callback bound, as `std.async.race`'s
/// `arm` does when its awaitable cannot.
const RACE: &str = "from rust::incan_std_async::race import RuntimeRaceCallback\n\npub def arm[T, R, OnWin with RuntimeRaceCallback[T, R]](name: str, on_win: OnWin) -> list[R]:\n    return []\n";

/// Parse a test source without losing lexer or parser errors.
fn parse(source: &str) -> Result<Program, Box<dyn std::error::Error>> {
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    Ok(crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?)
}

/// A callable value passed as the callback determines `T` and `R` as a function item does, also in a generic wrapper
/// whose own type parameter is the callback's result (F63).
#[test]
fn a_callable_value_callback_determines_the_arm_types() -> Result<(), Box<dyn std::error::Error>> {
    let race = parse(RACE)?;
    let program = parse(
        "from race import arm\n\ndef label(source: str) -> str:\n    return source\n\ndef with_item() -> list[str]:\n    return arm(\"origin\", label)\n\ndef with_value(on_win: Callable[(str) -> str]) -> list[str]:\n    return arm(\"origin\", on_win)\n\ndef generic_value[R](on_win: Callable[(str) -> R]) -> list[R]:\n    return arm(\"origin\", on_win)\n",
    )?;
    let directory = tempfile::tempdir()?;
    let mut checker = TypeChecker::new();
    checker.set_loaves(crate::typechecker::diagnostic_test_support::callable_prelude(
        directory.path(),
    )?);
    let checked = checker.check_test_program_with_imports(&program, &[("race", &race)]);
    assert!(checked.is_ok(), "{checked:?}");
    Ok(())
}
