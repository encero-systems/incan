//! A const's frozen text stored in a runtime tuple or collection literal takes the `str` its declaration spells, so a
//! literal built from consts meets a literal built from runtime values in every operation that takes both.

const CONSTS: &str = "const A: str = \"a\"\nconst B: str = \"b\"\n\n";

/// Lower `body` as the body of `run`, beside the two string consts.
fn lowered_with_consts(body: &str) -> Result<incan_lowering::Plan, Box<dyn std::error::Error>> {
    super::borrowed_plans::lowered(&format!("{CONSTS}def run() -> None:\n{body}"))
}

/// A list of const tuples extends with, and concatenates with, a list of runtime tuples, also when the tuple mixes a
/// const and a literal.
#[test]
fn const_tuple_lists_take_runtime_tuple_lists() -> Result<(), Box<dyn std::error::Error>> {
    for body in [
        "    mut first = [(A, B)]\n    second: list[tuple[str, str]] = [(\"x\", \"y\")]\n    first.extend(second)\n    assert len(first) == 2\n",
        "    first = [(A, B)]\n    second: list[tuple[str, str]] = [(\"x\", \"y\")]\n    both = first + second\n    assert len(both) == 2\n",
        "    mut first = [(A, \"x\")]\n    first.extend([(\"y\", \"z\")])\n    assert len(first) == 2\n",
        "    both = [A] + [\"x\"]\n    assert len(both) == 2\n",
    ] {
        lowered_with_consts(body).map_err(|error| format!("{body}: {error}"))?;
    }
    Ok(())
}

/// Equality and membership compare const members with runtime members in lists, sets and dicts.
#[test]
fn const_members_compare_with_runtime_members() -> Result<(), Box<dyn std::error::Error>> {
    for body in [
        "    assert [(A, B)] == [(\"a\", \"b\")]\n",
        "    assert (\"a\", \"b\") in [(A, B)]\n",
        "    assert (\"a\", \"b\") in {(A, B)}\n",
        "    other = {\"a\": 1}\n    assert {A: 1} == other\n",
    ] {
        lowered_with_consts(body).map_err(|error| format!("{body}: {error}"))?;
    }
    Ok(())
}

/// A const declared `FrozenStr` or `FrozenBytes` keeps its type in a runtime tuple list, so each member reaches a
/// parameter of that type.
#[test]
fn consts_declared_frozen_keep_their_type_in_a_runtime_literal() -> Result<(), Box<dyn std::error::Error>> {
    let source = "const ID: FrozenBytes = b\"\\x01\"\nconst SELECTOR: FrozenStr = \"record\"\n\n\
        def want(identity: Option[FrozenBytes], selector: Option[FrozenStr]) -> int:\n    return 1\n\n\
        def run() -> None:\n    for identity, selector in [(ID, SELECTOR)]:\n        \
        assert want(Some(identity), Some(selector)) == 1\n";
    super::borrowed_plans::lowered(source)?;
    Ok(())
}

/// A frozen value that is not a const keeps its type in a runtime tuple list.
#[test]
fn a_runtime_frozen_value_keeps_its_type_in_a_runtime_literal() -> Result<(), Box<dyn std::error::Error>> {
    let source = "def want(value: FrozenStr) -> int:\n    return len(value)\n\n\
        def run(value: FrozenStr) -> None:\n    pairs = [(value, 1)]\n    for text, count in pairs:\n        \
        assert want(text) + count == 4\n";
    super::borrowed_plans::lowered(source)?;
    Ok(())
}
