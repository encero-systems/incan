//! A plain value that a live partial, closure or lazy reader still reads is copied when it is placed in another
//! value, as a later use of its name would copy it. A holder that may write, and a written ownership contract, keep
//! the refusal.

use super::{checked, source_graph};

/// What the flow recorded for `source`, shown when an assertion fails.
fn flow_report(source: &str) -> String {
    match source_graph(source) {
        Ok(Ok(graph)) => graph
            .nodes
            .iter()
            .enumerate()
            .map(|(index, node)| format!("{index}: {:?} {:?} -> {:?}", node.event, node.span, node.successors))
            .collect::<Vec<_>>()
            .join("\n"),
        Ok(Err(unavailable)) => format!("no flow: {unavailable:?}"),
        Err(error) => format!("no graph: {error}"),
    }
}

/// The rendered errors of `source`: code, message, related labels and hints.
fn refusals(source: &str) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let checker = checked(source)?;
    Ok(checker
        .errors
        .iter()
        .map(|error| {
            let related = error
                .related_spans()
                .iter()
                .map(|related| related.label.clone())
                .collect::<Vec<_>>();
            format!(
                "{:?} {} | {} | {}",
                error.stable_code(),
                error.message,
                related.join(" / "),
                error.hints().join(" / ")
            )
        })
        .collect())
}

/// A `setdefault` entry holds its dict exclusively, so the dict is not copied while the entry is used. The refusal
/// names the entry and the dict and gives both fixes.
#[test]
fn a_dict_a_live_setdefault_entry_holds_is_refused_with_both_fixes() -> Result<(), Box<dyn std::error::Error>> {
    let source = "def main() -> None:\n    mut table: dict[str, list[str]] = {}\n    entry = table.setdefault(\"a\", [\"first\", \"second\"])\n    mut held = [table]\n    held[0][\"b\"] = [\"junk\"]\n    println(entry)\n    println(len(held[0]))\n";
    let found = refusals(source)?;
    assert!(!found.is_empty(), "{source}\n{found:?}\n{}", flow_report(source));
    for expected in [
        "INCAN-T0126",
        "`table` is read here while `entry`, an entry of it from `setdefault`, is still used",
        "`entry` holds `table` from here, because `setdefault` may insert into it",
        "`entry` is used again here",
        "Use `entry` for the last time before this line, or read the value again with `table[key]` after it",
    ] {
        assert!(found[0].contains(expected), "{expected}: {found:?}");
    }
    Ok(())
}
