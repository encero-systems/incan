//! The operands of an index, a slice and an index assignment are evaluated in the order they are written: the indexed
//! value, then the index or the slice bounds, then an assigned value; an augmented index assignment evaluates its
//! indexed value and index once (#3886).

use super::checked_seed;

/// Functions that print a label and return a value, beside static storage a write can name.
const NOTES: &str = "static TOTALS: dict[str, int] = {}\n\n\
def note(label: str, value: int) -> int:\n    println(label)\n    return value\n\n\
def key(label: str) -> str:\n    println(label)\n    return label\n\n\
def items(label: str) -> list[int]:\n    println(label)\n    return [1, 2, 3]\n\n";

/// The rendered Body IR of the function `run` whose body is `lines`, after the helpers.
fn run_body(lines: &str) -> Result<String, Box<dyn std::error::Error>> {
    let source = format!("{NOTES}def run() -> None:\n{lines}\n");
    let (_, _, seed) = checked_seed(&source)?;
    let run = seed
        .bodies
        .iter()
        .find(|body| body.name == "run")
        .ok_or("missing run body")?;
    let rendered = format!("{run:?}");
    assert!(!rendered.contains("Unsupported"), "{rendered}");
    Ok(rendered)
}

/// Assert that each label's operand occurs once, in the order given.
fn assert_in_order(rendered: &str, labels: &[&str]) {
    let mut last = 0;
    for label in labels {
        let quoted = format!("\"{label}\"");
        assert_eq!(
            rendered.matches(&quoted).count(),
            1,
            "{label} is evaluated once: {rendered}"
        );
        let at = rendered.find(&quoted).unwrap_or_default();
        assert!(at > last, "{label} follows the operands written before it: {rendered}");
        last = at;
    }
}

/// A receiver is evaluated before its index, and a byte literal retains the same native carrier as a local.
#[test]
fn an_index_evaluates_the_indexed_value_before_the_index() -> Result<(), Box<dyn std::error::Error>> {
    let rendered = run_body("    value = items(\"a-indexed\")[note(\"b-index\", 0)]\n    println(value)")?;
    assert_in_order(&rendered, &["a-indexed", "b-index"]);
    super::borrowed_plans::lowered(
        "def literal() -> u8:\n    return b\"\\0\"[0]\n\ndef bound() -> u8:\n    value = b\"\\0\"\n    return value[0]\n",
    )?;
    Ok(())
}

/// A slice evaluates its bounds once and owns its value before a subsequent index projects through it.
#[test]
fn a_slice_evaluates_the_value_before_its_bounds() -> Result<(), Box<dyn std::error::Error>> {
    let rendered = run_body(
        "    part = items(\"a-sliced\")[note(\"b-lower\", 0):note(\"c-upper\", 2):note(\"d-step\", 1)]\n    println(len(part))",
    )?;
    assert_in_order(&rendered, &["a-sliced", "b-lower", "c-upper", "d-step"]);
    let source = format!(
        "{NOTES}def run() -> None:\n    value = items(\"a-sliced\")[note(\"b-lower\", 0):note(\"c-upper\", 2)][note(\"d-index\", 0)]\n    println(value)\n"
    );
    let (_, _, seed) = checked_seed(&source)?;
    let run = seed
        .bodies
        .iter()
        .find(|body| body.name == "run")
        .ok_or("missing run body")?;
    assert!(
        run.block.stmts.iter().any(|statement| matches!(
            &statement.kind,
            super::bir::StatementKind::Assign {
                rvalue: super::bir::Rvalue::Use(super::bir::Operand::Place(read)), ..
            } if read.place.projection.last().is_some_and(|step| matches!(step, super::bir::PlaceElem::Slice { .. }))
        )),
        "a value-producing slice must be stored before projecting its element: {run:?}"
    );
    Ok(())
}

#[test]
fn a_static_index_assignment_evaluates_the_index_before_the_value() -> Result<(), Box<dyn std::error::Error>> {
    let rendered = run_body("    TOTALS[key(\"a-key\")] = note(\"b-value\", 9)")?;
    assert_in_order(&rendered, &["a-key", "b-value"]);
    Ok(())
}

#[test]
fn an_augmented_index_assignment_evaluates_its_index_once() -> Result<(), Box<dyn std::error::Error>> {
    let rendered = run_body(
        "    mut values = [1, 2]\n    values[note(\"a-index\", 0)] += note(\"b-value\", 10)\n    println(values[0])",
    )?;
    assert_in_order(&rendered, &["a-index", "b-value"]);
    Ok(())
}

/// A negative position counts back from the end of the tuple, so it names the same place as the position from the
/// front, at every depth. A position before the first element is still refused by its written number.
#[test]
fn a_negative_tuple_position_names_the_element_from_the_front() -> Result<(), Box<dyn std::error::Error>> {
    let read = |outer: &str, inner: &str| {
        run_body(&format!(
            "    pair = (1, ([2], 3))\n    println(len(pair[{outer}][{inner}]))\n    println(pair[{outer}][1])"
        ))
    };
    let places = |rendered: &str| -> Vec<String> {
        rendered
            .match_indices("Index(")
            .map(|(at, _)| rendered[at..].chars().take(32).collect())
            .collect()
    };
    let front = places(&read("1", "0")?);
    assert!(front.len() >= 4, "{front:?}");
    assert_eq!(places(&read("-1", "-2")?), front);
    let refused = run_body("    pair = (1, 2)\n    println(pair[-3])")
        .err()
        .ok_or("a position before the tuple")?;
    assert!(
        refused
            .to_string()
            .contains("Tuple index -3 is out of bounds for tuple of length 2"),
        "{refused}"
    );
    Ok(())
}
