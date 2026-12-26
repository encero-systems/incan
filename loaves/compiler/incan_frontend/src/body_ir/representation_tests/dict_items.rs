//! `table.items()` on a builtin dictionary. A loop that names the key and the value walks the dictionary and reads
//! each entry where it is stored; a body that changes the value walks it exclusively, so the change lands in the
//! dictionary. Any other use of the result is a list of copied pairs.

use super::borrowed_plans::lowered;

/// The runtime calls of the frame named `name`, by path.
fn calls(plan: &incan_lowering::Plan, name: &str) -> Vec<String> {
    use incan_mir_plan_native::{CalleeKind, TerminatorKind};
    plan.functions
        .iter()
        .filter(|frame| frame.name == name)
        .flat_map(|frame| frame.blocks.iter())
        .filter_map(|block| match &block.terminator.kind {
            TerminatorKind::Call(callee, ..) => match &callee.kind {
                CalleeKind::Instantiated(path, _) | CalleeKind::External(path) => Some(path.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// The checker's refusals of `source`, rendered for assertion messages.
fn refusals(source: &str) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let (_, errors) = crate::typechecker::diagnostic_test_support::checked_source(source, true)?;
    Ok(errors.iter().map(|error| format!("{error:?}")).collect())
}

const LOOPS: &str = r#"
model Box:
    pub n: int

def summed(table: dict[str, Box]) -> int:
    mut total = 0
    for key, value in table.items():
        total += value.n + len(key)
    return total

def bumped(mut table: dict[str, Box]) -> int:
    for key, value in table.items():
        value.n += len(key)
    return len(table)

def grown(mut table: dict[str, list[int]]) -> int:
    for _, lines in table.items():
        lines.append(0)
    return len(table)

def listed(table: dict[str, int]) -> int:
    pairs = table.items()
    return len(pairs)
"#;

/// A loop that names the key and the value walks the entries once and makes no list of pairs: a loop that only reads
/// walks them shared, and one that changes the value walks them exclusively. Neither looks a key up again or copies a
/// key or a value.
#[test]
fn an_items_loop_walks_each_entry_where_it_is_stored() -> Result<(), Box<dyn std::error::Error>> {
    let plan = lowered(LOOPS)?;
    let shared = ["core::iter::IntoIterator::into_iter", "core::iter::Iterator::next"];
    let exclusive = [
        "incan_native_runtime::walk_dict_entries",
        "incan_native_runtime::next_dict_entry",
    ];
    let mut failures = Vec::new();
    for (name, walk) in [("summed", &shared), ("bumped", &exclusive), ("grown", &exclusive)] {
        let calls = calls(&plan, name);
        let walked = walk
            .iter()
            .all(|step| calls.iter().filter(|path| path == step).count() == 1);
        let copied = calls.iter().any(|path| {
            ["items_dict", "dict_find", "dict_get", "clone_text", "clone_list"]
                .iter()
                .any(|step| path.contains(step))
        });
        if !walked || copied {
            failures.push(format!("{name}: {calls:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

/// `items()` used as a value is a list of copied pairs, made by one runtime call.
#[test]
fn items_as_a_value_is_a_list_of_copied_pairs() -> Result<(), Box<dyn std::error::Error>> {
    let plan = lowered(LOOPS)?;
    let calls = calls(&plan, "listed");
    assert_eq!(
        calls
            .iter()
            .filter(|path| *path == "incan_native_runtime::items_dict")
            .count(),
        1,
        "{calls:?}"
    );
    Ok(())
}

/// A loop that changes the stored value through `items()` changes the dictionary, so a dictionary that is not `mut`
/// is refused, as for `values()`; a loop that only reads it is accepted.
#[test]
fn changing_a_value_through_items_needs_a_writable_dict() -> Result<(), Box<dyn std::error::Error>> {
    let refused = refusals(
        "def grow(table: dict[str, list[int]]) -> None:\n    for _, lines in table.items():\n        lines.append(0)\n",
    )?;
    assert!(
        !refused.is_empty(),
        "a change through items() of a read-only dict was accepted"
    );
    let accepted = refusals(
        "def count(table: dict[str, list[int]]) -> int:\n    mut total = 0\n    for key, lines in table.items():\n        total += len(lines) + len(key)\n    return total\n",
    )?;
    assert!(accepted.is_empty(), "{accepted:?}");
    Ok(())
}

/// Every loop form the checker accepts over a dictionary's `items()` lowers, for keys of text and values of every
/// element kind: plain and nested loops, `enumerate`, `list` and `set` of the pairs, list, dictionary and generator
/// comprehensions, and closures.
#[test]
fn every_loop_form_over_items_checks_and_lowers() -> Result<(), Box<dyn std::error::Error>> {
    const PRELUDE: &str =
        "@derive(Eq, Hash, Clone)\nmodel Key:\n    pub name: str\n\ndef keep[V](value: V) -> None:\n    pass\n\n";
    let forms = [
        "    for key, value in table.items():\n        keep(key)\n        keep(value)\n",
        "    for pair in table.items():\n        keep(pair)\n",
        "    for n in [1, 2]:\n        for key, value in table.items():\n            keep(value)\n",
        "    for i, pair in enumerate(table.items()):\n        keep(pair)\n",
        "    for pair in set(table.items()):\n        keep(pair)\n",
        "    for pair in list(table.items()):\n        keep(pair)\n",
        "    out = [value for key, value in table.items()]\n    keep(out)\n",
        "    out = {key: value for key, value in table.items()}\n    keep(out)\n",
        "    out = (value for key, value in table.items())\n    keep(out.collect())\n",
        "    read = () => len([key for key, value in table.items()])\n    keep(read())\n",
    ];
    let mut failures = Vec::new();
    for element in ["int", "str", "tuple[str, str]", "Key"] {
        for form in forms {
            let source = format!("{PRELUDE}def run(table: dict[str, {element}]) -> None:\n{form}");
            if let Err(error) = lowered(&source) {
                failures.push(format!("{element}:\n{form}{error}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}
