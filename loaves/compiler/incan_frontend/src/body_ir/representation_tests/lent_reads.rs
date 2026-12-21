//! Reads that lend: a body that only reads an input, a loop item or a match payload copies none of it (RFC 164).

use super::{bir, shared_reads};
use incan_semantics_core::IncanInputAccess;

/// Settle every shared read of `source`.
fn settled(source: &str) -> Result<bir::BodyIrModule, Box<dyn std::error::Error>> {
    let (_, _, mut module) = super::seed::checked_callable_seed(source)?;
    shared_reads::retain_modules(
        std::slice::from_mut(&mut module),
        crate::body_ir::ContextModules::default(),
    );
    Ok(module)
}

/// The body named `name`.
fn body<'module>(module: &'module bir::BodyIrModule, name: &str) -> Result<&'module bir::Body, String> {
    module
        .bodies
        .iter()
        .find(|body| body.name == name)
        .ok_or_else(|| format!("missing body {name}"))
}

/// How many reads of a body and its closures copy a value: a clone, or an owned temporary that takes a part of its
/// source. A builtin operation reads its inputs in place, so the ownership its call names for them copies nothing.
fn copies(body: &bir::Body) -> usize {
    let mut statements = body.block.stmts.to_vec();
    let mut copies = 0;
    shared_reads::walk_calls_mut(&mut statements, &mut |statement| {
        if let bir::StatementKind::Assign {
            place,
            rvalue: bir::Rvalue::Use(bir::Operand::Place(read)),
        } = &statement.kind
            && read.fact == bir::OwnershipFact::Borrow
            && !read.place.projection.is_empty()
            && let Some(local) = place.local_id().and_then(|local| body.locals.get(local.index()))
            && !matches!(local.ty, super::IncanType::Ref(_))
            && !local.inferred_loan
        {
            copies += 1;
        }
        if matches!(
            &statement.kind,
            bir::StatementKind::Call {
                callee: bir::Callee::Helper(_) | bir::Callee::Method(_),
                ..
            }
        ) {
            return;
        }
        let mut operands = Vec::new();
        crate::body_ir::liveness::own_operands(&mut statement.kind, &mut operands);
        copies += operands
            .into_iter()
            .filter(|operand| matches!(operand, bir::Operand::Place(read) if read.fact == bir::OwnershipFact::Clone))
            .count();
    });
    copies
}

/// Assert how many values each named body of `source` copies.
fn assert_copies(source: &str, expected: &[(&str, usize)]) -> Result<(), Box<dyn std::error::Error>> {
    let module = settled(source)?;
    for (name, count) in expected {
        let body = body(&module, name)?;
        assert_eq!(copies(body), *count, "{name}: {}", body.render_snapshot());
    }
    Ok(())
}

/// An instantiated generic model or enum is lent to a callable that only reads it, as a plain one is, and one the body
/// stores is still taken by value.
#[test]
fn a_generic_model_input_is_lent_to_a_body_that_only_reads_it() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
enum Slot[T]:
    Empty
    Full(T)

model Bin[T]:
    pub items: T
    pub rank: int

def seen[K](value: K) -> int:
    return 1

def slotted[T](slot: Slot[T]) -> int:
    match slot:
        Slot.Full(stored) => return seen(stored)
        Slot.Empty => return 0

def binned[T](bin: Bin[T]) -> int:
    return bin.rank + seen(bin.items)

def twice[T](bin: Bin[T]) -> int:
    return binned(bin) + binned(bin)

def closed(bin: Bin[str]) -> int:
    return bin.rank + twice(bin)

def kept[T](bin: Bin[T]) -> list[Bin[T]]:
    return [bin]
"#;
    let module = settled(source)?;
    for name in ["slotted", "binned", "twice", "closed"] {
        let body = body(&module, name)?;
        assert_eq!(body.params[0].input_access, IncanInputAccess::InferredShared, "{name}");
        assert_eq!(copies(body), 0, "{name}: {}", body.render_snapshot());
    }
    assert_eq!(
        body(&module, "kept")?.params[0].input_access,
        IncanInputAccess::Inferred
    );
    Ok(())
}

/// A text item, payload or field that a body hands to a reader, or reads through a text operation, stays in place in a
/// closed frame as in a generic one. A text the body stores is copied once.
#[test]
fn a_text_is_lent_to_the_readers_it_is_handed_to() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
model Held:
    pub name: str

    def matches(self, other: str) -> bool:
        return self.name == other

def seen[K](value: K) -> int:
    return 1

def size(value: str) -> int:
    return len(value)

def items(values: list[str], held: Held) -> int:
    mut found = 0
    for value in values:
        found += size(value) + size(value) + seen(value)
        if held.matches(value):
            found += 1
    return found

def payload(slot: Option[str]) -> int:
    match slot:
        Some(value) => return size(value) + seen(value)
        None => return 0

def fields(values: list[Held], pairs: list[tuple[int, str]], name: str) -> int:
    mut found = 0
    for value in values:
        found += size(value.name) + len(value.name)
        if value.name == name:
            found += 1
    for pair in pairs:
        found += len(pair.1)
    return found

def owned_field() -> int:
    held = Held(name="ab")
    if held.name == "ab":
        return len(held.name)
    return 0

def methods(values: list[str], whole: str) -> int:
    mut found = 0
    for value in values:
        if value.startswith("a") and value in whole:
            found += len(value.upper()) + len(value.split(","))
    return found

def stored(values: list[Held]) -> list[str]:
    mut names: list[str] = []
    for value in values:
        names.append(value.name)
    return names
"#;
    assert_copies(
        source,
        &[
            ("matches", 0),
            ("items", 0),
            ("payload", 0),
            ("fields", 0),
            ("owned_field", 0),
            ("methods", 0),
            ("stored", 1),
        ],
    )
}

/// A membership test, a count and a lookup only observe their probe, and a variant test only observes its carrier, so
/// neither copies the item or payload it reads. A lookup's default is returned, so it stays owned.
#[test]
fn a_collection_query_observes_its_probe() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
model Held:
    pub name: str

    def listed(self, table: dict[str, int]) -> bool:
        return self.name in table

def tested(keys: list[str], table: dict[str, int], names: set[str], order: list[str]) -> int:
    mut found = 0
    for key in keys:
        if key in table and key in names and key in order:
            found += 1
        if key not in table or key not in names:
            found += 1
    return found

def counted(keys: list[str], order: list[str]) -> int:
    mut found = 0
    for key in keys:
        found += order.count(key)
    return found

def indexed(keys: list[str], table: dict[str, int]) -> int:
    mut found = 0
    for key in keys:
        found += table[key]
    return found

def looked_up(keys: list[str], table: dict[str, int]) -> int:
    mut found = 0
    for key in keys:
        match table.get(key):
            Some(value) => found += value
            None => pass
    return found

def pairs(keys: list[tuple[str, int]], table: dict[tuple[str, int], int]) -> int:
    mut found = 0
    for key in keys:
        if key in table:
            found += 1
    return found

def generic[T with (Clone, Eq, Hash)](keys: list[T], table: dict[T, int], names: set[T]) -> int:
    mut found = 0
    for key in keys:
        if key in table and key in names:
            found += 1
    return found

def carriers(slots: list[Option[str]], outcomes: list[Result[str, str]]) -> int:
    mut found = 0
    for slot in slots:
        if slot.is_some() or slot.is_none():
            found += 1
    for outcome in outcomes:
        if outcome.is_ok() or outcome.is_err():
            found += 1
    return found
"#;
    assert_copies(
        source,
        &[
            ("listed", 0),
            ("tested", 0),
            ("counted", 0),
            ("indexed", 0),
            ("looked_up", 0),
            ("pairs", 0),
            ("generic", 0),
            ("carriers", 0),
        ],
    )
}
