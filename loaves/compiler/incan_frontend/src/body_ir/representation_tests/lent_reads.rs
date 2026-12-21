//! Reads that lend: a body that only reads an input, a loop item, a match payload or a captured value copies none of
//! it (RFC 164), and a closure that ends with its frame borrows what it captures (RFC 154).

use super::{bir, shared_reads};
use incan_lang::lang::builtins::{BuiltinFnId, BuiltinMethodId};
use incan_lang::lang::surface::dict_methods::DictMethodId;
use incan_lang::lang::types::collections::CollectionTypeId;
use incan_semantics_core::IncanInputAccess;

/// Settle every shared read of `source`.
pub(super) fn settled(source: &str) -> Result<bir::BodyIrModule, Box<dyn std::error::Error>> {
    let (_, _, mut module) = super::seed::checked_callable_seed(source)?;
    shared_reads::retain_modules(
        std::slice::from_mut(&mut module),
        crate::body_ir::ContextModules::default(),
    );
    Ok(module)
}

/// The body named `name`.
pub(super) fn body<'module>(module: &'module bir::BodyIrModule, name: &str) -> Result<&'module bir::Body, String> {
    module
        .bodies
        .iter()
        .find(|body| body.name == name)
        .ok_or_else(|| format!("missing body {name}"))
}

/// How many reads of a body and its closures copy a value: a clone, an owned temporary that takes a part of its source,
/// or an owned loop item. A builtin operation reads its inputs in place, so the ownership its call names for them
/// copies nothing.
pub(super) fn copies(body: &bir::Body) -> usize {
    let mut statements = body.block.stmts.to_vec();
    let mut copies = 0;
    let owns = |place: &bir::Place| {
        place
            .local_id()
            .and_then(|local| body.locals.get(local.index()))
            .is_some_and(|local| {
                !local.inferred_loan
                    && !matches!(local.ty, super::IncanType::Ref(_))
                    && !local.ty.abi_v0_facts().ownership.is_trivially_copy()
            })
    };
    shared_reads::walk_calls_mut(&mut statements, &mut |statement| {
        copies += usize::from(match &statement.kind {
            bir::StatementKind::Assign {
                place,
                rvalue: bir::Rvalue::Use(bir::Operand::Place(read)),
            } => read.fact == bir::OwnershipFact::Borrow && !read.place.projection.is_empty() && owns(place),
            bir::StatementKind::IterNext { destination, .. } => owns(destination),
            _ => false,
        });
        if let bir::StatementKind::Call { callee, .. } = &statement.kind
            && match callee {
                bir::Callee::Helper(_) | bir::Callee::Method(_) => true,
                bir::Callee::Function(bir::CallableTarget::Named(target)) => target.builtin == Some(BuiltinFnId::Len),
                _ => false,
            }
        {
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

/// Every closure capture of a body, in construction order.
fn captures(body: &bir::Body) -> Vec<bir::OwnershipFact> {
    let mut facts = Vec::new();
    shared_reads::walk(&body.block.stmts, &mut |statement| {
        if let bir::StatementKind::Assign {
            rvalue: bir::Rvalue::Closure { captured_operands, .. },
            ..
        } = &statement.kind
        {
            facts.extend(captured_operands.iter().filter_map(|operand| match operand {
                bir::Operand::Place(read) => Some(read.fact),
                bir::Operand::Constant(_) => None,
            }));
        }
    });
    facts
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

/// An Option or Result method reads a lent carrier in place, hands its callback the payload in place and answers with a
/// loan when the answer is only read. An answer the body stores is copied once.
#[test]
fn a_carrier_method_reads_its_receiver_in_place() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
model Held:
    pub name: str

def reads(held: Held) -> int:
    return len(held.name)

def seen[K](value: K) -> int:
    return 1

def defaulted(slots: list[Option[str]], other: str) -> int:
    mut found = 0
    for slot in slots:
        found += len(slot.unwrap_or(other))
    return found

def unwrapped(slots: list[Option[Held]]) -> int:
    mut found = 0
    for slot in slots:
        found += reads(slot.unwrap())
    return found

def generic[T](slots: list[Option[T]], other: T) -> int:
    mut found = 0
    for slot in slots:
        found += seen(slot.unwrap_or(other)) + seen(slot.unwrap())
    return found

def mapped(slots: list[Result[Held, str]]) -> int:
    mut found = 0
    for slot in slots:
        found += slot.map((held) => len(held.name)).unwrap_or(0)
    return found

def refused(slots: list[Result[int, Held]]) -> int:
    mut found = 0
    for slot in slots:
        if slot.map_err(reads).is_err():
            found += 1
    return found

def input(slot: Option[str]) -> int:
    return len(slot.unwrap_or("b"))

def built() -> Option[str]:
    return Some("a")

def owned(other: str) -> int:
    return len(built().unwrap_or(other)) + len(other)

def looped(slots: list[Option[list[str]]], other: list[str]) -> int:
    mut found = 0
    for slot in slots:
        for name in slot.unwrap_or(other):
            found += len(name)
        found += len(slot.unwrap_or(other)[0])
    return found

def deferred(slot: Option[str], other: str) -> int:
    run = () => len(slot.unwrap_or(other))
    return run()

def names() -> Option[list[str]]:
    return Some(["a"])

def collected(other: list[str]) -> list[str]:
    mut found: list[str] = []
    for name in names().unwrap_or(other):
        found.append(name)
    return found

def stored(slots: list[Option[str]]) -> list[str]:
    mut found: list[str] = []
    for slot in slots:
        found.append(slot.unwrap_or("b"))
    return found
"#;
    assert_copies(
        source,
        &[
            ("defaulted", 0),
            ("unwrapped", 0),
            ("generic", 0),
            ("mapped", 0),
            ("refused", 0),
            ("input", 0),
            ("owned", 0),
            ("looped", 0),
            ("deferred", 0),
            ("stored", 1),
        ],
    )?;
    let module = settled(source)?;
    // A loop that keeps its items takes them out of the answer it owns.
    let collected = body(&module, "collected")?;
    assert!(
        !collected
            .locals
            .iter()
            .any(|local| matches!(local.ty, super::IncanType::Ref(_))),
        "{}",
        collected.render_snapshot()
    );
    for name in ["input", "owned", "deferred"] {
        assert_eq!(
            body(&module, name)?.params[0].input_access,
            IncanInputAccess::InferredShared,
            "{name}"
        );
    }
    Ok(())
}

/// Bodies that loop over a set, a dictionary, its keys and its values, with the controls that change or keep an item.
const HASHED_LOOP_SOURCE: &str = r#"
@derive(Eq, Hash)
model Key:
    pub name: str

def seen[K](value: K) -> int:
    return 1

def names(values: set[str]) -> int:
    mut found = 0
    for value in values:
        found += len(value)
    return found

def table_keys(table: dict[Key, int]) -> int:
    mut found = 0
    for key in table:
        found += len(key.name) + table[key]
    return found

def key_view(table: dict[str, int]) -> int:
    mut found = 0
    for key in table.keys():
        found += len(key)
    return found

def value_view(table: dict[Key, Key]) -> int:
    mut found = 0
    for value in table.values():
        found += len(value.name)
    return found

def generic[K with (Eq, Hash), V](table: dict[K, V], values: set[K]) -> int:
    mut found = 0
    for key in table:
        found += seen(key)
    for key in table.keys():
        found += seen(key)
    for value in table.values():
        found += seen(value)
    for value in values:
        found += seen(value)
    return found

def nested(tables: list[dict[str, set[str]]]) -> int:
    mut found = 0
    for table in tables:
        for group in table.values():
            for value in group:
                found += len(value)
    return found

def kept(values: set[str]) -> list[str]:
    mut found: list[str] = []
    for value in values:
        found.append(value)
    return found

def grown(mut table: dict[str, int]) -> int:
    for key in table.keys():
        table[key + "x"] = 1
    return len(table)

def replaced(mut table: dict[str, int]) -> int:
    for key in table:
        table[key] = 2
    return len(table)
"#;

/// The collections a body's loops walk with one native iterator, in local order.
fn walked(body: &bir::Body) -> Vec<String> {
    body.locals
        .iter()
        .filter_map(|local| match &local.ty {
            super::IncanType::Ref(owner)
                if local.origin == bir::LocalOrigin::Temporary
                    && matches!(
                        owner.collection(),
                        Some((CollectionTypeId::Set | CollectionTypeId::Dict, _))
                    ) =>
            {
                Some(owner.to_string())
            }
            _ => None,
        })
        .collect()
}

/// A loop that leaves its set or dictionary unchanged walks it in place and copies no item, and a loop over the keys
/// builds no list of them.
#[test]
fn a_loop_walks_an_unchanged_hashed_collection_in_place() -> Result<(), Box<dyn std::error::Error>> {
    let module = settled(HASHED_LOOP_SOURCE)?;
    for (name, loops) in [
        ("names", 1),
        ("table_keys", 1),
        ("key_view", 1),
        ("value_view", 1),
        ("generic", 4),
        ("nested", 2),
    ] {
        let body = body(&module, name)?;
        assert_eq!(copies(body), 0, "{name}: {}", body.render_snapshot());
        assert_eq!(walked(body).len(), loops, "{name}: {}", body.render_snapshot());
        assert_eq!(key_lists(body), 0, "{name}: {}", body.render_snapshot());
    }
    let kept = body(&module, "kept")?;
    assert_eq!(copies(kept), 1, "{}", kept.render_snapshot());
    assert_eq!(walked(kept).len(), 1, "{}", kept.render_snapshot());
    Ok(())
}

/// A loop whose body changes its dictionary visits the keys it started with: those of the list `keys()` built, or the
/// ones it polls by position.
#[test]
fn a_loop_that_changes_its_dictionary_keeps_its_own_keys() -> Result<(), Box<dyn std::error::Error>> {
    let module = settled(HASHED_LOOP_SOURCE)?;
    let grown = body(&module, "grown")?;
    assert_eq!(key_lists(grown), 1, "{}", grown.render_snapshot());
    for name in ["grown", "replaced"] {
        let body = body(&module, name)?;
        assert!(walked(body).is_empty(), "{name}: {}", body.render_snapshot());
    }
    Ok(())
}

/// A comprehension in a closure walks its collection and lends its items as one in a function does. One that keeps its
/// items copies each of them.
#[test]
fn a_comprehension_in_a_closure_lends_its_items() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
def names(names: set[str], table: dict[str, int], order: list[str]) -> int:
    walked = () => [len(name) for name in names]
    keyed = () => [len(key) for key in table.keys()]
    listed = () => [len(name) for name in order]
    return len(walked()) + len(keyed()) + len(listed())

def kept(names: set[str]) -> int:
    run = () => [name for name in names]
    return len(run())
"#;
    let module = settled(source)?;
    for (name, copied, loops) in [("names", 0, 2), ("kept", 1, 1)] {
        let body = body(&module, name)?;
        assert_eq!(copies(body), copied, "{name}: {}", body.render_snapshot());
        assert_eq!(walked(body).len(), loops, "{name}: {}", body.render_snapshot());
        assert_eq!(key_lists(body), 0, "{name}: {}", body.render_snapshot());
    }
    Ok(())
}

/// How many lists of dictionary keys a body builds.
fn key_lists(body: &bir::Body) -> usize {
    let mut lists = 0;
    shared_reads::walk(&body.block.stmts, &mut |statement| {
        lists += usize::from(matches!(
            &statement.kind,
            bir::StatementKind::Call { callee: bir::Callee::Method(target), .. }
                if target.builtin_dict() == Some(DictMethodId::Keys)
        ));
    });
    lists
}

/// A dictionary entry read borrows its key, whether it is an input, a loop item or a field of one. A store keeps its
/// key, so it copies the lent one.
#[test]
fn a_dictionary_entry_read_observes_its_key() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
@derive(Eq, Hash)
model Key:
    pub name: str

def input(table: dict[Key, int], key: Key) -> int:
    return table[key]

def field(table: dict[str, int], key: Key) -> int:
    return table[key.name]

def text(table: dict[str, int], key: str) -> int:
    return len(key) + table[key]

def items(table: dict[Key, int], keys: list[Key]) -> int:
    mut found = 0
    for key in keys:
        found += len(key.name) + table[key]
    return found

def generic[K with (Eq, Hash)](table: dict[K, int], key: K) -> int:
    return table[key]

def stored(mut table: dict[Key, int], key: Key) -> int:
    table[key] = 1
    return 0
"#;
    let module = settled(source)?;
    for name in ["input", "field", "text", "items", "generic"] {
        assert_eq!(
            body(&module, name)?.params[1].input_access,
            IncanInputAccess::InferredShared,
            "{name}"
        );
    }
    let items = body(&module, "items")?;
    assert!(
        items
            .locals
            .iter()
            .any(|local| local.name.as_deref() == Some("key") && local.inferred_loan),
        "{}",
        items.render_snapshot()
    );
    let stored = body(&module, "stored")?;
    let kept = stored.block.stmts.iter().find_map(|statement| match &statement.kind {
        bir::StatementKind::Assign { place, .. } => match place.projection.as_slice() {
            [bir::PlaceElem::Index(key)] => Some(key.as_ref()),
            _ => None,
        },
        _ => None,
    });
    assert!(
        matches!(kept, Some(bir::Operand::Place(read)) if read.fact == bir::OwnershipFact::Clone),
        "{}",
        stored.render_snapshot()
    );
    Ok(())
}

/// Bodies whose closure ends with its frame, and the controls whose closure leaves it or outlives a change.
const CAPTURE_SOURCE: &str = r#"
model Held:
    pub name: str

model Handler:
    pub run: Callable[() -> int]

def reads(held: Held) -> int:
    return len(held.name)

def applied(run: Callable[(int) -> int]) -> int:
    return run(1)

def item(values: list[Held]) -> int:
    mut found = 0
    for value in values:
        run = () => reads(value) + len(value.name)
        found += run() + run()
    return found

def payload(slot: Option[Held]) -> int:
    match slot:
        Some(value) =>
            run = () => reads(value)
            return run()
        None => return 0

def input(value: Held) -> int:
    run: Callable[(int) -> int] = (step) => reads(value) + step
    first = run(2)
    return first + applied(run)

def owned() -> int:
    value = Held(name="ab")
    run = () => reads(value)
    first = reads(value)
    return first + run()

def kept_list() -> int:
    names = ["ab"]
    size = () => len(names) + len(names[0])
    first = len(names)
    return first + size()

def kept_text() -> int:
    word = "ab"
    size = () => len(word)
    return size() + len(word)

def rebuilt() -> int:
    mut value = Held(name="ab")
    value = Held(name="abc")
    run = () => reads(value)
    return run() + reads(value)

def changed() -> int:
    mut names = ["a"]
    run = () => len(names)
    names.append("b")
    return run() * 10 + len(names)

def replaced(mut value: Held, other: Held) -> int:
    run = () => reads(value)
    value = other
    return run() * 10 + reads(value)

def renamed() -> int:
    mut value = Held(name="ab")
    run = () => reads(value)
    value.name = "abc"
    return run() * 10 + reads(value)

def handed_over() -> int:
    value = Held(name="ab")
    run = () => reads(value)
    kept = [value]
    return run() * 10 + len(kept)

def returned(value: Held) -> Callable[() -> int]:
    return () => reads(value)

def bound_then_returned(value: Held) -> Callable[() -> int]:
    run = () => reads(value)
    return run

def listed(value: Held) -> list[Callable[() -> int]]:
    return [() => reads(value)]

def fielded(value: Held) -> Handler:
    return Handler(run=() => reads(value))
"#;

/// A text that a lent tuple holds is read in place, at any depth and also when the tuple is a loop item.
#[test]
fn a_text_of_a_lent_tuple_is_lent() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
def nested(pair: tuple[tuple[str, int], str], other: str) -> bool:
    return len(pair[0][0]) == len(pair[1]) and pair[1] == other

def looped(pairs: list[tuple[str, int]]) -> int:
    mut total = 0
    for pair in pairs:
        total += len(pair[0]) + pair[1]
    return total
"#;
    let module = settled(source)?;
    for name in ["nested", "looped"] {
        let body = body(&module, name)?;
        assert_eq!(copies(body), 0, "{}", body.render_snapshot());
    }
    Ok(())
}

/// Whether each dictionary lookup of a body, in order, answers with a loan of the value it finds.
fn lent_lookups(body: &bir::Body) -> Vec<bool> {
    let mut lent = Vec::new();
    shared_reads::walk(&body.block.stmts, &mut |statement| {
        if let bir::StatementKind::Call {
            destination: Some(place),
            callee: bir::Callee::Method(target),
            ..
        } = &statement.kind
            && target.builtin_operation() == Some(BuiltinMethodId::Dict(DictMethodId::Get))
            && let Some(answer) = place.local_id().and_then(|local| body.locals.get(local.index()))
        {
            let value = answer.ty.collection_arguments(CollectionTypeId::Option);
            lent.push(matches!(value, Some([super::IncanType::Ref(_)])));
        }
    });
    lent
}

/// A lookup lends the value it finds while the dictionary stays as it is, whether the answer is named, matched, asked
/// or opened. One whose value leaves the frame, or whose dictionary changes first, answers with a value of its own.
#[test]
fn a_dictionary_lookup_lends_what_the_frame_only_reads() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
def named(table: dict[str, str], key: str) -> int:
    found = table.get(key)
    again = found
    match again:
        Some(value) => return len(value)
        None => return 0

def asked(table: dict[str, str], key: str) -> bool:
    return table.get(key).is_some()

def opened(table: dict[str, str], key: str, other: str) -> int:
    return len(table.get(key).unwrap()) + len(table.get(other).unwrap_or(other))

def ensured(mut table: dict[str, list[int]], key: str) -> int:
    match table.get(key):
        Some(items) => return len(items)
        None =>
            table[key] = [1]
            return 0

def kept(table: dict[str, str], key: str) -> str:
    match table.get(key):
        Some(value) => return value
        None => return key

def answered(table: dict[str, str], key: str) -> Option[str]:
    return table.get(key)

def cleared(mut table: dict[str, str], key: str) -> int:
    match table.get(key):
        Some(value) =>
            table.clear()
            return len(value)
        None => return 0

def changed(mut table: dict[str, str], key: str) -> int:
    found = table.get(key)
    table.clear()
    match found:
        Some(value) => return len(value)
        None => return 0

def number(table: dict[str, int], key: str) -> int:
    return table.get(key).unwrap_or(0)
"#;
    let module = settled(source)?;
    let expected: [(&str, &[bool]); 9] = [
        ("named", &[true]),
        ("asked", &[true]),
        ("opened", &[true, true]),
        ("ensured", &[true]),
        ("kept", &[false]),
        ("answered", &[false]),
        ("cleared", &[false]),
        ("changed", &[false]),
        ("number", &[false]),
    ];
    for (name, lent) in expected {
        let body = body(&module, name)?;
        assert_eq!(lent_lookups(body), lent, "{name}: {}", body.render_snapshot());
    }
    Ok(())
}

/// A closure its frame only calls borrows the item, payload, input or local it reads, for as long as it lives: the
/// frame drops an owned local only after the closure's last call.
#[test]
fn a_closure_that_ends_with_its_frame_borrows_its_captures() -> Result<(), Box<dyn std::error::Error>> {
    let module = settled(CAPTURE_SOURCE)?;
    for name in ["item", "payload", "input", "owned", "kept_list", "kept_text", "rebuilt"] {
        let body = body(&module, name)?;
        assert_eq!(
            captures(body),
            vec![bir::OwnershipFact::Borrow],
            "{name}: {}",
            body.render_snapshot()
        );
        assert_eq!(copies(body), 0, "{name}: {}", body.render_snapshot());
    }
    let owned = body(&module, "owned")?;
    let statements = &owned.block.stmts;
    let source = owned
        .locals
        .iter()
        .position(|local| local.name.as_deref() == Some("value"))
        .ok_or("missing captured local")?;
    let dropped = statements
        .iter()
        .position(|statement| matches!(statement.kind, bir::StatementKind::Drop { local } if local.index() == source));
    let called = statements.iter().rposition(|statement| {
        matches!(
            statement.kind,
            bir::StatementKind::Call {
                callee: bir::Callee::Function(bir::CallableTarget::Local(_)),
                ..
            }
        )
    });
    assert!(dropped > called && called.is_some(), "{}", owned.render_snapshot());
    Ok(())
}

/// Generic callers that keep the value they call their callback with, and closures that read, ignore or keep it.
const CALLBACK_SOURCE: &str = r#"
model Held:
    pub name: str

def seen[T](value: T, run: Callable[(T) -> int]) -> T:
    run(value)
    return value

def doubled[T](value: T, run: Callable[(T) -> T]) -> list[T]:
    first = run(value)
    return [first, run(value)]

def read_text() -> str:
    return seen("a", (item) => len(item))

def read_model(held: Held) -> Held:
    return seen(held, (item) => len(item.name))

def read_pair(pair: tuple[str, int]) -> tuple[str, int]:
    return seen(pair, (item) => len(item[0]) + item[1])

def ignored() -> str:
    return seen("a", (_item) => 1)

def kept_text() -> list[str]:
    return doubled("a", (item) => item)

def kept_model(held: Held) -> list[Held]:
    return doubled(held, (item) => item)
"#;

/// A callback that a generic caller lends its value to reads that value in place. One that keeps its input takes it by
/// value, and its callable type still names the loan, so native lowering makes the one copy it needs.
#[test]
fn a_closure_reads_the_value_its_caller_lends() -> Result<(), Box<dyn std::error::Error>> {
    let module = settled(CALLBACK_SOURCE)?;
    let (lent, owned) = (IncanInputAccess::InferredShared, IncanInputAccess::Inferred);
    for (name, input) in [
        ("read_text", lent),
        ("read_model", lent),
        ("read_pair", lent),
        ("ignored", lent),
        ("kept_text", owned),
        ("kept_model", owned),
    ] {
        let body = body(&module, name)?;
        let mut inputs = Vec::new();
        shared_reads::walk(&body.block.stmts, &mut |statement| {
            if let bir::StatementKind::Assign {
                place,
                rvalue: bir::Rvalue::Closure { params, .. },
            } = &statement.kind
                && let Some(local) = place.local_id()
                && let super::IncanType::Function { params: slots, .. } = &body.locals[local.index()].ty
            {
                inputs.extend(
                    params
                        .iter()
                        .zip(slots)
                        .map(|(own, slot)| (own.input_access, slot.input_access)),
                );
            }
        });
        assert_eq!(inputs, vec![(input, lent)], "{name}: {}", body.render_snapshot());
    }
    Ok(())
}

/// A closure that is returned, or stored in a list or a field, outlives its frame and owns what it captures: the
/// capture moves in when nothing else reads the value.
#[test]
fn a_closure_that_leaves_its_frame_owns_its_captures() -> Result<(), Box<dyn std::error::Error>> {
    let module = settled(CAPTURE_SOURCE)?;
    for name in ["returned", "bound_then_returned", "listed", "fielded"] {
        let body = body(&module, name)?;
        assert_eq!(
            captures(body),
            vec![bir::OwnershipFact::Move],
            "{name}: {}",
            body.render_snapshot()
        );
        assert_eq!(body.params[0].input_access, IncanInputAccess::Inferred, "{name}");
    }
    Ok(())
}

/// A local that is changed or handed over while its closure can still run is never lent to that closure, so the closure
/// keeps the value it was built with.
#[test]
fn a_capture_of_a_value_that_changes_is_not_a_loan() -> Result<(), Box<dyn std::error::Error>> {
    let module = settled(CAPTURE_SOURCE)?;
    for name in ["changed", "replaced", "renamed", "handed_over"] {
        let body = body(&module, name)?;
        assert_eq!(
            captures(body),
            vec![bir::OwnershipFact::Clone],
            "{name}: {}",
            body.render_snapshot()
        );
    }
    Ok(())
}

/// Every local is dropped straight after the call that borrows it last, also behind a branch whose own drops moved up
/// from its end. The function that a later call takes by name stays a plain forwarding call.
#[test]
fn a_local_is_dropped_right_after_the_call_that_borrows_it_last() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
model Held:
    pub name: str

def built() -> Held:
    return Held(name="a")

def reads(held: Held) -> int:
    return len(held.name)

def checked(held: Held) -> Result[int, str]:
    return Ok(len(held.name))

def widened(why: str) -> list[str]:
    return [why]

def run(early: bool) -> Result[int, list[str]]:
    if early:
        first = built()
        one = reads(first)
        second = built()
        two = reads(second)
        third = built()
        return Ok(one + two + reads(third))
    last = built()
    found = checked(last).map_err(widened)?
    return Ok(found)
"#;
    let module = settled(source)?;
    let run = body(&module, "run")?;
    let mut lent = 0;
    let mut misplaced = 0;
    let mut check = |statements: &[bir::Statement]| {
        for (index, statement) in statements.iter().enumerate() {
            let bir::StatementKind::Call { callee, args, .. } = &statement.kind else {
                continue;
            };
            if !matches!(callee, bir::Callee::Function(bir::CallableTarget::Named(target)) if target.builtin.is_none())
            {
                continue;
            }
            let [bir::ArgumentElement::One(bir::Operand::Place(read))] = args.as_slice() else {
                continue;
            };
            lent += 1;
            misplaced += usize::from(!matches!(
                statements.get(index + 1).map(|next| &next.kind),
                Some(bir::StatementKind::Drop { local }) if Some(*local) == read.place.local_id()
            ));
        }
    };
    check(&run.block.stmts);
    let mut forwarded = Vec::new();
    shared_reads::walk(&run.block.stmts, &mut |statement| match &statement.kind {
        bir::StatementKind::If { then_block, .. } => check(&then_block.stmts),
        bir::StatementKind::Assign {
            rvalue: bir::Rvalue::Closure { body, .. },
            ..
        } => forwarded.push(body.stmts.len()),
        _ => {}
    });
    assert_eq!((lent, misplaced), (4, 0), "{}", run.render_snapshot());
    assert_eq!(forwarded, [1], "{}", run.render_snapshot());
    Ok(())
}

/// A published callable takes the text it hands to a callee that keeps it, however many calls lie between, exactly as
/// its private twin does. Lending it would only move the caller's free transfer into a copy in the callee. A text that
/// reaches readers alone stays lent.
#[test]
fn a_published_input_that_reaches_a_keeper_is_taken_by_value() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
pub model Failure:
    pub detail: str

pub def kept(detail: str) -> Failure:
    return Failure(detail=detail)

pub def handed(detail: str) -> Failure:
    return kept(detail)

pub def sometimes(detail: str, tag: int) -> Failure:
    if tag > 0:
        return kept(detail)
    return Failure(detail="")

pub def listed(detail: str) -> list[Failure]:
    return [kept(detail)]

pub def chained(detail: str) -> list[Failure]:
    return listed(detail)

pub def used_before(detail: str) -> int:
    return len(handed(detail).detail) + len(chained(detail))

def private(detail: str) -> list[Failure]:
    return listed(detail)

pub def reads(detail: str) -> int:
    return len(detail)

pub def forwards(detail: str) -> int:
    return reads(detail)

pub def reads_twice(detail: str) -> int:
    return forwards(detail) + reads(detail)
"#;
    let module = settled(source)?;
    for name in [
        "kept",
        "handed",
        "sometimes",
        "listed",
        "chained",
        "used_before",
        "private",
        "reads",
        "forwards",
        "reads_twice",
    ] {
        let frame = body(&module, name)?;
        let lent = matches!(name, "reads" | "forwards" | "reads_twice");
        let access = frame.params.first().map(|parameter| parameter.input_access);
        assert_eq!(
            access,
            Some(if lent {
                IncanInputAccess::InferredShared
            } else {
                IncanInputAccess::Inferred
            }),
            "{}",
            frame.render_snapshot()
        );
    }
    Ok(())
}

/// A loop reads what a match takes out of its item in place, also when a second match takes that apart. The item is
/// then lent, so no element is copied to give its payload away. One arm that keeps its payload keeps the owned item.
#[test]
fn a_match_on_a_loop_item_lends_what_its_arms_only_read() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
model Slot:
    name: str

enum Shape:
    Named(Slot)
    Many(list[str])
    Empty

def reads(slot: Slot) -> int:
    return len(slot.name)

def direct(slots: list[Option[Slot]]) -> int:
    mut total = 0
    for slot in slots:
        match slot:
            Some(value) => total += len(value.name)
            None => total += 1
    return total

def called(slots: list[Option[Slot]]) -> int:
    mut total = 0
    for slot in slots:
        if let Some(value) = slot:
            total += reads(value)
    return total

def formatted(slots: list[Option[list[int]]]) -> int:
    mut total = 0
    for slot in slots:
        match slot:
            Some(value) => total += len(f"{value}")
            None => pass
    return total

def closed(slots: list[Option[Slot]]) -> int:
    mut total = 0
    for slot in slots:
        match slot:
            Some(value) =>
                run = () => len(value.name)
                total += run() + run()
            None => pass
    return total

def shapes(all: list[Shape]) -> int:
    mut total = 0
    for shape in all:
        match shape:
            Shape.Named(slot) => total += len(slot.name)
            Shape.Many(names) => total += len(names)
            Shape.Empty => pass
    return total

def entries(table: dict[str, Option[Slot]]) -> int:
    mut total = 0
    for value in table.values():
        match value:
            Some(slot) => total += len(slot.name)
            None => pass
    return total

def nested(slots: list[Result[Option[Slot], str]]) -> int:
    mut total = 0
    for slot in slots:
        match slot:
            Ok(found) =>
                match found:
                    Some(value) => total += len(value.name)
                    None => pass
            Err(why) => total += len(why)
    return total

def keeps(slots: list[Option[Slot]]) -> list[Slot]:
    mut kept: list[Slot] = []
    for slot in slots:
        match slot:
            Some(value) => kept.append(value)
            None => pass
    return kept

def keeps_one(all: list[Shape]) -> list[str]:
    mut kept: list[str] = []
    for shape in all:
        match shape:
            Shape.Named(slot) => kept.append(str(len(slot.name)))
            Shape.Many(names) => kept.extend(names)
            Shape.Empty => pass
    return kept

def keeps_nested(slots: list[Option[Option[Slot]]]) -> list[Slot]:
    mut kept: list[Slot] = []
    for slot in slots:
        match slot:
            Some(found) =>
                match found:
                    Some(value) => kept.append(value)
                    None => pass
            None => pass
    return kept
"#;
    assert_copies(
        source,
        &[
            ("direct", 0),
            ("called", 0),
            ("formatted", 0),
            ("closed", 0),
            ("shapes", 0),
            ("entries", 0),
            ("nested", 0),
            // The item is this loop's own copy, and its payload moves on.
            ("keeps", 1),
            ("keeps_nested", 1),
        ],
    )
}

/// A frame that owns the value it matches still takes the payload out of it: lending it would copy nothing less and
/// keep the whole value until the frame ends.
#[test]
fn a_match_on_an_owned_value_still_takes_its_payload() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
model Slot:
    name: str

def built() -> Option[Slot]:
    return Some(Slot(name="a"))

def run() -> int:
    slot = built()
    match slot:
        Some(value) => return len(value.name)
        None => return 0
"#;
    let module = settled(source)?;
    let run = body(&module, "run")?;
    let mut facts = Vec::new();
    shared_reads::walk(&run.block.stmts, &mut |statement| {
        if let bir::StatementKind::Assign {
            rvalue: bir::Rvalue::Match { arms, .. },
            ..
        } = &statement.kind
        {
            for arm in arms {
                crate::body_ir::match_::visit_pattern_bindings(&arm.pattern, &mut |binding| facts.push(binding.fact));
            }
        }
    });
    assert_eq!(facts, [bir::OwnershipFact::Move], "{}", run.render_snapshot());
    Ok(())
}

/// A callable value reads an argument in place where its type writes that input as `Borrowed`, so an item or a payload
/// handed to it is lent as one that a named reader takes is. A callable whose result names a reference can keep it.
#[test]
fn a_borrowed_input_of_a_callable_value_only_reads() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
def items[T](values: list[T], change: Callable[(Borrowed[T]) -> None]) -> None:
    for item in values:
        change(item)

def payload[T](slot: Option[T], change: Callable[(int, Borrowed[T]) -> int]) -> int:
    match slot:
        Some(value) => return change(1, value)
        None => return 0

def texts(values: list[str], change: Callable[(Borrowed[str]) -> int]) -> int:
    mut found = 0
    for item in values:
        found += change(item)
    return found

def taken[T](values: list[T], keep: Callable[(T) -> None]) -> None:
    for item in values:
        keep(item)
"#;
    let module = settled(source)?;
    for (name, binding, lent) in [
        ("items", "item", true),
        ("payload", "value", true),
        ("texts", "item", true),
        ("taken", "item", false),
    ] {
        let body = body(&module, name)?;
        let shown = body.render_snapshot();
        let local = body.locals.iter().find(|local| local.name.as_deref() == Some(binding));
        assert_eq!(local.map(|local| local.inferred_loan), Some(lent), "{name}: {shown}");
        if lent {
            assert_eq!(copies(body), 0, "{name}: {shown}");
        }
    }
    Ok(())
}
