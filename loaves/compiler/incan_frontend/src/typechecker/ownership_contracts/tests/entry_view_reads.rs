//! While a `setdefault` entry bound to a local lives it is the only access to its dict, so a read of the dict, such as
//! `get` or `len`, is refused naming the entry. After the entry's last use the dict is free again. Neither case shows
//! the internal note that the body's flow could not be proved.

use super::checked;

/// The internal stop a user must not see for a dict read beside a `setdefault` entry.
const INTERNAL_STOP: &str = "no completed source flow proof";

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
                "{:?} {} | {} | {} | {}",
                error.stable_code(),
                error.message,
                related.join(" / "),
                error.notes().join(" / "),
                error.hints().join(" / ")
            )
        })
        .collect())
}

/// A program that reads `table` with `read` while `entry`, a `setdefault` entry of it, is still used.
fn reading_while_the_entry_lives(read: &str) -> String {
    format!(
        "def main() -> None:\n    mut table: dict[str, list[int]] = {{\"a\": [1]}}\n    entry = table.setdefault(\"a\", [0])\n    \
found = {read}\n    println(entry)\n    println(found)\n"
    )
}

/// Assert that `source` is refused with the entry's message and both fixes, and no internal stop.
fn assert_entry_refusal(source: &str) -> Result<(), Box<dyn std::error::Error>> {
    let found = refusals(source)?;
    assert!(!found.is_empty(), "{source}");
    assert!(
        found.iter().all(|error| !error.contains(INTERNAL_STOP)),
        "{source}\n{found:#?}"
    );
    for expected in [
        "INCAN-T0126",
        "while `entry`, an entry of it from `setdefault`, is still used",
        "`entry` holds `table` from here, because `setdefault` may insert into it",
        "Use `entry` for the last time before this line, or read the value again with `table[key]` after it",
    ] {
        assert!(found[0].contains(expected), "{expected}\n{source}\n{found:#?}");
    }
    Ok(())
}

/// `table.get("b")` while the entry lives is refused with the entry's message.
#[test]
fn a_get_while_a_setdefault_entry_lives_is_refused_naming_the_entry() -> Result<(), Box<dyn std::error::Error>> {
    assert_entry_refusal(&reading_while_the_entry_lives("table.get(\"b\")"))
}

/// `len(table)` while the entry lives is refused with the same message.
#[test]
fn a_len_while_a_setdefault_entry_lives_is_refused_naming_the_entry() -> Result<(), Box<dyn std::error::Error>> {
    assert_entry_refusal(&reading_while_the_entry_lives("len(table)"))
}

/// After the entry's last use, `get`, `len` and `in` read the dict freely.
#[test]
fn reads_after_the_entrys_last_use_are_accepted() -> Result<(), Box<dyn std::error::Error>> {
    let source = "def main() -> None:\n    mut table: dict[str, list[int]] = {\"a\": [1]}\n    \
entry = table.setdefault(\"a\", [0])\n    println(entry)\n    found = table.get(\"b\")\n    println(found)\n    \
println(len(table))\n    println(\"a\" in table)\n";
    let found = refusals(source)?;
    assert!(found.is_empty(), "{found:#?}");
    Ok(())
}
