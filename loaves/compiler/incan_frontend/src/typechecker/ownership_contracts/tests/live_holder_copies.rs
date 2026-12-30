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

/// The model the partial programs call through.
const USER: &str = "\n\nmodel User:\n    names: list[str]\n\n    def label(self, width: int, pad: int) -> int:\n        println(self.names)\n        return len(self.names) + width + pad\n";

/// A model a live partial borrows is copied into the list; the partial goes on reading the original. With the
/// partial's last call before the list, the model moves.
#[test]
fn a_value_a_live_partial_borrows_is_copied_into_a_list() -> Result<(), Box<dyn std::error::Error>> {
    for body in [
        "def main() -> None:\n    user = User(names=[\"first\", \"second\"])\n    call = partial user.label(pad=0)\n    mut held = [user]\n    held[0].names.append(\"third\")\n    println(call(width=1))\n    println(held[0].names)\n",
        "def main() -> None:\n    user = User(names=[\"first\", \"second\"])\n    call = partial user.label(pad=0)\n    println(call(width=1))\n    mut held = [user]\n    held[0].names.append(\"third\")\n    println(held[0].names)\n",
    ] {
        let source = format!("{body}{USER}");
        let found = refusals(&source)?;
        assert!(found.is_empty(), "{source}\n{found:?}\n{}", flow_report(&source));
    }
    Ok(())
}

/// An `Owned` parameter is a written contract the compiler does not repair with a copy: passing the model a live
/// partial borrows to it is refused, and the message names the partial.
#[test]
fn an_owned_parameter_keeps_the_move_refused() -> Result<(), Box<dyn std::error::Error>> {
    let source = format!(
        "def main() -> None:\n    user = User(names=[\"first\", \"second\"])\n    call = partial user.label(pad=0)\n    keep(user)\n    println(call(width=1))\n\n\ndef keep(user: Owned[User]) -> None:\n    println(user.names)\n{USER}"
    );
    let found = refusals(&source)?;
    assert!(
        found
            .iter()
            .any(|error| error.contains("INCAN-T0126") && error.contains("while the partial `call` borrows it")),
        "{source}\n{found:?}\n{}",
        flow_report(&source)
    );
    Ok(())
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
