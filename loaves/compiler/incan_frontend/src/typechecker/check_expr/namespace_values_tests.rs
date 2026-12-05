//! A name that denotes a namespace is read only as one: a member is resolved through it, and anywhere else it is
//! refused at the name as a module that is not a value (#3918).

use crate::ast::Program;
use crate::diagnostics::CompileError;
use crate::typechecker::TypeChecker;

/// A source module with a function, imported as `helpers`.
const HELPERS: &str = "pub def ping() -> int:\n    return 3\n";

/// Parse a fixture without losing lexer or parser errors.
fn parse(source: &str) -> Result<Program, Box<dyn std::error::Error>> {
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    Ok(crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?)
}

/// Check `source` against the `helpers` module and return its errors, empty when the check accepts it.
fn check(source: &str) -> Result<Vec<CompileError>, Box<dyn std::error::Error>> {
    let program = parse(source)?;
    let helpers = parse(HELPERS)?;
    let mut checker = TypeChecker::new();
    Ok(checker
        .check_test_program_with_imports(&program, &[("helpers", &helpers)])
        .err()
        .unwrap_or_default())
}

/// The one refusal of `source`, which must be at the last `helpers` it spells.
fn refusal(source: &str) -> Result<CompileError, Box<dyn std::error::Error>> {
    let errors = check(source)?;
    assert_eq!(errors.len(), 1, "one refusal, at the module name: {errors:?}");
    let error = errors.into_iter().next().ok_or("missing refusal")?;
    let start = source.rfind("helpers").ok_or("the source has no module name")?;
    assert_eq!((error.span.start, error.span.end), (start, start + "helpers".len()));
    assert_eq!(error.message, "'helpers' is a module, which is not a value");
    assert!(!error.hints().is_empty(), "the refusal names a fix");
    Ok(error)
}

/// A local assignment requires a value, so the diagnostic identifies the module name at the assignment.
#[test]
fn a_module_bound_to_a_name_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    refusal("import helpers\n\ndef main() -> None:\n    m = helpers\n")?;
    Ok(())
}

/// Supplying a call parameter's destination type leaves the namespace rule in effect at the argument.
#[test]
fn a_module_passed_as_an_argument_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    refusal(
        "import helpers\n\ndef show(value: int) -> None:\n    println(value)\n\ndef main() -> None:\n    show(helpers)\n",
    )?;
    Ok(())
}

/// A return annotation establishes a value destination and the checker refuses the namespace at its written name.
#[test]
fn a_module_returned_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    refusal("import helpers\n\ndef pick() -> int:\n    return helpers\n\ndef main() -> None:\n    println(pick())\n")?;
    Ok(())
}

/// Both imports lead to the same callable, and its results are available to the enclosing arithmetic expression.
#[test]
fn a_module_member_is_read_through_the_module_and_its_alias() -> Result<(), Box<dyn std::error::Error>> {
    let errors =
        check("import helpers\nimport helpers as h\n\ndef main() -> None:\n    println(helpers.ping() + h.ping())\n")?;
    assert!(
        errors.is_empty(),
        "a member read through a module is accepted: {errors:?}"
    );
    Ok(())
}
