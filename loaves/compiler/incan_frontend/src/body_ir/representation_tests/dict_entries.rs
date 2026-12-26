//! Set and dictionary writes that search once where the runtime allows it: `set.add` answers whether its value was
//! new, `dict.pop` removes an entry and hands its value back, and `dict.setdefault` hands back a loan of the stored
//! value, passing its key by the checked key operand. Each test reads the native calls the lowered plan makes, so a
//! second search would show as a second lookup call.

use super::borrowed_plans::lowered;

/// The checker's refusals of `source`, rendered for assertion messages.
fn refusals(source: &str) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let (_, errors) = crate::typechecker::diagnostic_test_support::checked_source(source, true)?;
    Ok(errors.iter().map(|error| format!("{error:?}")).collect())
}

/// The rendered blocks of the lowered function named `name`.
fn blocks(plan: &incan_lowering::Plan, name: &str) -> Result<String, String> {
    plan.functions
        .iter()
        .find(|function| function.name == name)
        .map(|function| format!("{:?}", function.blocks))
        .ok_or_else(|| format!("missing function {name}"))
}

/// How often the rendered blocks call the native function `path`.
fn calls(blocks: &str, path: &str) -> usize {
    blocks.matches(&format!("\"{path}\"")).count()
}

const SET_ADD: &str = r#"
def first_seen(values: list[int]) -> int:
    mut seen: set[int] = set()
    mut fresh = 0
    for value in values:
        if seen.add(value):
            fresh += 1
    return fresh
"#;

/// `set.add` is one insert that answers whether the value was new; no membership test runs before it.
#[test]
fn set_add_answers_from_its_one_insert() -> Result<(), Box<dyn std::error::Error>> {
    let plan = lowered(SET_ADD)?;
    let body = blocks(&plan, "first_seen")?;
    assert_eq!(calls(&body, "incan_native_runtime::add_set"), 1, "{body}");
    assert_eq!(
        calls(&body, "incan_std_primitives::collections::set_contains"),
        0,
        "{body}"
    );
    assert_eq!(calls(&body, "incan_native_runtime::insert_set"), 0, "{body}");
    Ok(())
}

const POP: &str = r#"
def take(mut table: dict[str, list[int]], key: str) -> int:
    match table.pop(key):
        Some(values) => return len(values)
        None => return -1

def take_or_empty(mut table: dict[str, list[int]], key: str) -> int:
    values = table.pop(key, [])
    return len(values) + len(key)
"#;

/// Both forms of `pop` remove the entry in one native call that borrows the key and moves the stored value out:
/// neither looks the key up first, and neither copies the value.
#[test]
fn pop_removes_in_one_call_and_moves_the_value_out() -> Result<(), Box<dyn std::error::Error>> {
    let plan = lowered(POP)?;
    let take = blocks(&plan, "take")?;
    assert_eq!(calls(&take, "incan_native_runtime::pop_dict"), 1, "{take}");
    let defaulted = blocks(&plan, "take_or_empty")?;
    assert_eq!(calls(&defaulted, "incan_native_runtime::pop_dict_or"), 1, "{defaulted}");
    for body in [&take, &defaulted] {
        assert_eq!(
            calls(body, "incan_std_primitives::collections::dict_contains_key"),
            0,
            "{body}"
        );
        assert_eq!(calls(body, "incan_std_primitives::collections::dict_find"), 0, "{body}");
        assert!(!body.contains("clone_list"), "{body}");
    }
    Ok(())
}

/// `pop` changes its dict, so a binding that is not `mut` is refused, and a call with no key or with more than a key
/// and a default is refused by arity.
#[test]
fn pop_needs_a_writable_dict_and_one_key() -> Result<(), Box<dyn std::error::Error>> {
    let frozen = refusals(
        r#"
def take(key: str) -> int:
    table = {"a": 1}
    return table.pop(key, 0)
"#,
    )?;
    assert!(!frozen.is_empty(), "a pop on a binding that is not mut was accepted");
    for call in ["table.pop()", "table.pop(key, 0, 1)"] {
        let errors = refusals(&format!(
            "def take(key: str) -> int:\n    mut table = {{\"a\": 1}}\n    _ = {call}\n    return 0\n"
        ))?;
        assert!(
            errors.iter().any(|error| error.contains("Dict.pop")),
            "{call}: {errors:?}"
        );
    }
    Ok(())
}

const SETDEFAULT: &str = r#"
def group(mut table: dict[str, list[int]], word: str, line: int) -> None:
    table.setdefault(word.lower(), []).append(line)

def group_and_keep(mut table: dict[str, list[int]], word: str, line: int) -> int:
    key = word.lower()
    table.setdefault(key, []).append(line)
    return len(key)

def group_by_parameter(mut table: dict[str, list[int]], word: str, line: int) -> None:
    table.setdefault(word, []).append(line)

def tally(mut counts: dict[int, int], code: int) -> int:
    seen = counts.setdefault(code, 0)
    return seen + code
"#;

/// A computed key that the body does not read again moves into the entry: one call, no presence test, no copy of the
/// key.
#[test]
fn setdefault_moves_a_key_at_its_last_use() -> Result<(), Box<dyn std::error::Error>> {
    let plan = lowered(SETDEFAULT)?;
    let body = blocks(&plan, "group")?;
    assert_eq!(calls(&body, "incan_native_runtime::setdefault_dict"), 1, "{body}");
    assert_eq!(
        calls(&body, "incan_native_runtime::setdefault_dict_probed"),
        0,
        "{body}"
    );
    assert_eq!(calls(&body, "incan_native_runtime::clone_text"), 0, "{body}");
    Ok(())
}

/// A key the body reads again, and a key the frame only holds as a text parameter, is lent to the probing call, which
/// copies it only when it inserts.
#[test]
fn setdefault_lends_a_key_the_body_uses_again() -> Result<(), Box<dyn std::error::Error>> {
    let plan = lowered(SETDEFAULT)?;
    for name in ["group_and_keep", "group_by_parameter"] {
        let body = blocks(&plan, name)?;
        assert_eq!(
            calls(&body, "incan_native_runtime::setdefault_dict_probed"),
            1,
            "{name}: {body}"
        );
        assert_eq!(
            calls(&body, "incan_native_runtime::setdefault_dict"),
            0,
            "{name}: {body}"
        );
        assert_eq!(calls(&body, "incan_native_runtime::clone_text"), 0, "{name}: {body}");
    }
    Ok(())
}

/// A scalar key is copied in for the cost of a read, so the call searches once even though the body reads it again,
/// and a scalar value is copied out of the loan.
#[test]
fn setdefault_copies_a_scalar_key() -> Result<(), Box<dyn std::error::Error>> {
    let plan = lowered(SETDEFAULT)?;
    let body = blocks(&plan, "tally")?;
    assert_eq!(calls(&body, "incan_native_runtime::setdefault_dict"), 1, "{body}");
    assert_eq!(
        calls(&body, "incan_native_runtime::setdefault_dict_probed"),
        0,
        "{body}"
    );
    Ok(())
}

/// `setdefault` changes its dict, so a dict that is not `mut` is refused, and the call takes exactly a key and a
/// default.
#[test]
fn setdefault_needs_a_writable_dict_a_key_and_a_default() -> Result<(), Box<dyn std::error::Error>> {
    let frozen = refusals("def f(key: str) -> int:\n    table = {\"a\": 1}\n    return table.setdefault(key, 0)\n")?;
    assert!(
        !frozen.is_empty(),
        "a setdefault on a binding that is not mut was accepted"
    );
    let missing = refusals("def f(key: str) -> int:\n    mut table = {\"a\": 1}\n    return table.setdefault(key)\n")?;
    assert!(!missing.is_empty(), "a setdefault without a default was accepted");
    Ok(())
}

/// The view `setdefault` returns is the only access to its dict while it lives: reading the dict for an argument of
/// the call made through the view is refused.
#[test]
fn a_second_access_while_the_view_lives_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let errors = refusals(
        "def f(mut table: dict[str, list[int]], key: str) -> None:\n    table.setdefault(key, []).append(len(table))\n",
    )?;
    assert!(errors.iter().any(|error| error.contains("INCAN-T0126")), "{errors:?}");
    Ok(())
}

const SETDEFAULT_VIEWS: &str = r#"
def count_word(mut counts: dict[str, int], word: str) -> None:
    mut count = counts.setdefault(word, 0)
    count += 1

def gather(mut table: dict[str, list[int]], word: str, line: int) -> None:
    mut lines = table.setdefault(word, [])
    lines.append(line)
"#;

/// A `mut` local bound to `setdefault` is a view of the stored value, as a local bound to a declared `Reference[T]`
/// result is: it names the entry under an exclusive loan, so changing it changes the dict and nothing is copied out.
#[test]
fn a_mut_local_bound_to_setdefault_writes_through() -> Result<(), Box<dyn std::error::Error>> {
    let module = super::borrowed_plans::body_ir_module(SETDEFAULT_VIEWS)?;
    for name in ["count_word", "gather"] {
        let body = module
            .bodies
            .iter()
            .find(|body| body.name == name)
            .ok_or_else(|| format!("missing {name}"))?;
        assert!(
            body.explicit_input_bindings
                .iter()
                .any(|binding| binding.access == incan_semantics_core::IncanInputAccess::Exclusive),
            "{name}: {:?}",
            body.explicit_input_bindings
        );
    }
    let plan = lowered(SETDEFAULT_VIEWS)?;
    let gather = blocks(&plan, "gather")?;
    assert!(!gather.contains("clone_list"), "{gather}");
    Ok(())
}

/// A local bound to `setdefault` holds the dict's exclusive loan while it lives, as a declared returned view does, so
/// writing the dict before the local's last use is refused.
#[test]
fn the_dict_is_not_written_while_a_bound_entry_lives() -> Result<(), Box<dyn std::error::Error>> {
    let errors = refusals(
        "def f(mut counts: dict[str, int], word: str) -> int:\n    mut count = counts.setdefault(word, 0)\n    counts[word] = 3\n    count += 1\n    return count\n",
    )?;
    assert!(errors.iter().any(|error| error.contains("INCAN-T0126")), "{errors:?}");
    Ok(())
}

const SETDEFAULT_COPIES: &str = r#"
def both(mut counts: dict[int, int]) -> int:
    first = counts.setdefault(3, 10)
    second = counts.setdefault(3, 20)
    return first + second
"#;

/// A local not marked `mut` cannot change a copyable entry, so it holds the value's copy and the loan ends with the
/// call: two `setdefault` calls in a row on one dict are accepted, and neither local is a view of the entry.
#[test]
fn a_local_not_marked_mut_holds_a_copy_of_a_copyable_entry() -> Result<(), Box<dyn std::error::Error>> {
    let errors = refusals(SETDEFAULT_COPIES)?;
    assert!(errors.is_empty(), "{errors:?}");
    let module = super::borrowed_plans::body_ir_module(SETDEFAULT_COPIES)?;
    let body = module
        .bodies
        .iter()
        .find(|body| body.name == "both")
        .ok_or("missing both")?;
    assert!(
        !body
            .explicit_input_bindings
            .iter()
            .any(|binding| binding.access == incan_semantics_core::IncanInputAccess::Exclusive),
        "{:?}",
        body.explicit_input_bindings
    );
    let plan = lowered(SETDEFAULT_COPIES)?;
    let both = blocks(&plan, "both")?;
    assert_eq!(calls(&both, "incan_native_runtime::setdefault_dict"), 2, "{both}");
    Ok(())
}
