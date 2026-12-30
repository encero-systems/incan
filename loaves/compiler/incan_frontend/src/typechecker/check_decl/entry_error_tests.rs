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
    entry_shapes_agree_with_their_published_declarations()?;
    literal_exit_statuses_are_checked_only_at_selected_entries()?;
    Ok(())
}

/// Fresh and restored declarations enforce the same entry ABI, including aliases, async output and parameters.
fn entry_shapes_agree_with_their_published_declarations() -> Result<(), Box<dyn std::error::Error>> {
    use crate::ast::Declaration;
    use crate::typechecker::TypeChecker;

    for (signature, body, admitted) in [
        ("def main() -> None", "pass", true),
        ("def main() -> int", "return 7", true),
        ("def main() -> Outcome", "return Ok(None)", true),
        ("def main() -> Text", "return \"text\"", false),
        ("def main() -> Result[None, str]", "return Ok(None)", true),
        ("def main() -> Result[None, Union[int, str]]", "return Err(7)", true),
        ("async def main() -> None", "pass", true),
        ("async def main() -> Result[None, str]", "return Ok(None)", true),
        (
            "async def main() -> Result[None, Union[int, str]]",
            "return Err(7)",
            true,
        ),
        ("async def main() -> Result[int, str]", "return Ok(3)", true),
        ("def main() -> Result[str, str]", "return Ok(\"text\")", false),
        ("def main() -> str", "return \"text\"", false),
        ("def main() -> bool", "return True", false),
        ("def main() -> Result[int, str]", "return Ok(7)", true),
        ("async def main() -> int", "return 7", true),
        ("def main(value: int) -> None", "pass", false),
        ("def main[T]() -> None", "pass", false),
    ] {
        let source = format!("type Outcome = Result[None, str]\ntype Text = str\n\n{signature}:\n    {body}\n");
        let tokens = crate::lexer::lex(&source).map_err(|errors| format!("{errors:?}"))?;
        let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let mut checker = TypeChecker::new();
        checker.set_current_module_path(Some(vec!["entry".into()]));
        checker.set_current_package_identity(Some("entry".into()));
        checker
            .check_test_program(&program)
            .map_err(|errors| format!("{errors:?}"))?;
        let declaration = program
            .declarations
            .iter()
            .find(|declaration| matches!(&declaration.node, Declaration::Function(function) if function.name == "main"))
            .ok_or("no entry declaration")?;
        let Declaration::Function(function) = &declaration.node else {
            return Err("entry is not a function".into());
        };
        let binding = checker
            .declaration_view()
            .function(declaration.span)
            .ok_or("no entry signature")?;
        let error = crate::typechecker::program_entry::checked_entry_error(
            function,
            binding,
            declaration.span,
            checker.type_info().declarations.invalid_exit_status,
        );
        assert_eq!(error.is_none(), admitted, "{signature}");
        let published = crate::api_metadata::checked_program_entry(&program, &checker, "entry", vec!["entry".into()])
            .ok_or_else(|| format!("no published entry for {signature}"))?;
        let restored = crate::typechecker::program_entry::published_entry_error(&published.function);
        assert_eq!(restored.is_none(), admitted, "{signature}");
        if let Some(error) = error {
            let restored = restored.ok_or("published entry was accepted")?;
            assert_eq!(restored.message, error.message, "{signature}");
            assert_eq!(restored.span, error.span, "{signature}");
        }
    }
    Ok(())
}

/// Direct and Ok literals are checked at selection, including nested branches; helpers retain ordinary int values.
fn literal_exit_statuses_are_checked_only_at_selected_entries() -> Result<(), Box<dyn std::error::Error>> {
    use crate::ast::Declaration;
    use crate::typechecker::TypeChecker;

    for (signature, body, admitted) in [
        ("def main() -> int", "return 4294967295", true),
        ("def main() -> int", "return -2147483648", true),
        ("def main() -> int", "return 4294967296", false),
        ("async def main() -> int", "return (-2147483649)", false),
        ("def main() -> Result[int, str]", "return Ok(4294967296)", false),
        ("async def main() -> Result[int, str]", "return Ok(-2147483649)", false),
        (
            "def main() -> int",
            "if True:\n        return 4294967296\n    return 0",
            false,
        ),
        ("def main() -> int", "value = 4294967296\n    return value", true),
        ("def main() -> Result[int, int]", "return Err(4294967296)", true),
    ] {
        let source = format!("def helper() -> int:\n    return 4294967296\n\n{signature}:\n    {body}\n");
        let tokens = crate::lexer::lex(&source).map_err(|errors| format!("{errors:?}"))?;
        let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let mut checker = TypeChecker::new();
        checker.set_current_package_identity(Some("entry".into()));
        checker.set_current_module_path(Some(vec!["entry".into()]));
        checker
            .check_test_program(&program)
            .map_err(|errors| format!("{errors:?}"))?;
        let declaration = program.declarations.last().ok_or("no entry")?;
        let Declaration::Function(function) = &declaration.node else {
            return Err("entry is not a function".into());
        };
        let binding = checker
            .declaration_view()
            .function(declaration.span)
            .ok_or("no binding")?;
        let error = crate::typechecker::program_entry::checked_entry_error(
            function,
            binding,
            declaration.span,
            checker.type_info().declarations.invalid_exit_status,
        );
        assert_eq!(error.is_none(), admitted, "{signature}: {body}: {error:?}");
        let published = crate::api_metadata::checked_program_entry(&program, &checker, "entry", vec!["entry".into()])
            .ok_or("no published entry")?;
        assert_eq!(published.invalid_exit_status.is_none(), admitted, "{signature}: {body}");
        if let Some(error) = error {
            assert!(error.message.contains("32-bit"), "{error:?}");
        }
    }
    Ok(())
}
