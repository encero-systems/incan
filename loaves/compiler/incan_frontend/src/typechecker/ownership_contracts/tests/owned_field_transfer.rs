//! An explicit owned local can take a stored field out of a local the frame owns; the field is then moved.

use super::checked;

const ENTRY: &str = "@derive(Clone)\nmodel Entry:\n    pub key: int\n    pub value: str\n\n";

/// The refusals of one checked program, rendered for assertion messages.
fn refusals(body: &str) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let checker = checked(&format!("{ENTRY}{body}"))?;
    Ok(checker.errors.iter().map(|error| error.message.clone()).collect())
}

/// Taking a field leaves the local's other fields readable; the taken field cannot be read again.
#[test]
fn a_taken_field_is_moved_and_the_other_fields_stay() -> Result<(), Box<dyn std::error::Error>> {
    let accepted = "def take(mut entries: list[Entry]) -> str:\n    removed = entries.pop()\n    let value: Owned[str] = removed.value\n    println(removed.key)\n    return value\n";
    assert_eq!(refusals(accepted)?, Vec::<String>::new(), "{accepted}");
    for refused in [
        "def take(mut entries: list[Entry]) -> str:\n    removed = entries.pop()\n    let value: Owned[str] = removed.value\n    println(removed.value)\n    return value\n",
        "def take(mut entries: list[Entry]) -> str:\n    removed = entries.pop()\n    let value: Owned[str] = removed.value\n    kept = removed\n    return value\n",
    ] {
        assert!(
            !refusals(refused)?.is_empty(),
            "a read after the transfer was accepted:\n{refused}"
        );
    }
    Ok(())
}
