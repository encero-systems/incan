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
    check_nested_publication_guard();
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
    check_result_map_carriers()?;
    check_absence_comparison_carriers()?;
    check_nested_constructor_carriers()?;
    check_empty_local_returns()?;
    check_empty_local_uses()?;
    check_generic_argument_peers()?;
    check_fixture_yield_context();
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
    check_undetermined_nested_values()?;
    let source = "def main() -> None:\n    value = match True:\n        True => None\n        False => None\n    println(value)\n";
    let errors = TypeChecker::new()
        .check_test_program(&parse(source)?)
        .err()
        .ok_or("the checker accepted an undetermined match")?;
    assert_eq!(errors.len(), 1, "{errors:?}");
    let error = &errors[0];
    assert_eq!(error.stable_code(), Some("INCAN-T0156"));
    assert_eq!(Some(error.span.start), source.find("match True"));
    for (initializer, annotation) in [
        ("None", "Option[T]"),
        ("[]", "list[T]"),
        ("{}", "dict[K, V]"),
        ("set()", "set[T]"),
        ("list()", "list[T]"),
        ("dict()", "dict[K, V]"),
    ] {
        let read = if initializer == "None" {
            "    if found is not None:\n        println(found)\n"
        } else {
            ""
        };
        let source = format!("def main() -> None:\n    mut found = {initializer}\n{read}");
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
    for (first, second) in [
        ("admit(flag)", "Ok(None)"),
        ("Ok(None)", "admit(flag)"),
        ("admit(flag)", "Ok(1).map((value) => None)"),
        ("Ok(1).map((value) => None)", "admit(flag)"),
    ] {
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
        let none = source.rfind(absent).ok_or("missing absent value")?;
        assert_eq!(
            checker.body_ir_checked_value_type(Span::new(none, none + absent.len())),
            Some(&ResolvedType::Unit)
        );
    }
    Ok(())
}

/// The same tuple payload is fixed by a peer arm, a declared return, or a call's expected result.
fn check_result_map_carriers() -> Result<(), Box<dyn std::error::Error>> {
    // ---- Context: the same transformed channel from three body destinations ----
    let prelude = "model Memory:\n    peak: int\n\ndef outputs() -> Result[tuple[int, list[str]], str]:\n    return Ok((1, [\"program\"]))\n\ndef measured() -> Result[tuple[int, list[str], Option[Memory]], str]:\n    return Ok((1, [\"program\"], Some(Memory(peak=2))))\n\n";
    let mapped = "outputs().map((value) => (value[0], value[1], None))";
    for body in [
        format!("    result = match flag:\n        true => measured()\n        false => {mapped}\n    return result\n"),
        format!("    result = match flag:\n        true => {mapped}\n        false => measured()\n    return result\n"),
        format!("    return {mapped}\n"),
        format!("    result: Result[tuple[int, list[str], Option[Memory]], str] = {mapped}\n    return result\n"),
    ] {
        let source =
            format!("{prelude}def choose(flag: bool) -> Result[tuple[int, list[str], Option[Memory]], str]:\n{body}");
        let mut checker = TypeChecker::new();
        checker
            .check_test_program(&parse(&source)?)
            .map_err(|errors| format!("{source}: {errors:?}"))?;
        // ---- Proof: source descendants carry the settled payload ----
        let start = source.rfind("None").ok_or("missing absent payload")?;
        let ty = checker
            .body_ir_checked_value_type(Span::new(start, start + 4))
            .ok_or("missing absent type")?;
        assert!(!ty.has_inference_hole(), "{source}: {ty:?}");
        for (span, _) in &checker.type_info.expressions.expr_types {
            if let Some(ty) = checker.body_ir_checked_value_type(*span) {
                assert!(!ty.has_inference_hole(), "{}: {ty:?}", &source[span.start..span.end]);
            }
        }
    }
    Ok(())
}

/// A callback's absent payload and an empty index receiver need a source annotation when no use fixes them.
fn check_undetermined_nested_values() -> Result<(), Box<dyn std::error::Error>> {
    for (source, at) in [
        (
            "def source() -> Result[int, str]:\n    return Ok(1)\n\ndef main() -> None:\n    value = source().map((item) => (item, None))\n",
            "None",
        ),
        ("def main() -> None:\n    value = [][0]\n", "[]"),
        ("def main() -> None:\n    value = (None, 1)\n", "None"),
    ] {
        let errors = TypeChecker::new()
            .check_test_program(&parse(source)?)
            .err()
            .ok_or("accepted undetermined expression")?;
        assert_eq!(errors.len(), 1, "{source}: {errors:?}");
        let error = &errors[0];
        assert_eq!(error.stable_code(), Some("INCAN-T0156"), "{error:?}");
        assert_eq!(source.get(error.span.start..error.span.end), Some(at), "{error:?}");
        assert!(
            error
                .hints()
                .iter()
                .any(|hint| hint.contains("annotation") && hint.contains(':')),
            "{error:?}"
        );
    }
    Ok(())
}

/// The final guard follows effective executable facts recursively while accepting authored generic parameters.
fn check_nested_publication_guard() {
    // ---- Refusals: nested holes in the effective executable facts ----
    let span = Span::new(10, 14);
    for ty in [
        option_ty(ResolvedType::Unknown),
        list_ty(option_ty(ResolvedType::Unknown)),
        ResolvedType::Tuple(vec![ResolvedType::Int, option_ty(ResolvedType::Unknown)]),
        ResolvedType::Ref(Box::new(option_ty(ResolvedType::CallSiteInfer))),
        ResolvedType::Function(vec![], Box::new(option_ty(ResolvedType::Unknown))),
        ResolvedType::RustPath("_".into()),
        ResolvedType::RustPath("std::collections::HashMap<_, _>".into()),
        ResolvedType::RustPath("fn(&str) -> Option<_>".into()),
        ResolvedType::RustPath("[_; 2]".into()),
        ResolvedType::RustPath("[u8; _]".into()),
        ResolvedType::RustPath("dyn Iterator<Item = _>".into()),
        ResolvedType::RustPath("<_ as native::Trait>::Output".into()),
        dict_ty(ResolvedType::Str, ResolvedType::RustPath("_".into())),
    ] {
        for native in [false, true] {
            let mut checker = checker_with_an_untyped_expression();
            // A closed source snapshot cannot hide a still-open executable override or native result.
            checker.type_info.expressions.expr_types.insert(span, ResolvedType::Int);
            if native {
                checker.type_info.rust.checked_calls.insert(
                    span,
                    crate::typechecker::RustCheckedCall {
                        storage: None,
                        source_type_parameters: Vec::new(),
                        signature_loans: Vec::new(),
                        receiver_adjustments: Vec::new(),
                        path: "native::factory".into(),
                        type_arguments: Vec::new(),
                        parameters: Vec::new(),
                        return_type: ty.clone(),
                        result_item_path: None,
                        has_receiver: false,
                    },
                );
            } else {
                checker
                    .type_info
                    .expressions
                    .body_ir_expr_types
                    .insert(span, ty.clone());
            }
            checker.refuse_untyped_values();
            assert_eq!(checker.errors.len(), 1, "{:?}", checker.errors);
            assert_eq!(checker.errors[0].stable_code(), Some("INCAN-T0156"));
            assert_eq!(checker.errors[0].span, span);
        }
    }
    // ---- Acceptance: an authored generic parameter is a complete type ----
    for ty in [
        option_ty(ResolvedType::TypeVar("T".into())),
        ResolvedType::RustPath("native::_Item".into()),
        ResolvedType::RustPath("native::Owner<'_>".into()),
        ResolvedType::RustPath("native::Owner<'_'>".into()),
    ] {
        let mut checker = checker_with_an_untyped_expression();
        checker.type_info.expressions.body_ir_expr_types.insert(span, ty);
        checker.refuse_untyped_values();
        assert!(checker.errors.is_empty(), "{:?}", checker.errors);
    }
}

/// An absence observation takes an optional partner's payload; a tag-only observation has no inhabited payload.
fn check_absence_comparison_carriers() -> Result<(), Box<dyn std::error::Error>> {
    for expression in [
        "value is None",
        "None is value",
        "value is not None",
        "value == None",
        "None != value",
        "None is None",
        "1 is None",
    ] {
        let source = format!("def absent(value: Option[int]) -> bool:\n    return {expression}\n");
        let mut checker = TypeChecker::new();
        checker
            .check_test_program(&parse(&source)?)
            .map_err(|errors| format!("{source}: {errors:?}"))?;
        for (span, _) in &checker.type_info.expressions.expr_types {
            let ty = checker
                .body_ir_checked_value_type(*span)
                .ok_or("missing comparison operand")?;
            assert!(!ty.has_inference_hole(), "{source}: {ty:?}");
        }
    }
    Ok(())
}

/// Absent Result sides complete as uninhabited, while actual payload holes still need a determining use.
fn check_nested_constructor_carriers() -> Result<(), Box<dyn std::error::Error>> {
    // ---- Carriers: nested literals and direct terminal methods ----
    for initializer in [
        "Some(Ok(1))",
        "Some(Err(\"x\"))",
        "[Some(Ok(1))]",
        "(Some(Ok(1)), 2)",
        "Ok(1).unwrap_or(0)",
        "Err(\"x\").unwrap_or(0)",
    ] {
        let source = format!("def main() -> None:\n    value = {initializer}\n    println(value)\n");
        check_complete_carrier(&source)?;
    }

    // ---- Recovery: either comparison order and transparent grouping ----
    for (error, argument, body, expected) in [("int", "1", "value + 1", 2), ("str", "\"no\"", "value.len() + 1", 3)] {
        for expression in [
            format!("failure.or_else((value) => Ok({body})) == Ok({expected})"),
            format!("Ok({expected}) == failure.or_else((value) => Ok({body}))"),
            format!("(failure.or_else((value) => (Ok({body})))) == (Ok({expected}))"),
        ] {
            let source = format!(
                "def main() -> None:\n    failure: Result[int, {error}] = Err({argument})\n    assert {expression}\n"
            );
            let checker = check_complete_carrier(&source)?;
            let start = source.find("Ok(").ok_or("missing recovery constructor")?;
            let error = checker
                .type_info
                .expressions
                .expr_types
                .keys()
                .filter(|span| span.start == start)
                .find_map(|span| {
                    checker
                        .body_ir_checked_value_type(*span)
                        .and_then(ResolvedType::result_err_type)
                })
                .ok_or("missing recovery Result storage")?;
            assert_eq!(error, &ResolvedType::Never);
        }
    }

    // ---- Comparisons: share peer evidence before absent channels complete ----
    for expression in [
        "Ok(1) == Ok(1)",
        "Some(Ok(1)) == Some(Ok(1))",
        "Some(Err(\"x\")) == Some(Err(\"x\"))",
        "(Some(Ok(1)), 2) == (Some(Ok(1)), 2)",
        "Ok(1) != Err(\"x\")",
        "Some(Ok(1)) != Some(Err(\"x\"))",
        "[Some(Ok(1))] != [Some(Err(\"x\"))]",
    ] {
        check_complete_carrier(&format!("def main() -> None:\n    assert {expression}\n"))?;
    }

    // ---- Absence: unused channels and whole-Option observations ----
    for body in [
        "    result = Ok(1)\n    value = result.map_err((error) => 2)\n",
        "    result = Ok(1)\n    match result:\n        case Ok(value):\n            pass\n        case Err(error):\n            pass\n",
        "    value = None\n",
        "    value = None\n    println(value)\n",
        "    value = None\n    assert value.is_none()\n",
        "    value = None\n    assert value == None\n",
    ] {
        check_complete_carrier(&format!("def main() -> None:\n{body}"))?;
    }

    // ---- Refusals: actual payload reads, declared storage, arguments and empty collections ----
    for body in [
        "    result = Ok(None)\n    match result:\n        case Ok(Some(value)):\n            println(value)\n        case _:\n            pass\n",
        "    result = Ok(None)\n    value: Result[Option[int], str] = result\n",
        "    result = Ok(1)\n    value: Result[int, str] = result\n",
        "    result = Ok(1)\n    consume_result(result)\n",
        "    callback = () => Ok(1)\n    stored: Callable[() -> Result[int, str]] = callback\n",
        "    mut values = [Ok(1)]\n    values.append(Err(\"wrong\"))\n",
        "    result = Ok([])\n    match result:\n        case Ok(value):\n            println(value[0])\n        case _:\n            pass\n",
        "    values = []\n",
        "    assert Some(Ok(None)) == Some(Ok(None))\n",
        "    assert Ok([]) == Ok([])\n",
        "    result = Ok(None)\n    match result:\n        case Ok(value):\n            consume_option(value)\n        case _:\n            pass\n",
        "    result = Ok(None)\n    value = result.map((payload) => payload)\n",
    ] {
        let source = format!(
            "def consume_option(value: Option[int]) -> None:\n    pass\n\ndef consume_result(value: Result[int, str]) -> None:\n    pass\n\ndef main() -> None:\n{body}"
        );
        let errors = crate::typechecker::diagnostic_test_support::source_errors(&source, body.contains("Callable["))?;
        assert!(
            errors.iter().any(|error| error.stable_code() == Some("INCAN-T0156")),
            "missing-payload refusal for {source}: {errors:?}"
        );
    }
    Ok(())
}

/// Return the accepted checker after verifying every effective source fact, including closure signatures and
/// literal descendants, is complete before lowering.
fn check_complete_carrier(source: &str) -> Result<TypeChecker, Box<dyn std::error::Error>> {
    let mut checker = TypeChecker::new();
    checker
        .check_test_program(&parse(source)?)
        .map_err(|errors| format!("{source}: {errors:?}"))?;
    for span in checker.type_info.expressions.expr_types.keys() {
        let ty = checker
            .body_ir_checked_value_type(*span)
            .ok_or("missing constructor type")?;
        assert!(!ty.has_inference_hole(), "{source}: {ty:?}");
    }
    Ok(checker)
}

/// Fixture yields retain the declared injected value at the literal, including the unit form of None.
fn check_fixture_yield_context() {
    use crate::ast::{Expr, Literal, Spanned};
    use crate::typechecker::YieldContext;

    for (literal, expected) in [
        (Expr::Literal(Literal::None), ResolvedType::Unit),
        (
            Expr::Literal(Literal::None),
            ResolvedType::Generic("Option".into(), vec![ResolvedType::Int]),
        ),
        (
            Expr::List(Vec::new()),
            ResolvedType::Generic("List".into(), vec![ResolvedType::Int]),
        ),
        (
            Expr::Dict(Vec::new()),
            ResolvedType::Generic("Dict".into(), vec![ResolvedType::Str, ResolvedType::Int]),
        ),
    ] {
        let mut checker = TypeChecker::new();
        checker.current_yield_context = YieldContext::Fixture {
            has_yield: true,
            value_ty: expected.clone(),
        };
        let value_span = Span::new(10, 14);
        let yielded = Spanned::new(
            Expr::Yield(Some(Box::new(Spanned::new(literal, value_span)))),
            Span::new(4, 14),
        );
        checker.check_expr(&yielded);
        checker.refuse_untyped_values();
        assert!(checker.errors.is_empty(), "{expected:?}: {:?}", checker.errors);
        assert_eq!(checker.body_ir_checked_value_type(value_span), Some(&expected));
    }
}

/// Generic arguments can close one another's partial containers before their literal storage is published.
fn check_generic_argument_peers() -> Result<(), Box<dyn std::error::Error>> {
    for (ty, empty, complete) in [
        ("list[int]", "[]", "[1]"),
        ("dict[str, int]", "{}", "{\"n\": 1}"),
        ("Option[int]", "None", "Some(1)"),
        ("set[int]", "set()", "{1}"),
        ("tuple[Option[int], list[int]]", "(None, [])", "(Some(1), [1])"),
        ("Result[list[int], str]", "Ok([])", "Ok([1])"),
        ("Result[list[int], str]", "Err(\"e\")", "Ok([1])"),
        ("list[int]", "list()", "[1]"),
        ("dict[str, int]", "dict()", "{\"n\": 1}"),
    ] {
        let source = format!(
            "enum Holder[T]:\n    Pair(T, T)\n\ndef same[T](left: T, right: T) -> None:\n    pass\n\ndef known() -> {ty}:\n    return {complete}\n\ndef repeated() -> list[{ty}]:\n    value = list.repeat({empty}, 2)\n    return value\n\ndef main() -> None:\n    same({empty}, known())\n    same(left={empty}, right=known())\n    value = Holder.Pair({empty}, known())\n    repeated: list[{ty}] = list.repeat({empty}, 2)\n    named: list[{ty}] = list.repeat(count=2, value={empty})\n    same(list.repeat({empty}, 2), [known()])\n    repeated_value = Holder.Pair(list.repeat({empty}, 2), [known()])\n    compared = [{empty}] == [known()]\n    reverse = [known()] == [{empty}]\n    table = {{\"n\": 1}}\n    borrowed = table[\"n\"]\n"
        );
        let mut checker = TypeChecker::new();
        checker
            .check_test_program(&parse(&source)?)
            .map_err(|errors| format!("{source}: {errors:?}"))?;
    }
    let source = "def same[T](left: T, right: T) -> None:\n    pass\n\ndef main() -> None:\n    same(([], [1]), ([\"a\"], []))\n";
    let mut checker = TypeChecker::new();
    checker
        .check_test_program(&parse(source)?)
        .map_err(|errors| format!("{errors:?}"))?;
    for (source, code) in [
        (
            "def same[T](left: T, right: T) -> None:\n    pass\n\ndef main() -> None:\n    same([], [])\n",
            "INCAN-T0001",
        ),
        (
            "enum Holder[T]:\n    Pair(T, T)\n\ndef main() -> None:\n    value = Holder.Pair([], [])\n",
            "INCAN-T0001",
        ),
    ] {
        let mut checker = TypeChecker::new();
        let errors = checker
            .check_test_program(&parse(source)?)
            .err()
            .ok_or("unsettled generic literals checked")?;
        assert!(
            errors.iter().any(|error| error.stable_code() == Some(code)),
            "{errors:?}"
        );
    }
    let source = "def fixed(value: list[Option[int]]) -> None:\n    pass\n\ndef main() -> None:\n    first = list.repeat(None, 2)\n    second = list.repeat(None, 2)\n    fixed(first)\n";
    let errors = TypeChecker::new()
        .check_test_program(&parse(source)?)
        .err()
        .ok_or("an undetermined repeated payload checked")?;
    assert!(
        errors.iter().any(|error| error.stable_code() == Some("INCAN-T0156")),
        "{errors:?}"
    );
    Ok(())
}
