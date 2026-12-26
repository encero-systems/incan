//! A match written as a statement discards its value, as an `if` statement does, so its arms need not share a type.
//! A match whose value is used, bound, returned or written in an expression, still unifies its arms and refuses arms
//! that share no type, and so does a value-returning body's trailing match, which is the body's result.

use crate::typechecker::diagnostic_test_support::checked_source;

/// The rendered errors of `source`.
fn errors(source: &str) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let (_, errors) = checked_source(source, true)?;
    Ok(errors.iter().map(|error| error.message.clone()).collect())
}

#[test]
fn a_statement_match_with_pass_beside_a_value_returning_call_is_accepted() -> Result<(), Box<dyn std::error::Error>> {
    let found = errors(
        "def count(values: list[int], chosen: Option[int]) -> None:\n    match chosen:\n        None => pass\n        Some(value) => len(values) + value\n",
    )?;
    assert!(found.is_empty(), "{found:?}");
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
