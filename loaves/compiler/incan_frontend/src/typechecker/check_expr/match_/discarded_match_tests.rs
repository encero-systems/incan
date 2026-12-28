//! A match written as a statement discards its value, as an `if` statement does, so its arms need not share a type.
//! A match whose value is used, bound, returned or written in an expression, still unifies its arms and refuses arms
//! that share no type, and so does a value-returning body's trailing match, which is the body's result.

use crate::symbols::ResolvedType;
use crate::typechecker::diagnostic_test_support::checked_source;

/// The rendered errors of `source`.
fn errors(source: &str) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let (_, errors) = checked_source(source, true)?;
    Ok(errors.iter().map(|error| error.message.clone()).collect())
}

/// Discarded None values have unit storage, including parentheses and nested branch statements.
#[test]
fn a_statement_match_with_pass_beside_a_value_returning_call_is_accepted() -> Result<(), Box<dyn std::error::Error>> {
    let found = errors(
        "def count(values: list[int], chosen: Option[int]) -> None:\n    match chosen:\n        None => pass\n        Some(value) => len(values) + value\n",
    )?;
    assert!(found.is_empty(), "{found:?}");
    for source in [
        "def main() -> None:\n    values = [Ok(value * 2) for value in [1, 2]]\n",
        "def main() -> None:\n    values = [Err(str(value)) for value in [1, 2]]\n",
        "def main() -> None:\n    values = [(Ok(value)) for value in [1, 2]]\n",
        "def main() -> None:\n    values = [Some(Ok(value)) for value in [1, 2]]\n",
        "def main() -> None:\n    action = () => Ok(1)\n    println(action().unwrap_or(0))\n",
        "def main() -> None:\n    action = () => Err(\"no\")\n    match action():\n        Ok(_) => pass\n        Err(_) => pass\n",
        "def main() -> None:\n    offset = 1\n    known: Result[int, str] = Err(\"no\")\n    value = known.or_else((message) => Ok(len(message) + offset))\n    println(value.unwrap_or(0))\n",
        "def main() -> None:\n    known: Result[int, str] = Ok(1)\n    value = known.and_then((number) => Err(\"no\"))\n    match value:\n        Ok(_) => pass\n        Err(_) => pass\n",
        "def consume[T](value: Result[T, str]) -> Result[T, str]:\n    return value\n\ndef report() -> Result[None, str]:\n    value = consume(Ok((None)))\n    return value\n",
        "def idle() -> None:\n    pass\n\ndef report(flag: bool) -> None:\n    value = match flag:\n        true => None\n        false => idle()\n",
        "def idle() -> None:\n    pass\n\ndef report(flag: bool) -> None:\n    value = match flag:\n        true => idle()\n        false => (None)\n",
        "def report(outcome: Result[None, str]) -> None:\n    mut failures: list[str] = []\n    match outcome:\n        Ok(_) => None\n        Err(message) => failures.append(message)\n",
        "def report(outcome: Result[None, str]) -> None:\n    mut failures: list[str] = []\n    match outcome:\n        Err(message) => failures.append(message)\n        Ok(_) => ((None))\n",
        "def report(flag: bool) -> None:\n    None\n    ((None))\n    if flag:\n        None\n    else:\n        (None)\n",
        "def report(flag: bool) -> None:\n    match flag:\n        true =>\n            if flag:\n                None\n            else:\n                (None)\n        false => None\n",
        "def report(flag: bool) -> None:\n    match flag:\n        true => match flag:\n            true => None\n            false => 1\n        false => (None)\n",
        "def finish() -> None:\n    return (None)\n\ndef report() -> None:\n    action: Callable[() -> None] = () => (None)\n    action()\n",
    ] {
        let (checker, found) = checked_source(source, true)?;
        assert!(found.is_empty(), "{source}\n{found:?}");
        for (span, ty) in &checker.type_info.expressions.expr_types {
            if matches!(source.get(span.start..span.end), Some("None" | "(None)" | "((None))")) {
                assert_eq!(*ty, ResolvedType::Unit, "{source}\n{span:?}");
                assert_eq!(checker.body_ir_checked_value_type(*span), Some(&ResolvedType::Unit));
            }
        }
    }
    // Discarding a call preserves its argument and callback destinations.
    let source = "def consume(value: Option[int]) -> None:\n    pass\n\ndef report() -> None:\n    consume(None)\n    action: Callable[() -> Option[int]] = () => None\n    action()\n";
    let (checker, found) = checked_source(source, true)?;
    assert!(found.is_empty(), "{found:?}");
    for (span, ty) in &checker.type_info.expressions.expr_types {
        if source.get(span.start..span.end) == Some("None") {
            assert_eq!(ty.option_inner_type(), Some(&ResolvedType::Int));
        }
    }
    // A discarded arm still has no destination; its open Result side cannot come from the function's return type.
    let (_, found) = checked_source(
        "def report(flag: bool) -> Result[int, str]:\n    match flag:\n        true => Ok(1)\n        false => None\n    return Ok(2)\n",
        true,
    )?;
    assert!(
        found.iter().any(|error| error.stable_code() == Some("INCAN-T0156")),
        "{found:?}"
    );
    // A determined unit value still cannot fill an arbitrary generic return type.
    let (_, found) = checked_source(
        "def idle() -> None:\n    pass\n\ndef wrong[T](flag: bool) -> T:\n    match flag:\n        true => None\n        false => idle()\n",
        true,
    )?;
    assert!(
        found
            .iter()
            .any(|error| error.message.starts_with("Return type mismatch:")),
        "{found:?}"
    );
    // Implicit returns use their declared destination, including each conditional tail.
    let source = "def absent() -> Option[int]:\n    None\n\ndef nested() -> Option[int]:\n    ((None))\n\ndef empty() -> list[int]:\n    []\n\ndef choose(flag: bool) -> Option[int]:\n    if flag:\n        None\n    else:\n        (None)\n";
    let (checker, found) = checked_source(source, true)?;
    assert!(found.is_empty(), "{found:?}");
    for (span, ty) in &checker.type_info.expressions.expr_types {
        match source.get(span.start..span.end) {
            Some("None" | "(None)" | "((None))") => {
                assert_eq!(ty.option_inner_type(), Some(&ResolvedType::Int));
            }
            Some("[]") => assert_eq!(*ty, crate::typechecker::helpers::list_ty(ResolvedType::Int)),
            _ => {}
        }
    }
    // JSON observes an absent payload or empty elements; its closed carriers retain their optional/list shape.
    let source = "def report() -> None:\n    absent = json_stringify((None))\n    empty = json_stringify([])\n";
    let (checker, found) = checked_source(source, true)?;
    assert!(found.is_empty(), "{found:?}");
    for (span, ty) in &checker.type_info.expressions.expr_types {
        match source.get(span.start..span.end) {
            Some("None" | "(None)") => assert_eq!(ty.option_inner_type(), Some(&ResolvedType::Never)),
            Some("[]") => assert_eq!(*ty, crate::typechecker::helpers::list_ty(ResolvedType::Never)),
            _ => continue,
        }
        assert_eq!(checker.body_ir_checked_value_type(*span), Some(ty));
    }

    Ok(())
}

#[test]
fn a_bound_match_with_arms_of_no_shared_type_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let found = errors(
        "def pick(chosen: Option[int]) -> int:\n    picked = match chosen:\n        None => 0\n        Some(_) => \"one\"\n    return 0\n",
    )?;
    assert!(
        found
            .iter()
            .any(|message| message.starts_with("Type mismatch: expected 'Int', found 'Str'")),
        "{found:?}"
    );
    Ok(())
}

#[test]
fn a_returned_match_still_unifies_its_arms() -> Result<(), Box<dyn std::error::Error>> {
    let accepted = errors(
        "def pick(chosen: Option[int]) -> int:\n    return match chosen:\n        None => 0\n        Some(value) => value\n",
    )?;
    assert!(accepted.is_empty(), "{accepted:?}");
    let refused = errors(
        "def pick(chosen: Option[int]) -> int:\n    return match chosen:\n        None => 0\n        Some(_) => \"one\"\n",
    )?;
    assert!(
        refused.iter().any(|message| message.starts_with("Type mismatch")),
        "{refused:?}"
    );
    Ok(())
}

/// A value-returning body's trailing match is its result (#2025), so it unifies its arms as a returned match does; a
/// trailing match of a unit body still discards its value.
#[test]
fn a_trailing_match_of_a_value_returning_body_is_its_result() -> Result<(), Box<dyn std::error::Error>> {
    let refused = errors("def pick(n: int) -> int:\n    match n:\n        1 => 10\n        _ => \"other\"\n")?;
    assert!(
        refused.iter().any(|message| message.starts_with("Type mismatch")),
        "{refused:?}"
    );
    let branch = errors(
        "def pick(n: int, wide: bool) -> int:\n    if wide:\n        match n:\n            1 => 10\n            _ => \"other\"\n    else:\n        0\n",
    )?;
    assert!(
        branch.iter().any(|message| message.starts_with("Type mismatch")),
        "{branch:?}"
    );
    let accepted = errors("def pick(n: int) -> int:\n    match n:\n        1 => 10\n        _ => 20\n")?;
    assert!(accepted.is_empty(), "{accepted:?}");
    let discarded = errors(
        "def report(values: list[int], n: int) -> None:\n    match n:\n        1 => pass\n        _ => len(values)\n",
    )?;
    assert!(discarded.is_empty(), "{discarded:?}");
    Ok(())
}

/// Assert that `source` checks with no error.
fn assert_accepted(source: &str) -> Result<(), Box<dyn std::error::Error>> {
    let found = errors(source)?;
    assert!(found.is_empty(), "{source}\n{found:?}");
    Ok(())
}

/// A trailing match whose arms are all statements stays a statement: an arm whose block ends in a match of returns,
/// as `Iterator.zip`'s `__next__` is written, leaves the function and gives no value.
#[test]
fn a_trailing_match_of_nested_returning_matches_stays_a_statement() -> Result<(), Box<dyn std::error::Error>> {
    assert_accepted(
        "def pair(left: Option[int], right: Option[str]) -> Option[tuple[int, str]]:\n    match left:\n        \
Some(left_item) =>\n            match right:\n                Some(right_item) => return Some((left_item, right_item))\n                \
None => return None\n        None => return None\n",
    )
}

/// An arm that is a block of statements ending in a match whose arms all return leaves the function.
#[test]
fn an_arm_block_ending_in_a_match_of_returns_leaves_the_function() -> Result<(), Box<dyn std::error::Error>> {
    assert_accepted(
        "def narrow(value: Option[int], low: bool) -> Option[int]:\n    match value:\n        None => return None\n        \
Some(magnitude) =>\n            limit = 10\n            if magnitude == limit:\n                return Some(0)\n            \
match low:\n                true => return Some(magnitude)\n                false => return None\n",
    )
}

/// A nested match of returns under an arm whose sibling arms return is a statement too.
#[test]
fn a_trailing_match_whose_inner_match_returns_in_every_arm_is_accepted() -> Result<(), Box<dyn std::error::Error>> {
    assert_accepted(
        "def absent(kind: int, shape: int) -> Option[str]:\n    match kind:\n        0 => return Some(\"none\")\n        \
1 =>\n            match shape:\n                1 => return Some(\"list\")\n                2 => return Some(\"set\")\n                \
_ => return None\n        _ => return None\n",
    )
}

/// An arm block of assignments and an `if` chain, ending in a match whose arms all return, leaves the function.
#[test]
fn an_arm_block_of_statements_ending_in_returns_is_accepted() -> Result<(), Box<dyn std::error::Error>> {
    assert_accepted(
        "def tag(node: int, facts: Option[tuple[bool, int]]) -> Option[int]:\n    match node:\n        0 => return Some(0)\n        \
1 =>\n            match facts:\n                Some((signed, bits)) =>\n                    mut tag = 2\n                    \
if not signed:\n                        tag = 7\n                    if bits == 16:\n                        tag += 1\n                    \
elif bits != 8:\n                        return None\n                    return Some(tag)\n                None => return None\n        \
_ => return None\n",
    )
}

/// In a trailing match with value arms, an arm block whose every path leaves takes no part, an inline `=> return x`
/// arm included, and a value arm of another type is still refused.
#[test]
fn a_leaving_arm_block_beside_value_arms_takes_no_part() -> Result<(), Box<dyn std::error::Error>> {
    assert_accepted("def pick(n: int) -> int:\n    match n:\n        1 => 10\n        _ => return 0\n")?;
    assert_accepted(
        "def pick(n: int, low: bool) -> int:\n    match n:\n        1 => 10\n        _ =>\n            match low:\n                \
true => return 0\n                false => return 1\n",
    )?;
    let refused = errors(
        "def pick(n: int, low: bool) -> int:\n    match n:\n        1 => \"ten\"\n        _ =>\n            match low:\n                \
true => return 0\n                false => return 1\n",
    )?;
    assert!(
        refused.iter().any(|message| message.starts_with("Type mismatch")),
        "{refused:?}"
    );
    Ok(())
}
