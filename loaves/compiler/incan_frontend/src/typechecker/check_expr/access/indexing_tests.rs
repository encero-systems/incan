//! Indexing or slicing a value that cannot be indexed or sliced is refused by the checker at the expression, so a
//! check that passes has given every index and slice a type (#3885).

use crate::diagnostics::CompileError;
use crate::typechecker::TypeChecker;

/// Check `source` and return its one error, which must be at the expression `at`.
fn refusal_at(source: &str, at: &str) -> Result<CompileError, Box<dyn std::error::Error>> {
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut checker = TypeChecker::new();
    let errors = checker
        .check_test_program(&program)
        .err()
        .ok_or_else(|| format!("the check accepts `{at}`"))?;
    assert_eq!(errors.len(), 1, "one refusal, at `{at}`: {errors:?}");
    let error = errors.into_iter().next().ok_or("missing refusal")?;
    let start = source.rfind(at).ok_or("the source has no such expression")?;
    assert_eq!(
        (error.span.start, error.span.end),
        (start, start + at.len()),
        "the refusal is at `{at}`"
    );
    Ok(error)
}

/// A function whose body binds `x` to `value` and then reads `expression`.
fn reading(value: &str, expression: &str) -> String {
    format!("def make() -> int:\n    return 1\n\n\ndef main() -> None:\n    x = {value}\n    y = {expression}\n")
}

#[test]
fn indexing_a_value_without_elements_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let cases = [
        ("len([1])", "int"),
        ("1.5", "float"),
        ("True", "bool"),
        ("make", "() -> int"),
    ];
    for (value, type_name) in cases {
        for index in ["x[0]", "x[\"a\"]"] {
            let error = refusal_at(&reading(value, index), index)?;
            assert_eq!(error.message, format!("Type '{type_name}' is not indexable"));
        }
    }
    Ok(())
}

#[test]
fn slicing_a_value_without_slicing_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let cases = [
        ("len([1])", "int"),
        ("1.5", "float"),
        ("True", "bool"),
        ("make", "() -> int"),
        ("{\"a\": 1}", "dict[str, int]"),
        ("{1, 2}", "set[int]"),
        ("(1, \"a\")", "(int, str)"),
        ("Some(1)", "Option[int]"),
    ];
    for (value, type_name) in cases {
        for slice in ["x[0:1]", "x[0:2:1]"] {
            let error = refusal_at(&reading(value, slice), slice)?;
            assert_eq!(
                error.message,
                format!("Type '{type_name}' has no method '__getslice__(...)'")
            );
        }
    }
    Ok(())
}

#[test]
fn an_untyped_indexed_value_is_refused_once() -> Result<(), Box<dyn std::error::Error>> {
    for expression in ["missing[0]", "missing[0:1]"] {
        let source = format!("def main() -> None:\n    y = {expression}\n");
        let error = refusal_at(&source, "missing")?;
        assert!(
            error.message.contains("missing"),
            "the refusal names the unknown value: {}",
            error.message
        );
    }
    Ok(())
}
