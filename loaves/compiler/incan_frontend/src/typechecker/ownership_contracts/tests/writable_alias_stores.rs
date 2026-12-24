//! A store of a value read through a writable alias or an exclusive borrow (RFC 129, RFC 164). The explicit borrow
//! itself is never copied; a field or element read through it, or through a writable alias, is a read of a
//! caller-visible place and is copied; storage the body owns moves at its last use.

use super::checked;

const DECLARATIONS: &str = r#"@derive(Clone)
model Selected:
    pub home: str


@derive(Clone)
model Capture:
    pub selected: Selected


model Pending:
    pub capture: Capture


model Holder:
    pub table: dict[str, int]


model Kept:
    pub selected: Selected


enum Chosen:
    Of(Selected)
    Empty
"#;

/// The refusals of `body` after the shared declarations, rendered with their hints for assertion messages. With
/// `proved`, the body's first signature also takes an explicit owned input, so it owes an ownership proof.
fn refusals(body: &str, proved: bool) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let body = if proved {
        body.replacen(") ->", ", proof: Owned[int] = 0) ->", 1)
    } else {
        body.to_string()
    };
    let checker = checked(&format!("{DECLARATIONS}\n\n{body}"))?;
    Ok(checker.errors.iter().map(|error| format!("{error:?}")).collect())
}

/// Storing the exclusive borrow itself is refused on both routes, and the refusal says to write `.clone()`.
#[test]
fn the_exclusive_borrow_itself_is_never_copied_into_a_store() -> Result<(), Box<dyn std::error::Error>> {
    let bodies = [
        (
            "a field",
            "def keep(mut staged: BorrowedMut[dict[str, int]]) -> Holder:\n    return Holder(table=staged)\n",
        ),
        (
            "a list",
            "def keep(mut staged: BorrowedMut[Selected]) -> list[Selected]:\n    return [staged]\n",
        ),
        (
            "a variant",
            "def keep(mut staged: BorrowedMut[Selected]) -> Chosen:\n    return Chosen.Of(staged)\n",
        ),
    ];
    for (name, body) in bodies {
        for proved in [false, true] {
            let refusals = refusals(body, proved)?;
            assert!(
                refusals.iter().any(|refusal| refusal.contains(".clone()")),
                "{name}, proved {proved}: {refusals:?}"
            );
        }
    }
    Ok(())
}

/// A field read through an exclusive borrow, a shared borrow, and a writable alias of a `mut` parameter are each
/// stored as a copy, on both routes.
#[test]
fn a_value_read_through_a_borrow_or_writable_alias_is_stored_as_a_copy() -> Result<(), Box<dyn std::error::Error>> {
    let bodies = [
        (
            "a field through an exclusive borrow, in Some",
            "def pick(mut pending: BorrowedMut[Pending]) -> Option[Selected]:\n    return Some(pending.capture.selected)\n",
        ),
        (
            "a field through an exclusive borrow, in a field",
            "def pick(mut pending: BorrowedMut[Pending]) -> Kept:\n    return Kept(selected=pending.capture.selected)\n",
        ),
        (
            "a field through an exclusive borrow, in a variant",
            "def pick(mut pending: BorrowedMut[Pending]) -> Chosen:\n    return Chosen.Of(pending.capture.selected)\n",
        ),
        (
            "a shared borrow, in a field",
            "def pick(selected: Borrowed[Selected]) -> Kept:\n    return Kept(selected=selected)\n",
        ),
        (
            "a shared borrow, in a variant",
            "def pick(selected: Borrowed[Selected]) -> Chosen:\n    return Chosen.Of(selected)\n",
        ),
    ];
    for (name, body) in bodies {
        for proved in [false, true] {
            assert_eq!(refusals(body, proved)?, Vec::<String>::new(), "{name}, proved {proved}");
        }
    }
    let alias = "def gather(mut spans: dict[str, int]) -> Holder:\n    mut modules = spans\n    modules[\"a\"] = 1\n    return Holder(table=modules)\n";
    assert_eq!(refusals(alias, false)?, Vec::<String>::new(), "{alias}");
    Ok(())
}
