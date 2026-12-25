//! A program entry's error type must have the Debug form its report prints.

use crate::typechecker::diagnostic_test_support::source_errors;

const ENTRY_ERROR_REPORT_CODE: &str = "INCAN-T0151";

/// A `main` whose errors are callables is refused at its return annotation, naming the callable; an error that is
/// text, a model, an enum or a union of them is accepted, as is a callable error of any other function.
#[test]
fn an_entry_error_without_debug_is_refused_at_the_annotation() -> Result<(), Box<dyn std::error::Error>> {
    let refused = "def main() -> Result[None, list[Callable[(int) -> int]]]:\n    return Ok(None)\n";
    let errors = source_errors(refused, true)?;
    let [error] = errors.as_slice() else {
        return Err(format!("expected one refusal, got {errors:?}").into());
    };
    assert_eq!(error.stable_code(), Some(ENTRY_ERROR_REPORT_CODE), "{error:?}");
    assert!(error.message.contains("does not support Debug"), "{}", error.message);
    let hints = error.hints().join("\n");
    assert!(hints.contains("cannot derive Debug"), "{hints}");
    let annotation = refused.find("Result").ok_or("no annotation")?;
    assert_eq!(error.span.start, annotation, "{error:?}");

    let accepted = r#"model Failure:
    reason: str

enum Kind:
    Missing
    Denied

def helper() -> Result[None, Callable[(int) -> int]]:
    return Ok(None)

def main() -> Result[None, Union[Failure, Kind, str]]:
    return Ok(None)
"#;
    let errors = source_errors(accepted, true)?;
    assert!(errors.is_empty(), "{errors:?}");
    Ok(())
}
