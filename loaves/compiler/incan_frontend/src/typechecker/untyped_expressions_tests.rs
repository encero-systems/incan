//! An expression of an accepted module left without a type is refused once, at the expression, and never on top of
//! another diagnostic (#3918).

use crate::ast::{Program, Span};
use crate::diagnostics::CompileError;
use crate::symbols::ResolvedType;
use crate::typechecker::TypeChecker;
use crate::typechecker::helpers::{dict_ty, list_ty, option_ty, set_ty};
use incan_lang::lang::surface::constructors::{self, ConstructorId};

/// Parse a fixture without losing lexer or parser errors.
fn parse(source: &str) -> Result<Program, Box<dyn std::error::Error>> {
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    Ok(crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?)
}

/// A checker whose module recorded one typed and one untyped expression, the latter at 10..14.
fn checker_with_an_untyped_expression() -> TypeChecker {
    let mut checker = TypeChecker::new();
    let expressions = &mut checker.type_info.expressions.expr_types;
    expressions.insert(Span::new(10, 14), ResolvedType::Unknown);
    expressions.insert(Span::new(20, 21), ResolvedType::Int);
    checker
}

/// The guard reports disjoint innermost expressions in source order without merging distinct expansions.
#[test]
fn an_untyped_expression_of_an_accepted_module_is_refused_once() {
    use super::{AssignmentCause, retain_longest_causes};

    let only_unknown = Span::new(8, 11);
    let mut causes = [None; 2];
    for (end, excluded) in [(20, None), (21, Some(only_unknown)), (22, Some(only_unknown))] {
        retain_longest_causes(
            &mut causes,
            AssignmentCause {
                span: Span::new(0, end),
                only_unknown: excluded,
            },
        );
    }
    assert_eq!(
        causes.map(|cause| cause.map(|cause| cause.span.end)),
        [Some(22), Some(20)]
    );

    let mut checker = checker_with_an_untyped_expression();
    let expressions = &mut checker.type_info.expressions.expr_types;
    for span in [
        Span::new(9, 15),
        Span::new(10, 15),
        Span::new(11, 16),
        Span::new(9, 15).with_expansion(Some([1; 32])),
    ] {
        expressions.insert(span, ResolvedType::Unknown);
    }
    checker.refuse_untyped_values();
    let ranges: Vec<_> = checker
        .errors
        .iter()
        .map(|error| (error.span.start, error.span.end))
        .collect();
    assert_eq!(ranges, [(9, 15), (10, 14), (11, 16)]);
    let error = &checker.errors[1];
    assert_eq!((error.span.start, error.span.end), (10, 14));
    assert_eq!(
        error.message,
        "the compiler could not determine the type of this expression"
    );
    assert_eq!(error.stable_code(), Some("INCAN-T0139"));
    assert_eq!(
        error.hints(),
        ["this is a gap in the compiler, not an error in your program: please report it with this expression"]
    );
    assert!(
        crate::diagnostics::explain("INCAN-T0139").is_some(),
        "the code has a catalog explanation"
    );
}

/// An existing error accounts for types left unknown during diagnostic recovery.
#[test]
fn an_untyped_expression_after_another_diagnostic_is_not_refused_again() {
    let mut checker = checker_with_an_untyped_expression();
    checker
        .errors
        .push(CompileError::type_error("earlier".to_string(), Span::new(0, 1)));
    checker.refuse_untyped_values();
    assert_eq!(
        checker.errors.len(),
        1,
        "the earlier diagnostic explains it: {:?}",
        checker.errors
    );
}

/// An ordinary source error suppresses the final unresolved-value refusal.
#[test]
fn an_ordinary_type_error_reports_only_its_own_error() -> Result<(), Box<dyn std::error::Error>> {
    let program = parse(
        "def main() -> None:\n    predicate = (item) => item == 7\n    value: int = \"text\"\n    println(value + missing())\n",
    )?;
    let mut checker = TypeChecker::new();
    let errors = checker
        .check_test_program_with_imports(&program, &[])
        .err()
        .unwrap_or_default();
    assert!(!errors.is_empty(), "the program is refused");
    assert!(
        errors.iter().all(|error| error.stable_code() != Some("INCAN-T0139")),
        "no gap refusal on top of the program's own errors: {errors:?}"
    );
    Ok(())
}

/// A closure with no expected signature refuses the parameter, even when its body ignores it.
#[test]
fn an_untyped_binding_is_refused_at_the_parameter() -> Result<(), Box<dyn std::error::Error>> {
    for (body, parameter) in [("true", "unused"), ("item == item", "item")] {
        let source = format!("def main() -> None:\n    predicate = ({parameter}) => {body}\n");
        let mut checker = TypeChecker::new();
        let errors = checker
            .check_test_program_with_imports(&parse(&source)?, &[])
            .err()
            .unwrap_or_default();
        assert_eq!(errors.len(), 1, "{errors:?}");
        let error = &errors[0];
        assert_eq!(error.stable_code(), Some("INCAN-T0139"));
        assert_eq!(source.get(error.span.start..error.span.end), Some(parameter));
        assert!(error.message.contains(parameter));
        assert!(error.hints().iter().any(|hint| hint.contains("function type")));
    }
    Ok(())
}

/// An undetermined empty subject refuses once even when an OR-pattern binds its payload twice.
#[test]
fn an_undetermined_match_subject_is_refused_once() -> Result<(), Box<dyn std::error::Error>> {
    let source = "def main() -> None:\n    value = None\n    match value:\n        case Some(item) | Some(item):\n            println(item)\n        case None:\n            pass\n";
    let errors = TypeChecker::new()
        .check_test_program_with_imports(&parse(source)?, &[])
        .err()
        .unwrap_or_default();
    assert_eq!(errors.len(), 1, "{errors:?}");
    let error = &errors[0];
    assert_eq!(error.stable_code(), Some("INCAN-T0156"));
    assert_eq!(source.find("value"), Some(error.span.start));
    Ok(())
}

/// Match arms and empty local initializers retain the concrete carrier determined by their body.
#[test]
fn match_carrier_inference_reaches_the_arm_expression() -> Result<(), Box<dyn std::error::Error>> {
    let absent = constructors::as_str(ConstructorId::None);
    for (first, second) in [(absent, "Some(2)"), ("Some(2)", absent)] {
        let source = format!(
            "def finish(flag: bool) -> Result[tuple[int, Option[int]], str]:\n    value = match flag:\n        True => Ok((1, {first}))\n        False => Ok((1, {second}))\n    return value\n"
        );
        let mut checker = TypeChecker::new();
        checker
            .check_test_program(&parse(&source)?)
            .map_err(|errors| format!("{errors:?}"))?;
        let start = source.rfind(absent).ok_or("missing Option literal")?;
        assert_eq!(
            checker
                .body_ir_checked_value_type(Span::new(start, start + absent.len()))
                .and_then(ResolvedType::option_inner_type),
            Some(&ResolvedType::Int)
        );
    }
    check_empty_local_returns()?;
    check_empty_local_uses()?;
    Ok(())
}

/// Empty locals take their payload from a declared return, including a return preceded by a later assignment.
fn check_empty_local_returns() -> Result<(), Box<dyn std::error::Error>> {
    // Empty local constructors take their payload from the rest of the same body.
    for (initializer, body, returned, expected) in [
        (
            "None",
            "    if flag:\n        found = Some(\"x\")\n",
            "Option[str]",
            option_ty(ResolvedType::Str),
        ),
        ("None", "", "Option[str]", option_ty(ResolvedType::Str)),
        ("[]", "", "list[str]", list_ty(ResolvedType::Str)),
        (
            "{}",
            "",
            "dict[str, int]",
            dict_ty(ResolvedType::Str, ResolvedType::Int),
        ),
        ("set()", "", "set[str]", set_ty(ResolvedType::Str)),
        ("(None)", "", "Option[str]", option_ty(ResolvedType::Str)),
        ("([])", "", "list[str]", list_ty(ResolvedType::Str)),
        (
            "({})",
            "",
            "dict[str, int]",
            dict_ty(ResolvedType::Str, ResolvedType::Int),
        ),
        ("(set())", "", "set[str]", set_ty(ResolvedType::Str)),
    ] {
        let source =
            format!("def pick(flag: bool) -> {returned}:\n    mut found = {initializer}\n{body}    return found\n");
        let mut checker = TypeChecker::new();
        checker
            .check_test_program(&parse(&source)?)
            .map_err(|errors| format!("{errors:?}"))?;
        let start = source.find(&format!("= {initializer}")).ok_or("missing initializer")? + 2;
        let ty = checker
            .body_ir_checked_value_type(Span::new(start, start + initializer.len()))
            .ok_or("missing initializer type")?;
        assert_eq!(ty, &expected, "{source}");
    }
    Ok(())
}

/// Typed arguments and determining writes settle the initializer and declaration to the same executable storage.
fn check_empty_local_uses() -> Result<(), Box<dyn std::error::Error>> {
    for (initializer, annotation, body) in [
        ("None", "Option[str]", "    found = Some(\"x\")\n    println(found)\n"),
        ("None", "Option[str]", "    found = \"x\"\n    println(found)\n"),
        (
            "None",
            "Option[str]",
            "    found = Some(\"x\")\n    if found is not None:\n        consume(Some(found))\n",
        ),
        (
            "None",
            "Option[str]",
            "    if found is not None:\n        text: str = found\n        println(text)\n    found = Some(\"x\")\n",
        ),
        ("[]", "list[str]", "    found = [\"x\"]\n    println(found)\n"),
        ("{}", "dict[str, int]", "    found = {\"x\": 1}\n    println(found)\n"),
        ("set()", "set[str]", "    found = {\"x\"}\n    println(found)\n"),
        ("None", "Option[str]", "    consume(found)\n"),
        ("[]", "list[str]", "    consume(found)\n"),
        ("{}", "dict[str, int]", "    consume(found)\n"),
        ("set()", "set[str]", "    consume(found)\n"),
        ("list()", "list[str]", "    consume(found)\n"),
        ("dict()", "dict[str, int]", "    consume(found)\n"),
        (
            "[]",
            "list[str]",
            "    found.clear()\n    found.append(\"x\")\n    println(found)\n",
        ),
        ("set()", "set[str]", "    found.add(\"x\")\n    println(found)\n"),
        ("{}", "dict[str, int]", "    found[\"x\"] = 1\n    println(found)\n"),
        (
            "[]",
            "list[str]",
            "    found.append(\"x\")\n    found = []\n    println(found)\n",
        ),
    ] {
        let source = format!(
            "def consume(value: {annotation}) -> None:\n    println(value)\n\ndef main() -> None:\n    mut found = {initializer}\n{body}"
        );
        let mut checker = TypeChecker::new();
        checker
            .check_test_program(&parse(&source)?)
            .map_err(|errors| format!("{source}: {errors:?}"))?;
        let start = source.find(&format!("= {initializer}")).ok_or("missing initializer")? + 2;
        let ty = checker
            .body_ir_checked_value_type(Span::new(start, start + initializer.len()))
            .ok_or("missing settled local initializer")?;
        assert!(!ty.has_inference_hole(), "{source}: {ty:?}");
        for (identity, binding) in &checker.type_info.expressions.body_ir_binding_types {
            if identity.declaration_name == "found" {
                assert_eq!(binding, ty, "the declaration and initializer share storage");
            }
        }
    }
    Ok(())
}

/// An undetermined match is refused at the expression; an empty local asks for an annotation at its declaration.
#[test]
fn match_carrier_inference_refuses_an_undetermined_match() -> Result<(), Box<dyn std::error::Error>> {
    let source = "def main() -> None:\n    value = match True:\n        True => None\n        False => None\n    println(value)\n";
    let errors = TypeChecker::new()
        .check_test_program(&parse(source)?)
        .err()
        .ok_or("the checker accepted an undetermined match")?;
    assert_eq!(errors.len(), 1, "{errors:?}");
    let error = &errors[0];
    assert_eq!(error.stable_code(), Some("INCAN-T0139"));
    assert_eq!(Some(error.span.start), source.find("match True"));
    for (initializer, annotation) in [
        ("None", "Option[T]"),
        ("[]", "list[T]"),
        ("{}", "dict[K, V]"),
        ("set()", "set[T]"),
        ("list()", "list[T]"),
        ("dict()", "dict[K, V]"),
    ] {
        let source = format!("def main() -> None:\n    mut found = {initializer}\n");
        let errors = TypeChecker::new()
            .check_test_program(&parse(&source)?)
            .err()
            .ok_or("the checker accepted an undetermined local")?;
        assert_eq!(errors.len(), 1, "{source}: {errors:?}");
        let error = &errors[0];
        assert_eq!(error.stable_code(), Some("INCAN-T0156"));
        assert!(crate::diagnostics::explain("INCAN-T0156").is_some());
        assert_eq!(Some(error.span.start), source.find("found"));
        assert_eq!(error.message, "cannot infer the type of local `found`");
        assert!(
            error
                .hints()
                .iter()
                .any(|hint| hint.contains(&format!("mut found: {annotation} = {initializer}"))),
            "{error:?}"
        );
    }
    Ok(())
}

/// An `Ok(None)` arm beside an arm that gives a `Result[None, str]` makes a `Result[None, str]` match in either
/// source order, and its `None` is the unit value.
#[test]
fn an_open_none_arm_takes_the_unit_side_of_its_peer() -> Result<(), Box<dyn std::error::Error>> {
    for (first, second) in [("admit(flag)", "Ok(None)"), ("Ok(None)", "admit(flag)")] {
        let source = format!(
            "def admit(flag: bool) -> Result[None, str]:\n    return Ok(None)\n\n\ndef finish(flag: bool) -> Result[None, str]:\n    admission = match flag and flag:\n        true => {first}\n        false => {second}\n    return admission\n"
        );
        let mut checker = TypeChecker::new();
        checker
            .check_test_program(&parse(&source)?)
            .map_err(|errors| format!("{errors:?}"))?;
        let start = source.find("match flag").ok_or("missing match")?;
        let matched = checker
            .type_info
            .expressions
            .expr_types
            .iter()
            .find_map(|(span, ty)| (span.start == start).then_some(ty))
            .ok_or("the match has no type")?;
        assert_eq!(matched.result_ok_type(), Some(&ResolvedType::Unit), "{matched:?}");
        let absent = constructors::as_str(ConstructorId::None);
        let none = source.rfind(&format!("Ok({absent})")).ok_or("missing Ok(None)")? + "Ok(".len();
        assert_eq!(
            checker.body_ir_checked_value_type(Span::new(none, none + absent.len())),
            Some(&ResolvedType::Unit)
        );
    }
    Ok(())
}
