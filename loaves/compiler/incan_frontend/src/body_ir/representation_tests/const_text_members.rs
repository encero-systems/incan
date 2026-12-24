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
