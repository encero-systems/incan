//! A model the frame owns gives a field up at its last read, whether a binding or a temporary holds it, whether the
//! model is generic, and whether the field holds a model, a collection or a type parameter's value.

use super::{bir, checked_seed};

const MODELS: &str = "@derive(Clone)\nmodel Held:\n    pub rank: int\n    pub items: list[int]\n    pub label: str\n@derive(Clone)\nmodel Pair:\n    pub key: int\n    pub value: Held\n@derive(Clone)\nmodel Entry[K with Clone, V with Clone]:\n    pub key: K\n    pub value: V\ndef held() -> Held:\n    return Held(rank=1, items=[1], label=\"a\")\n";

/// The ownership of each field read `take` returns, assigns or passes to a call, in source order.
fn field_reads(take: &str) -> Result<Vec<(bir::OwnershipFact, bool)>, Box<dyn std::error::Error>> {
    let source = format!("{MODELS}{take}");
    let (_, _, module) = checked_seed(&source)?;
    let body = module
        .bodies
        .iter()
        .find(|body| body.name == "take")
        .ok_or("missing field body")?;
    Ok(body
        .block
        .stmts
        .iter()
        .flat_map(|statement| match &statement.kind {
            bir::StatementKind::Return { value: Some(value) }
            | bir::StatementKind::Assign {
                rvalue: bir::Rvalue::Use(value),
                ..
            } => vec![value],
            bir::StatementKind::Call { args, .. } => args.iter().filter_map(bir::ArgumentElement::as_one).collect(),
            _ => Vec::new(),
        })
        .filter_map(|operand| match operand {
            bir::Operand::Place(read) if matches!(read.place.projection.as_slice(), [bir::PlaceElem::Field { .. }]) => {
                Some((read.fact, read.last_use))
            }
            _ => None,
        })
        .collect())
}

/// A temporary, a generic model's instance and a collection field all hand the field over at the owner's last read.
#[test]
fn an_owned_model_hands_its_field_over_at_its_last_read() -> Result<(), Box<dyn std::error::Error>> {
    for take in [
        "def take() -> Held:\n    pair = Pair(key=1, value=held())\n    return pair.value\n",
        "def take() -> Held:\n    return Pair(key=2, value=held()).value\n",
        "def take[K with Clone, V with Clone](mut entries: list[Entry[K, V]]) -> V:\n    removed = entries.pop()\n    return removed.value\n",
        "def take(mut entries: list[Entry[int, Held]]) -> Held:\n    removed = entries.pop()\n    return removed.value\n",
        "def take() -> list[int]:\n    value = held()\n    return value.items\n",
    ] {
        assert_eq!(field_reads(take)?, [(bir::OwnershipFact::Move, true)], "{take}");
    }
    Ok(())
}

/// A field read before its owner is read again is copied, and a text field stays in its model.
#[test]
fn a_field_stays_until_the_last_read_and_text_stays() -> Result<(), Box<dyn std::error::Error>> {
    for take in [
        "def keep(first: Held, second: Held) -> Held:\n    return first\ndef take() -> Held:\n    pair = Pair(key=1, value=held())\n    return keep(pair.value, pair.value)\n",
        "def take() -> str:\n    value = held()\n    return value.label\n",
    ] {
        let reads = field_reads(take)?;
        let first = reads.first().ok_or("no field read")?;
        assert_ne!(first.0, bir::OwnershipFact::Move, "{take}: {reads:?}");
    }
    Ok(())
}
