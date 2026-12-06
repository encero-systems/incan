//! A method that a type parameter's bound declares is typed by that declaration on every form of the receiver: the
//! parameter, a shared borrow of it, a mutable borrow of it and a borrow of a borrow (#3892).

use super::{ResolvedType, Span, TypeChecker};
use crate::diagnostics::CompileError;
use crate::typechecker::helpers::option_ty;

const DECLARATIONS: &str = "trait Source[T]:
    def __next__(mut self) -> Option[T]: ...
    def peek(self) -> Option[T]: ...


trait Gauge:
    def level(self) -> int: ...
    def bump(mut self) -> int: ...


";

/// Check `body` as the body of `run`, whose parameters are `parameters`, after the shared declarations.
fn check_run(parameters: &str, body: &str) -> Result<(String, TypeChecker, Result<(), Vec<CompileError>>), String> {
    let source = format!("{DECLARATIONS}def run[I with (Source[int], Gauge)]({parameters}) -> None:\n{body}\n");
    let tokens = crate::lexer::lex(&source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut checker = TypeChecker::new();
    let result = checker.check_test_program(&program);
    Ok((source, checker, result))
}

/// The type the check recorded for the last occurrence of `expression` in `source`.
fn recorded<'a>(source: &str, checker: &'a TypeChecker, expression: &str) -> Option<&'a ResolvedType> {
    let start = source.rfind(expression)?;
    checker.type_info.expr_type(Span::new(start, start + expression.len()))
}

/// Preserve the declared return type through a direct receiver, a mutable borrow and a borrowed collection element.
#[test]
fn a_bound_method_is_typed_on_every_form_of_the_receiver() -> Result<(), Box<dyn std::error::Error>> {
    let forms = [
        ("mut x: I", "x", ""),
        ("r: BorrowedMut[I]", "r", ""),
        (
            "mut slot: Option[I]",
            "r",
            "    match slot.as_mut():\n        Some(r) =>\n",
        ),
        (
            "mut slots: list[Option[I]]",
            "r",
            "    match slots[0].as_mut():\n        Some(r) =>\n",
        ),
    ];
    let methods = [
        ("__next__()", option_ty(ResolvedType::Int)),
        ("peek()", option_ty(ResolvedType::Int)),
        ("bump()", ResolvedType::Int),
        ("level()", ResolvedType::Int),
    ];
    for (parameters, receiver, opening) in forms {
        for (method, declared) in &methods {
            let call = format!("{receiver}.{method}");
            let body = if opening.is_empty() {
                format!("    value = {call}\n")
            } else {
                format!("{opening}            value = {call}\n        None => pass\n")
            };
            let (source, checker, result) = check_run(parameters, &body)?;
            assert!(result.is_ok(), "`{call}` with `{parameters}` is accepted: {result:?}");
            assert_eq!(
                recorded(&source, &checker, &call),
                Some(declared),
                "`{call}` with `{parameters}`"
            );
        }
    }
    Ok(())
}

/// The outer shared borrow governs receiver access even when the value inside it holds a mutable borrow.
#[test]
fn a_shared_borrow_reaches_the_bound_s_shared_methods_only() -> Result<(), Box<dyn std::error::Error>> {
    for parameters in ["r: Borrowed[I]", "r: Borrowed[BorrowedMut[I]]"] {
        for (method, declared) in [("peek()", option_ty(ResolvedType::Int)), ("level()", ResolvedType::Int)] {
            let call = format!("r.{method}");
            let (source, checker, result) = check_run(parameters, &format!("    value = {call}\n"))?;
            assert!(result.is_ok(), "`{call}` with `{parameters}` is accepted: {result:?}");
            assert_eq!(
                recorded(&source, &checker, &call),
                Some(&declared),
                "`{call}` with `{parameters}`"
            );
        }
        let (_, _, result) = check_run(parameters, "    value = r.bump()\n")?;
        let errors = result
            .err()
            .ok_or("a mutable method through a shared borrow is accepted")?;
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(
            errors[0].message.contains("has no method 'bump(...)'"),
            "{}",
            errors[0].message
        );
    }
    Ok(())
}

/// Check `body` as the body of `main`, after a model `Plain` with no methods and a model `Shown` that defines `__str__`
/// and `__next__`.
fn check_main(body: &str) -> Result<(String, TypeChecker, Result<(), Vec<CompileError>>), String> {
    let source = format!(
        "model Plain:\n    value: int\n\n\nmodel Shown:\n    value: int\n\n    def __str__(self) -> str:\n        return \"shown\"\n\n    def __next__(mut self) -> Option[int]:\n        return Some(self.value)\n\n\ndef main() -> None:\n{body}\n"
    );
    let tokens = crate::lexer::lex(&source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    let mut checker = TypeChecker::new();
    let result = checker.check_test_program(&program);
    Ok((source, checker, result))
}

/// Check declared results for both builtin and model methods when the source explicitly spells the hook name.
#[test]
fn a_magic_method_called_by_name_is_typed_by_its_declaration() -> Result<(), Box<dyn std::error::Error>> {
    let cases = [
        (
            "    value = \"abcdef\"\n    part = value.__slice__(1, 3)\n",
            "value.__slice__(1, 3)",
            ResolvedType::Str,
        ),
        (
            "    shown = Shown(value=1)\n    text = shown.__str__()\n",
            "shown.__str__()",
            ResolvedType::Str,
        ),
        (
            "    mut shown = Shown(value=1)\n    item = shown.__next__()\n",
            "shown.__next__()",
            option_ty(ResolvedType::Int),
        ),
    ];
    for (body, call, declared) in cases {
        let (source, checker, result) = check_main(body)?;
        assert!(result.is_ok(), "`{call}` is accepted: {result:?}");
        assert_eq!(recorded(&source, &checker, call), Some(&declared), "`{call}`");
    }
    let (_, _, result) = check_main("    value = \"abcdef\"\n    text: list[str] = value.__slice__(1, 3)\n")?;
    let errors = result
        .err()
        .ok_or("a `str` slice called by name is accepted as a list")?;
    assert_eq!(errors.len(), 1, "{errors:?}");
    Ok(())
}

/// Named slicing uses its two required integer bounds and rejects both wrong arity and a text bound.
#[test]
fn a_string_slice_called_by_name_takes_two_int_bounds() -> Result<(), Box<dyn std::error::Error>> {
    for call in [
        "value.__slice__(1)",
        "value.__slice__(1, 2, 3)",
        "value.__slice__(1, \"b\")",
    ] {
        let (_, _, result) = check_main(&format!("    value = \"abcdef\"\n    part = {call}\n"))?;
        let errors = result.err().ok_or_else(|| format!("`{call}` is accepted"))?;
        assert_eq!(errors.len(), 1, "`{call}`: {errors:?}");
    }
    Ok(())
}

/// A hook absent from the checked receiver inventory reports its ordinary method diagnostic at the written call.
#[test]
fn a_magic_method_the_receiver_does_not_have_is_refused_at_the_call() -> Result<(), Box<dyn std::error::Error>> {
    let receivers = ["\"abc\"", "[1, 2]", "{\"a\": 1}", "Plain(value=1)"];
    let calls = ["__eq__(r)", "__iter__()", "__next__()", "__str__()", "__slice__(0, 1)"];
    for receiver in receivers {
        for call in calls {
            if receiver == "\"abc\"" && call.starts_with("__slice__") {
                continue;
            }
            let expression = format!("r.{call}");
            let (source, _, result) = check_main(&format!("    r = {receiver}\n    x = {expression}\n"))?;
            let errors = result
                .err()
                .ok_or_else(|| format!("`{expression}` on `{receiver}` is accepted"))?;
            assert_eq!(errors.len(), 1, "`{expression}` on `{receiver}`: {errors:?}");
            let name = &call[..call.find('(').ok_or("a call")?];
            assert!(
                errors[0].message.contains(&format!("has no method '{name}(...)'")),
                "{}",
                errors[0].message
            );
            let start = source.rfind(&expression).ok_or("the call")?;
            assert_eq!(
                (errors[0].span.start, errors[0].span.end),
                (start, start + expression.len())
            );
        }
    }
    Ok(())
}
