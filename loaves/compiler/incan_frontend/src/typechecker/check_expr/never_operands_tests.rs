//! An expression that evaluates an operand of type Never before its operation is of type Never and passes the
//! check; an operand evaluated only on some paths leaves the expression its joined type (#3862).

use crate::symbols::ResolvedType;
use crate::typechecker::TypeChecker;
use crate::typechecker::diagnostic_test_support::callable_prelude;
use incan_lang::interop::{RustFunctionSig, RustItemKind, RustItemMetadata, RustVisibility};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Check `source` against a Rust function `demo::stop() -> !` and return the type recorded for the outermost expression
/// that starts where `at` first occurs, failing on any diagnostic.
fn checked_type(source: &str, at: &str) -> Result<ResolvedType, Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let mut loaves = callable_prelude(directory.path())?;
    let index = Arc::get_mut(&mut loaves).ok_or("test prelude has multiple owners")?;
    index.add_rust_facts(
        &Default::default(),
        BTreeMap::from([(
            "demo::stop".to_owned(),
            RustItemMetadata {
                canonical_path: "demo::stop".into(),
                definition_path: None,
                visibility: RustVisibility::Public,
                kind: RustItemKind::Function(RustFunctionSig {
                    receiver_contract: None,
                    type_params: Vec::new(),
                    bounds: Vec::new(),
                    params: Vec::new(),
                    return_type: "!".into(),
                    is_async: false,
                    is_unsafe: false,
                }),
            },
        )]),
    );
    let mut checker = TypeChecker::new();
    checker.set_loaves(loaves);
    let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
    let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
    checker
        .check_test_program(&program)
        .map_err(|errors| format!("`{at}` is refused: {errors:?}"))?;
    let start = source.find(at).ok_or("the source has no such expression")?;
    let facts = checker.into_type_info();
    let outermost = facts
        .expressions
        .expr_types
        .iter()
        .filter(|(span, _)| span.start == start)
        .max_by_key(|(span, _)| span.end)
        .map(|(_, ty)| ty.clone())
        .ok_or_else(|| format!("no type is recorded for `{at}`"))?;
    Ok(outermost)
}

/// A function `run` with the body `lines` (each indented once), beside the import of `stop`.
fn in_function(lines: &str) -> String {
    format!(
        "from rust::demo import stop\n\n\ndef run(flag: bool, items: list[int], held: Callable[(int) -> int]) -> None:\n{lines}\n"
    )
}

/// Verify that an expression's result is `Never` when one of its required operands cannot return.
#[test]
fn an_expression_with_a_never_operand_is_never() -> Result<(), Box<dyn std::error::Error>> {
    let cases = [
        ("    value = stop()(1)\n    println(value)", "stop()(1)"),
        ("    value = Ok(stop())\n    println(value)", "Ok(stop())"),
        ("    value = Err(stop())\n    println(value)", "Err(stop())"),
        ("    value = Some(stop())\n    println(value)", "Some(stop())"),
        (
            "    value: Result[int, str] = Ok(stop())\n    println(value)",
            "Ok(stop())",
        ),
        (
            "    value: Option[int] = Some(stop())\n    println(value)",
            "Some(stop())",
        ),
        ("    value = held(stop())\n    println(value)", "held(stop())"),
        ("    value = stop().abs()\n    println(value)", "stop().abs()"),
        ("    value = stop().real\n    println(value)", "stop().real"),
        ("    value = stop()[0]\n    println(value)", "stop()[0]"),
        ("    value = items[stop()]\n    println(value)", "items[stop()]"),
        ("    value = items[stop():]\n    println(value)", "items[stop():]"),
        ("    value = items[0:stop()]\n    println(value)", "items[0:stop()]"),
        ("    value = stop() + 1\n    println(value)", "stop() + 1"),
        ("    value = 1 + stop()\n    println(value)", "1 + stop()"),
        ("    value = stop() < 1\n    println(value)", "stop() < 1"),
        ("    value = 1 == stop()\n    println(value)", "1 == stop()"),
        ("    value = stop() and flag\n    println(value)", "stop() and flag"),
        ("    value = stop() or flag\n    println(value)", "stop() or flag"),
        ("    value = -stop()\n    println(value)", "-stop()"),
        ("    value = not stop()\n    println(value)", "not stop()"),
        (
            "    value = match stop():\n        1 => \"one\"\n        _ => \"other\"\n    println(value)",
            "match",
        ),
        ("    println(f\"value {stop()}\")", "f\"value"),
        ("    value = [1, stop()]\n    println(value)", "[1, stop()]"),
        ("    value = {\"a\": 1, \"b\": stop()}\n    println(value)", "{\"a\""),
        ("    value = {stop(): 1}\n    println(value)", "{stop(): 1}"),
        ("    value = {1, stop()}\n    println(value)", "{1, stop()}"),
        ("    value = (1, stop())\n    println(value)", "(1, stop())"),
        ("    for item in 0..stop():\n        println(item)", "0..stop()"),
    ];
    for (lines, at) in cases {
        let ty = checked_type(&in_function(lines), at)?;
        assert_eq!(ty, ResolvedType::Never, "`{at}` is of type Never");
    }
    Ok(())
}

/// Bindings reached only after divergence preserve the Never control-flow type.
#[test]
fn the_names_a_never_value_binds_are_never() -> Result<(), Box<dyn std::error::Error>> {
    let iterated = in_function("    for item in stop():\n        println(item)");
    assert_eq!(
        checked_type(&iterated, "item)")?,
        ResolvedType::Never,
        "the loop item is Never"
    );
    let destructured = in_function("    first, second = stop()\n    println(first)\n    println(second)");
    assert_eq!(
        checked_type(&destructured, "first)")?,
        ResolvedType::Never,
        "a destructured name is Never"
    );
    Ok(())
}

/// Await and propagation preserve divergence without inventing a materialized carrier.
#[test]
fn awaiting_or_propagating_a_never_value_is_never() -> Result<(), Box<dyn std::error::Error>> {
    let awaited = "from rust::demo import stop\n\n\nasync def run() -> None:\n    value = await stop()\n    \
                   println(value)\n";
    assert_eq!(
        checked_type(awaited, "await")?,
        ResolvedType::Never,
        "the await is Never"
    );
    let propagated = "from rust::demo import stop\n\n\ndef run() -> Result[int, str]:\n    value = stop()?\n    \
                      return Ok(value)\n";
    assert_eq!(
        checked_type(propagated, "stop()?")?,
        ResolvedType::Never,
        "the `?` is Never"
    );
    Ok(())
}

/// Conditional operands retain their branch join instead of making every path diverge.
#[test]
fn an_operand_evaluated_only_sometimes_keeps_the_joined_type() -> Result<(), Box<dyn std::error::Error>> {
    let and_right = in_function("    value = flag and stop()\n    println(value)");
    assert_eq!(
        checked_type(&and_right, "flag and")?,
        ResolvedType::Bool,
        "`and` stays bool"
    );
    let or_right = in_function("    value = flag or stop()\n    println(value)");
    assert_eq!(
        checked_type(&or_right, "flag or")?,
        ResolvedType::Bool,
        "`or` stays bool"
    );
    let arm = in_function("    value = match len(items):\n        0 => stop()\n        _ => 10\n    println(value)");
    assert_eq!(
        checked_type(&arm, "match")?,
        ResolvedType::Int,
        "a match with one Never arm takes the other arm's type"
    );
    Ok(())
}
