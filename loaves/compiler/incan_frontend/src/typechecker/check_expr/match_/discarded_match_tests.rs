//! A match written as a statement discards its value, as an `if` statement does, so its arms need not share a type.
//! A match whose value is used, bound, returned or written in an expression, still unifies its arms and refuses arms
//! that share no type.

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
