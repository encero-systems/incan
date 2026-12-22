//! A model the frame owns gives a field up at its last read, whether a binding or a temporary holds it, whether the
//! model is generic, and whether the field holds a model, a collection, text or a type parameter's value.

use super::{bir, checked_seed};
use incan_lang::lang::traits::{self, TraitId};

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

/// A temporary, a generic model's instance, a collection field and a text field all hand the field over at the owner's
/// last read.
#[test]
fn an_owned_model_hands_its_field_over_at_its_last_read() -> Result<(), Box<dyn std::error::Error>> {
    for take in [
        "def take() -> Held:\n    pair = Pair(key=1, value=held())\n    return pair.value\n",
        "def take() -> Held:\n    return Pair(key=2, value=held()).value\n",
        "def take[K with Clone, V with Clone](mut entries: list[Entry[K, V]]) -> V:\n    removed = entries.pop()\n    return removed.value\n",
        "def take(mut entries: list[Entry[int, Held]]) -> Held:\n    removed = entries.pop()\n    return removed.value\n",
        "def take() -> list[int]:\n    value = held()\n    return value.items\n",
        "def take() -> str:\n    value = held()\n    return value.label\n",
    ] {
        assert_eq!(field_reads(take)?, [(bir::OwnershipFact::Move, true)], "{take}");
    }
    Ok(())
}

/// An explicit owned local takes a stored field out of a model the frame owns: the field moves, and the model keeps
/// only its other fields for its scope-exit drop.
#[test]
fn an_explicit_owned_local_takes_a_field_out_of_its_owner() -> Result<(), Box<dyn std::error::Error>> {
    for take in [
        "def take[K with Clone, V with Clone](mut entries: list[Entry[K, V]]) -> V:\n    removed = entries.pop()\n    let value: Owned[V] = removed.value\n    return value\n",
        "def take(mut entries: list[Entry[int, str]]) -> str:\n    removed = entries.pop()\n    let value: Owned[str] = removed.value\n    return value\n",
    ] {
        let reads = field_reads(take)?;
        assert_eq!(
            reads.first(),
            Some(&(bir::OwnershipFact::Move, true)),
            "{take}: {reads:?}"
        );
    }
    Ok(())
}

/// A field read before its owner is read again is copied, text included.
#[test]
fn a_field_stays_until_the_last_read() -> Result<(), Box<dyn std::error::Error>> {
    for take in [
        "def keep(first: Held, second: Held) -> Held:\n    return first\ndef take() -> Held:\n    pair = Pair(key=1, value=held())\n    return keep(pair.value, pair.value)\n",
        "def keep(first: str, second: str) -> str:\n    return first\ndef take() -> str:\n    value = held()\n    return keep(value.label, value.label)\n",
    ] {
        let reads = field_reads(take)?;
        let first = reads.first().ok_or("no field read")?;
        assert_ne!(first.0, bir::OwnershipFact::Move, "{take}: {reads:?}");
    }
    Ok(())
}

/// The scrutinee and the facts of the nominal field bindings of `name`'s first match.
fn nominal_bindings(module: &bir::BodyIrModule, name: &str) -> Result<String, Box<dyn std::error::Error>> {
    let body = module
        .bodies
        .iter()
        .find(|body| body.name == name)
        .ok_or("missing match body")?;
    body.block
        .stmts
        .iter()
        .find_map(|statement| match &statement.kind {
            bir::StatementKind::Assign {
                rvalue: bir::Rvalue::Match { scrutinee, arms },
                ..
            } => Some(format!(
                "{scrutinee:?} {:?}",
                arms.iter().map(|arm| &arm.pattern).collect::<Vec<_>>()
            )),
            _ => None,
        })
        .ok_or_else(|| format!("{name} has no match").into())
}

/// A nominal pattern over a model the frame owns takes a field as a field read does: a binding that moves the field
/// takes it out of the model, and a binding read before the model is read again copies it.
#[test]
fn a_matched_owned_model_hands_a_bound_field_over() -> Result<(), Box<dyn std::error::Error>> {
    let source = format!(
        "{MODELS}def moved(mut entries: list[Pair]) -> Held:\n    removed = entries.pop()\n    match removed:\n        Pair(key=_, value=value) => return value\ndef copied(mut entries: list[Pair]) -> int:\n    removed = entries.pop()\n    match removed:\n        Pair(key=_, value=value) => return value.rank + removed.value.rank\n"
    );
    let (_, _, module) = checked_seed(&source)?;
    let moved = nominal_bindings(&module, "moved")?;
    assert!(moved.contains("fact: Move"), "{moved}");
    let copied = nominal_bindings(&module, "copied")?;
    assert!(!copied.contains("fact: Move"), "{copied}");
    let plan = super::borrowed_plans::lowered(&source)?;
    let blocks = |name: &str| {
        plan.functions
            .iter()
            .find(|function| function.name == name)
            .map(|function| format!("{:?}", function.blocks))
            .ok_or_else(|| format!("missing planned function {name}"))
    };
    let moved = blocks("moved")?;
    assert!(!moved.contains(traits::as_str(TraitId::Clone)), "{moved}");
    let copied = blocks("copied")?;
    assert!(copied.contains(traits::as_str(TraitId::Clone)), "{copied}");
    Ok(())
}
