//! A Callable argument or binding refused for a parameter default its expected shape promises.

use crate::diagnostics::CompileError;

/// Check `source` with the standard `Callable` declared and return its errors.
fn check_errors(source: &str) -> Result<Vec<CompileError>, Box<dyn std::error::Error>> {
    crate::typechecker::diagnostic_test_support::source_errors(source, true)
}

/// A value given where a Callable type promises a keyword default it does not declare is refused: the refusal prints
/// the two shapes apart, with their parameter names and defaults, and the hint, decided from the typed parameters,
/// names the default and what the value can do (a closure cannot declare one, a function can). A value that is not a
/// Callable gets no such hint.
#[test]
fn a_closure_for_a_callable_with_a_default_is_refused_with_the_default_shown() -> Result<(), Box<dyn std::error::Error>>
{
    let declarations = "def run(render: Callable[(str, count: int = ...) -> str]) -> str:\n    return render(\"a\")\n\n\
                        def run_bound[F with Callable[(str, count: int = ...) -> str]](render: F) -> str:\n    return \
                        render(\"a\")\n\ndef plain(text: str, count: int) -> str:\n    return text\n\n";
    let closure = "The Callable type lets a caller omit 'count', and a closure cannot declare a default: pass a \
                   function that declares the default, or drop it from the Callable type";
    let function = "The Callable type lets a caller omit 'count': declare the default on the function, or drop it from the \
         Callable type";
    let value = "The Callable type lets a caller omit 'count': declare the default where the value is defined, or drop \
                 it from the Callable type";
    for (body, subject, hint) in [
        (
            "    println(run((text, count) => text + str(count)))\n",
            "Argument 'render' of 'run'",
            Some(closure),
        ),
        (
            "    render: Callable[(str, count: int = ...) -> str] = (text, count) => text + str(count)\n",
            "Assignment to 'render'",
            Some(closure),
        ),
        (
            "    println(run_bound((text, count) => text + str(count)))\n",
            "Call to 'run_bound'",
            Some(closure),
        ),
        (
            "    println(run(plain))\n",
            "Argument 'render' of 'run'",
            Some(function),
        ),
        (
            "    held = (text, count) => text + str(count)\n    println(run(held))\n",
            "Argument 'render' of 'run'",
            Some(closure),
        ),
        ("    println(run(5))\n", "Argument 'render' of 'run'", None),
    ] {
        let errors = check_errors(&format!("{declarations}def main() -> None:\n{body}"))?;
        let refusal = errors
            .iter()
            .find(|error| error.message.starts_with(subject))
            .ok_or_else(|| format!("expected `{subject}`: {errors:?}"))?;
        let defaults = refusal
            .hints()
            .iter()
            .filter(|text| text.starts_with("The Callable type lets a caller omit"))
            .collect::<Vec<_>>();
        assert_eq!(defaults, hint.iter().collect::<Vec<_>>(), "{body}: {refusal:?}");
        if hint.is_some() && !subject.starts_with("Call to") && !body.contains("held") {
            let shapes = refusal
                .message
                .split_once("expected '")
                .and_then(|(_, rest)| rest.split_once("', found '"))
                .ok_or_else(|| format!("no shapes in {refusal:?}"))?;
            assert!(
                shapes.0.contains("count: Int = ...") && shapes.0 != shapes.1.trim_end_matches('\''),
                "{body}: {refusal:?}"
            );
        }
    }
    // The argument and the assignment print both shapes whole: the expected one with its default, the closure's with
    // its parameter names.
    for (body, expected) in [
        (
            "    println(run((text, count) => text + str(count)))\n",
            "Argument 'render' of 'run' has type mismatch: expected 'Callable[(Str, count: Int = ...) -> Str]', found \
             '(text: Str, count: Int) -> Str'",
        ),
        (
            "    render: Callable[(str, count: int = ...) -> str] = (text, count) => text + str(count)\n",
            "Assignment to 'render' has type mismatch: expected 'Callable[(Str, count: Int = ...) -> Str]', found \
             '(text: Str, count: Int) -> Str'",
        ),
    ] {
        let errors = check_errors(&format!("{declarations}def main() -> None:\n{body}"))?;
        assert!(
            errors.iter().any(|error| error.message == expected),
            "{body}: {errors:?}"
        );
    }
    // A forwarded Callable parameter is neither a closure nor a function: the default is declared where it is defined.
    let errors = check_errors(&format!(
        "{declarations}def forward(render: Callable[(str, int) -> str]) -> str:\n    return run(render)\n"
    ))?;
    let refusal = errors
        .iter()
        .find(|error| error.message.starts_with("Argument 'render' of 'run'"))
        .ok_or_else(|| format!("{errors:?}"))?;
    assert!(refusal.hints().iter().any(|hint| hint == value), "{refusal:?}");
    Ok(())
}
