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
