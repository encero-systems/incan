//! A program copies no value it only reads (RFC 164), counted in the native plan of each frame.
//!
//! A frame can own a value that it was lent only through a call: rustc refuses to move a value out of a loan. The calls
//! that answer with an owned value are therefore every copy a frame can make, whichever function makes it, next to the
//! values the body itself asks for, such as an interpolated text. The rendering of one value for such a text, or for a
//! missing key's message, is no copy of the value.

use incan_mir_plan_native::{CalleeKind, Plan, PlanType, TerminatorKind, tuple_element_type};
use incan_semantics_core::IncanInputAccess;

use super::program_tests::verify_checked_program;

#[path = "active_plan_checked_storage_reads_tests.rs"]
mod storage_reads;

/// Each way to look a loop item up, in a closed frame and in a frame instantiated for a text and a tuple.
const LOOKUPS: &str = r#"
@derive(Eq, Hash)
model Key:
    pub name: str

def closed(keys: list[str], table: dict[str, int], held: set[str], listed: list[str]) -> int:
    mut found = 0
    for key in keys:
        if key in table and key in held and key in listed:
            found += listed.count(key) + table.get(key).unwrap_or(0) + table[key]
    return found

def generic[K with (Eq, Hash, Clone)](keys: list[K], table: dict[K, int], held: set[K], listed: list[K]) -> int:
    mut found = 0
    for key in keys:
        if key in table and key in held and key in listed:
            found += listed.count(key) + table.get(key).unwrap_or(0) + table[key]
    return found

def fields(keys: list[Key], table: dict[str, int], models: dict[Key, Key]) -> int:
    mut found = 0
    for key in keys:
        if key.name in table and key in models:
            found += table[key.name] + len(models[key].name)
    return found

def kept(keys: list[str]) -> list[str]:
    mut found: list[str] = []
    for key in keys:
        found.append(key)
    return found

def main() -> int:
    assert closed(["a"], {"a": 1}, {"a"}, ["a"]) == 3
    assert generic(["a"], {"a": 1}, {"a"}, ["a"]) == 3
    assert generic([(1, "a")], {(1, "a"): 1}, {(1, "a")}, [(1, "a")]) == 3
    assert fields([Key(name="a")], {"a": 1}, {Key(name="a"): Key(name="b")}) == 2
    assert len(kept(["a"])) == 1
    return 0
"#;

/// Each loop over a set or a dictionary, with a control that keeps an item.
const HASHED_LOOPS: &str = r#"
model Held:
    pub name: str

def seen[K](value: K) -> int:
    return 1

def closed(table: dict[str, Held], names: set[str]) -> int:
    mut found = 0
    for name in names:
        found += len(name)
    for key in table:
        found += len(key) + len(table[key].name)
    for key in table.keys():
        found += len(key)
    for value in table.values():
        found += len(value.name)
    return found

def generic[K with (Eq, Hash), V](table: dict[K, V], items: set[K]) -> int:
    mut found = 0
    for item in items:
        found += seen(item)
    for key in table:
        found += seen(key)
    for value in table.values():
        found += seen(value)
    return found

def kept(names: set[str]) -> list[str]:
    mut found: list[str] = []
    for name in names:
        found.append(name)
    return found

def main() -> int:
    assert closed({"a": Held(name="bb")}, {"ccc"}) == 9
    assert generic({"a": Held(name="b")}, {"a", "b"}) == 4
    assert generic({(1, "a"): ["b"]}, {(1, "a")}) == 3
    assert kept({"a"}) == ["a"]
    return 0
"#;

/// Names for a borrowed set or dictionary: one no loop polls, one a loop walks, and both in the same frame.
const NAMED_COLLECTIONS: &str = r#"
def held(items: Borrowed[Set[str]], name: str) -> int:
    view: Borrowed[Set[str]] = items
    if name in view:
        return 1
    return 0

def entries(table: Borrowed[Dict[str, int]], name: str) -> int:
    view: Borrowed[Dict[str, int]] = table
    return view[name]

def generic[K with (Eq, Hash, Clone)](items: Borrowed[Set[K]], table: Borrowed[Dict[K, int]], key: K) -> int:
    view: Borrowed[Set[K]] = items
    other: Borrowed[Dict[K, int]] = table
    if key in view:
        return other[key]
    return 0

def widths(items: Borrowed[Set[str]], table: Borrowed[Dict[str, int]]) -> int:
    view: Borrowed[Set[str]] = items
    other: Borrowed[Dict[str, int]] = table
    mut total = 0
    total += other["a"]
    for item in view:
        total += len(item)
    for key in table:
        total += len(key)
    return total

def main() -> int:
    items = {"a", "bb"}
    table = {"a": 1}
    assert held(items, "bb") == 1
    assert entries(table, "a") == 1
    assert generic(items, table, "a") == 1
    assert widths(items, table) == 5
    return 0
"#;

/// Option and Result methods on an item, a payload, an input and a field, with a control that keeps the answer.
const CARRIER_METHODS: &str = r#"
model Held:
    pub name: str

model Holder:
    pub slot: Option[Held]

def seen[T](value: T) -> int:
    return 1

def reads(held: Held) -> int:
    return len(held.name)

def items(slots: list[Option[str]], other: str) -> int:
    mut found = 0
    for slot in slots:
        if slot.is_some():
            found += len(slot.unwrap())
        found += len(slot.unwrap_or(other))
    return found

def mapped(outcomes: list[Result[int, Held]]) -> int:
    mut found = 0
    for outcome in outcomes:
        if outcome.map_err((held) => reads(held)).is_err():
            found += 1
    return found

def generic[T](slots: list[Option[T]], other: T) -> int:
    mut found = 0
    for slot in slots:
        found += seen(slot.unwrap_or(other))
    return found

def answers(slots: list[Option[list[str]]], other: list[str]) -> int:
    mut found = 0
    for slot in slots:
        for name in slot.unwrap_or(other):
            found += len(name)
        found += len(slot.unwrap_or(other)) + len(slot.unwrap_or(other)[0])
    return found

def deferred(slot: Option[str], other: str) -> int:
    run = () => len(slot.unwrap_or(other))
    return run() + run()

def places(whole: Option[Held], nested: Option[Option[str]], holder: Holder, other: str) -> int:
    match nested:
        Some(inner) => return reads(whole.unwrap()) + reads(holder.slot.unwrap()) + len(inner.unwrap_or(other))
        None => return 0

def kept(slots: list[Option[str]], other: str) -> list[str]:
    mut found: list[str] = []
    for slot in slots:
        found.append(slot.unwrap_or(other))
    return found

def owned_items(text: str) -> list[str]:
    mut found: list[str] = []
    for word in text.split(" "):
        found.append(word)
    return found

def shared_items(words: list[str]) -> list[str]:
    mut found: list[str] = []
    for word in words:
        found.append(word)
    return found

def main() -> int:
    assert items([Some("a"), None], "bb") == 4
    assert mapped([Err(Held(name="a")), Ok(1)]) == 1
    assert generic([Some("a"), None], "b") == 2
    assert generic([Some(["a"]), None], ["b"]) == 2
    assert answers([Some(["a"]), None], ["bb", "c"]) == 1 + 1 + 1 + 3 + 2 + 2
    assert deferred(None, "bb") == 4
    held = Some(Held(name="a"))
    assert places(held, Some(None), Holder(slot=held), "bb") == 4
    assert kept([Some("a"), None], "b") == ["a", "b"]
    assert owned_items("a bb") == ["a", "bb"]
    words = ["a", "bb"]
    assert shared_items(words) == words
    return 0
"#;

/// Values that are no text, formatted from an item and a payload.
const FORMATS: &str = r#"
model Held:
    pub name: str

    def __str__(self) -> str:
        return "held"

def lists(values: list[list[str]]) -> int:
    mut found = 0
    for value in values:
        found += len(f"{value}")
    return found

def tuples(values: list[tuple[int, str]]) -> int:
    mut found = 0
    for value in values:
        found += len(f"{value}")
    return found

def options(values: list[Option[str]]) -> int:
    mut found = 0
    for value in values:
        found += len(f"{value:?}")
    return found

def models(values: list[Held]) -> int:
    mut found = 0
    for value in values:
        found += len(f"{value}")
    return found

def payload(slot: Option[Held]) -> int:
    match slot:
        Some(held) => return len(f"{held}")
        None => return 0

def main() -> int:
    assert lists([["a"]]) == 5
    assert tuples([(1, "a")]) == 8
    assert options([Some("a")]) == 9
    assert models([Held(name="a")]) == 4
    assert payload(Some(Held(name="a"))) == 4
    return 0
"#;

/// Closures that end with their frame and only read an item, a payload, an input or the frame's own value. That value
/// is the one owned answer here: the frame asks for it.
const CAPTURES: &str = r#"
model Held:
    pub name: str

def seen[K](value: K) -> int:
    return 1

def reads(held: Held) -> int:
    return len(held.name)

def applied(run: Callable[(int) -> int]) -> int:
    return run(1)

def items(values: list[Held], names: list[str]) -> int:
    mut found = 0
    for value in values:
        run = () => reads(value)
        found += run() + applied((step) => reads(value) + step)
    for name in names:
        size = () => len(name)
        found += size()
    return found

def generic[T](values: list[T]) -> int:
    mut found = 0
    for value in values:
        run = () => seen(value)
        found += run()
    return found

def inputs(names: list[str], table: dict[str, Held], held: set[str], name: str, data: bytes) -> int:
    run = () => len(names) + len(names[0]) + len(table[name].name) + len(held) + len(name) + len(data)
    return run() + applied((step) => len(names) + len(table) + len(name) + step)

def built() -> list[str]:
    return ["a"]

def owned() -> int:
    kept = built()
    run = () => len(kept)
    first = len(kept)
    return first * 10 + run()

def places(value: Held, slot: Option[Held]) -> int:
    run = () => reads(value)
    match slot:
        Some(held) =>
            inner = () => reads(held)
            return run() + inner() + run()
        None => return 0

def main() -> int:
    assert items([Held(name="a")], ["bb"]) == 5
    assert generic([Held(name="a")]) == 1
    assert generic(["a"]) == 1
    assert inputs(["a"], {"b": Held(name="cc")}, {"d"}, "b", b"ee") == 8 + 4
    assert owned() == 11
    assert places(Held(name="a"), Some(Held(name="bb"))) == 4
    return 0
"#;

/// Callbacks that a generic caller calls with a value it still needs, with controls that keep that value.
const LENT_CALLBACKS: &str = r#"
model Held:
    pub name: str

def seen[T](value: T, run: Callable[(T) -> None]) -> T:
    run(value)
    return value

def measured[T](value: T, run: Callable[(T) -> int]) -> int:
    first = run(value)
    return first + run(value)

def doubled[T](value: T, run: Callable[(T) -> T]) -> list[T]:
    first = run(value)
    return [first, run(value)]

def noted(size: int) -> None:
    assert size == 2

def filled(slot: Option[str]) -> int:
    if slot.is_some():
        return 1
    return 0

def reads(name: str, held: Held, pair: tuple[str, int], slot: Option[str]) -> int:
    texts = measured(name, (item) => len(item)) + measured(name, (_item) => 1)
    models = measured(held, (item) => len(item.name)) + measured(pair, (item) => item[1])
    return texts + models + measured(slot, (item) => filled(item))

def kept(name: str) -> list[str]:
    return doubled(name, (item) => item)

def kept_model(held: Held) -> list[Held]:
    return doubled(held, (item) => item)

def main() -> int:
    assert reads("abc", Held(name="ab"), ("a", 1), Some("abcd")) == 6 + 2 + 4 + 2 + 2
    assert kept("ab") == ["ab", "ab"]
    assert kept_model(Held(name="ab"))[1].name == "ab"
    assert seen("ab", (item) => noted(len(item))) == "ab"
    return 0
"#;

/// Comprehensions in closures, over each collection and over a callback's input, with a control that keeps its items.
const CLOSURE_LOOPS: &str = r#"
model Held:
    pub name: str

def applied(names: list[str], run: Callable[(list[str]) -> list[int]]) -> int:
    return sum(run(names))

def reads(names: set[str], table: dict[str, int], order: list[str], models: list[Held]) -> int:
    walked = () => [len(name) for name in names]
    keyed = () => [len(key) + table[key] for key in table]
    viewed = () => [len(key) for key in table.keys()]
    listed = () => [len(name) for name in order]
    named = () => [len(held.name) for held in models if len(held.name) > 1]
    return sum(walked()) + sum(keyed()) + sum(viewed()) + sum(listed()) + sum(named())

def handed(names: list[str]) -> int:
    return applied(names, (given) => [len(name) for name in given])

def kept(names: list[str]) -> list[str]:
    run = () => [name for name in names]
    return run()

def main() -> int:
    assert reads({"a", "bb"}, {"ccc": 1}, ["d"], [Held(name="ee"), Held(name="f")]) == 3 + 4 + 3 + 1 + 2
    assert handed(["d"]) == 1
    assert kept(["a", "b"]) == ["a", "b"]
    return 0
"#;

/// Loops that match on their item and only read what it holds, with controls that keep a payload.
const MATCHED_ITEMS: &str = r#"
model Held:
    pub name: str

    def __str__(self) -> str:
        return "held"

enum Shape:
    One(Held)
    Many(list[str])
    Empty

def reads(held: Held) -> int:
    return len(held.name)

def seen[K](value: K) -> int:
    return 1

def options(slots: list[Option[Held]]) -> int:
    mut found = 0
    for slot in slots:
        if let Some(held) = slot:
            run = () => reads(held)
            found += reads(held) + run() + len(f"{held}")
    return found

def shapes(all: list[Shape]) -> int:
    mut found = 0
    for shape in all:
        match shape:
            Shape.One(held) => found += len(held.name)
            Shape.Many(names) => found += len(names)
            Shape.Empty => pass
    return found

def nested(slots: list[Result[Option[Held], str]], table: dict[str, Option[Held]]) -> int:
    mut found = 0
    for slot in slots:
        match slot:
            Ok(value) =>
                match value:
                    Some(held) => found += reads(held)
                    None => pass
            Err(why) => found += len(why)
    for value in table.values():
        match value:
            Some(held) => found += reads(held)
            None => pass
    return found

def generic[T](slots: list[Option[T]]) -> int:
    mut found = 0
    for slot in slots:
        match slot:
            Some(value) => found += seen(value)
            None => pass
    return found

def kept(slots: list[Option[Held]]) -> list[Held]:
    mut found: list[Held] = []
    for slot in slots:
        match slot:
            Some(held) => found.append(held)
            None => pass
    return found

def main() -> int:
    slots = [Some(Held(name="a")), None, Some(Held(name="bb"))]
    assert options(slots) == 3 + 3 + 8
    assert shapes([Shape.One(Held(name="a")), Shape.Many(["b", "c"]), Shape.Empty]) == 3
    assert nested([Ok(Some(Held(name="a"))), Ok(None), Err("why")], {"k": Some(Held(name="bb")), "n": None}) == 6
    assert generic(slots) == 2
    assert generic([Some("a"), None]) == 1
    assert len(kept(slots)) == 2
    assert len(slots) == 3
    return 0
"#;

/// Generic frames that hand the payload of an input to a callback for the last time, called with a text and with a
/// model, and the Result methods that do the same. `observed` still needs its payload after the callback has seen it.
const HANDED_PAYLOADS: &str = r#"
@derive(Clone)
model Held:
    pub name: str

def named(held: Held) -> int:
    return len(held.name)

def shown(text: str) -> None:
    println(text)

def shown_name(held: Held) -> None:
    println(held.name)

def mapped_error[E](result: Result[int, E], f: Callable[(E) -> int]) -> Result[int, int]:
    match result:
        Ok(value) => return Ok(value)
        Err(error) => return Err(f(error))

def mapped[T](result: Result[T, int], f: Callable[(T) -> int]) -> Result[int, int]:
    match result:
        Ok(value) => return Ok(f(value))
        Err(error) => return Err(error)

def chained[T](result: Result[T, int], f: Callable[(T) -> Result[int, int]]) -> Result[int, int]:
    match result:
        Ok(value) => return f(value)
        Err(error) => return Err(error)

def recovered[E](result: Result[int, E], f: Callable[(E) -> int]) -> int:
    match result:
        Ok(value) => return value
        Err(error) => return f(error)

def observed[E](result: Result[int, E], f: Callable[(E) -> None]) -> Result[int, E]:
    match result:
        Ok(value) => return Ok(value)
        Err(error) =>
            f(error)
            return Err(error)

def filled[T](slot: Option[T], f: Callable[(T) -> int]) -> Option[int]:
    match slot:
        Some(value) => return Some(f(value))
        None => return None

def through_methods[E](result: Result[int, E], f: Callable[(E) -> int]) -> Result[int, int]:
    return result.map_err(f)

def handed_on(result: Result[int, Held]) -> Result[int, Held]:
    return result.map((value) => value + 1)

def main() -> int:
    held = Held(name="abc")
    assert recovered(mapped_error(Err("ab"), (text) => len(text)), (length) => length) == 2
    assert recovered(mapped_error(Err(held.clone()), named), (length) => length) == 3
    assert mapped(Ok("ab"), (text) => len(text)) == Ok(2)
    assert mapped(Ok(held.clone()), named) == Ok(3)
    assert chained(Ok("ab"), (text) => Ok(len(text))) == Ok(2)
    assert chained(Ok(held.clone()), (value) => Ok(named(value))) == Ok(3)
    assert recovered(observed(Err("ab"), shown), (text) => len(text)) == 2
    assert recovered(observed(Err(held.clone()), shown_name), named) == 3
    assert filled(Some("ab"), (text) => len(text)) == Some(2)
    assert filled(Some(held.clone()), named) == Some(3)
    assert recovered(through_methods(Err("ab"), (text) => len(text)), (length) => length) == 2
    assert recovered(through_methods(Err(held.clone()), named), (length) => length) == 3
    assert recovered(handed_on(Err(held)), named) == 3
    return 0
"#;

/// Generic frames that only format or compare a payload or an item, called with a text and with a model.
const READ_PAYLOADS: &str = r#"
@derive(Clone, Eq)
model Held:
    pub name: str

    def __str__(self) -> str:
        return self.name

def failed[T, E with Display](result: Result[T, E]) -> int:
    match result:
        Ok(_) => return 0
        Err(error) => return len(f"{error}")

def filled[T with Display](slot: Option[T]) -> int:
    match slot:
        Some(value) => return len(f"{value}") + len(f"{value}")
        None => return 0

def paired[E with Display](result: Result[int, tuple[E, int]]) -> int:
    match result:
        Ok(value) => return value
        Err((error, code)) => return len(f"{error}") + code

def listed[E with Display](errors: list[E]) -> int:
    mut found = 0
    for error in errors:
        found += len(f"{error}")
    return found

def equal[T with Eq](slot: Option[T], other: T) -> bool:
    match slot:
        Some(value) => return value == other
        None => return false

def main() -> int:
    held = Held(name="abc")
    texts: Result[int, str] = Err("ab")
    models: Result[int, Held] = Err(held.clone())
    assert failed(texts) + failed(texts) == 4
    assert failed(models) + failed(models) == 6
    assert filled(Some("ab")) == 4
    assert filled(Some(held.clone())) == 6
    assert paired(Err(("ab", 7))) == 9
    assert paired(Err((held.clone(), 7))) == 10
    assert listed(["ab", "c"]) == 3
    assert listed([held.clone(), held.clone()]) == 6
    assert equal(Some("ab"), "ab")
    assert equal(Some(held.clone()), held)
    return 0
"#;

/// A text item, payload, input or field handed to a reader by a frame without type parameters.
const TEXT_READERS: &str = r#"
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
        found += size(value) + seen(value) + size(value)
        if held.matches(value):
            found += 1
    return found

def places(slot: Option[str], whole: str, held: Held) -> int:
    match slot:
        Some(value) => return size(value) + seen(value) + size(whole) + size(held.name)
        None => return 0

def main() -> int:
    assert items(["a"], Held(name="a")) == 4
    assert places(Some("a"), "bb", Held(name="ccc")) == 7
    return 0
"#;

/// Whole inputs typed as a generic enum or model over the frame's type parameter, with a control that keeps one.
const GENERIC_NOMINALS: &str = r#"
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

def forwarded[T](bin: Bin[T]) -> int:
    return binned(bin) + binned(bin)

def kept[T with Clone](bin: Bin[T]) -> list[Bin[T]]:
    return [bin]

def main() -> int:
    slot = Slot.Full("a")
    assert slotted(slot) + slotted(slot) == 2
    bin = Bin(items="a", rank=1)
    assert forwarded(bin) + binned(bin) == 6
    many = Bin(items=[1], rank=1)
    assert forwarded(many) + binned(many) == 6
    assert len(kept(bin)) + bin.rank == 2
    return 0
"#;

/// The type parameter as the argument of a standard library generic model.
const STANDARD_MODELS: &str = r#"
from std.collections import Deque, SortedDict

def waiting[T with (Clone, Eq)](queue: Deque[T]) -> int:
    return len(queue)

def waits[T with (Clone, Eq)](queue: Deque[T]) -> int:
    return waiting(queue) + waiting(queue)

def closed(queue: Deque[str]) -> int:
    return len(queue)

def entries[K with (Clone, Ord), V with Clone](sorted: SortedDict[K, V]) -> int:
    return len(sorted)

def main() -> int:
    mut queue = Deque[str]()
    queue.push_back("a")
    mut sorted = SortedDict[str, int]()
    sorted.set("a", 1)
    return waits(queue) + closed(queue) + entries(sorted) + len(queue) + len(sorted)
"#;

/// A membership test, a count, a lookup and an entry read borrow the item or the field they look for.
#[test]
fn a_lookup_borrows_the_value_it_looks_for() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(LOOKUPS, "lent-lookups")?;
    assert_owned_answers(
        LOOKUPS,
        &[("closed", &[0]), ("generic", &[0, 0]), ("fields", &[0]), ("kept", &[2])],
    )
}

/// A loop walks a set, a dictionary, its keys and its values in place.
#[test]
fn a_hashed_loop_lends_its_items() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(HASHED_LOOPS, "lent-hashed-loops")?;
    assert_owned_answers(HASHED_LOOPS, &[("closed", &[0]), ("generic", &[0, 0]), ("kept", &[2])])
}

/// A name for a borrowed set or dictionary starts no walk: only a loop polls one, and only its frame has a carrier for
/// the polled item. The loop next to such a name still copies no item.
#[test]
fn a_name_for_a_borrowed_collection_starts_no_walk() -> Result<(), Box<dyn std::error::Error>> {
    assert_owned_answers(
        NAMED_COLLECTIONS,
        &[("held", &[0]), ("entries", &[0]), ("generic", &[0]), ("widths", &[0])],
    )
}

/// An Option or Result method reads its receiver in place and lends the payload or the default it answers with.
#[test]
fn a_carrier_method_lends_what_it_answers_with() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(CARRIER_METHODS, "lent-carrier-methods")?;
    assert_owned_answers(
        CARRIER_METHODS,
        &[
            ("items", &[0]),
            ("mapped", &[0]),
            ("generic", &[0, 0]),
            ("answers", &[0]),
            ("deferred", &[0]),
            ("places", &[0]),
            ("kept", &[3]),
            ("owned_items", &[4]),
            ("shared_items", &[2]),
        ],
    )
}

/// An interpolation formats its value in place, so its text is the only new value, next to the one a model's authored
/// `__str__` answers with.
#[test]
fn an_interpolation_formats_its_value_in_place() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(FORMATS, "lent-formats")?;
    assert_owned_answers(
        FORMATS,
        &[
            ("lists", &[1]),
            ("tuples", &[1]),
            ("options", &[1]),
            ("models", &[1]),
            ("payload", &[1]),
        ],
    )
}

/// A closure that ends with its frame borrows what it reads.
#[test]
fn a_closure_that_ends_with_its_frame_copies_no_capture() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(CAPTURES, "lent-captures")?;
    assert_owned_answers(
        CAPTURES,
        &[
            ("items", &[0]),
            ("generic", &[0, 0]),
            ("inputs", &[0]),
            ("owned", &[1]),
            ("places", &[0]),
        ],
    )
}

/// A callback reads the value that its caller lends it in place. One that keeps the value copies it once in each call,
/// next to the list its caller answers with.
#[test]
fn a_callback_copies_no_value_it_is_lent() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(LENT_CALLBACKS, "lent-callbacks")?;
    assert_owned_answers(
        LENT_CALLBACKS,
        &[
            ("measured", &[0, 0, 0, 0]),
            ("reads", &[0]),
            ("kept", &[2]),
            ("kept_model", &[2]),
        ],
    )
}

/// A comprehension in a closure copies no item that it only reads. Its answers are the lists it builds.
#[test]
fn a_comprehension_in_a_closure_copies_no_item() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(CLOSURE_LOOPS, "lent-closure-loops")?;
    assert_owned_answers(
        CLOSURE_LOOPS,
        &[("applied", &[1]), ("reads", &[10]), ("handed", &[3]), ("kept", &[3])],
    )
}

/// A loop that matches on its item reads the payload in place. Keeping a payload copies its item, and only that.
#[test]
fn a_match_on_a_loop_item_copies_no_element() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(MATCHED_ITEMS, "lent-matched-items")?;
    assert_owned_answers(
        MATCHED_ITEMS,
        &[
            ("options", &[1]),
            ("shapes", &[0]),
            ("nested", &[0]),
            ("generic", &[0, 0]),
            ("kept", &[2]),
        ],
    )
}

/// A payload handed to a callback for the last time moves out of the input it came from, and so does one that a Result
/// method hands on, so no frame copies it.
#[test]
fn a_payload_handed_to_a_callback_is_no_copy() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(HANDED_PAYLOADS, "handed-payloads")?;
    assert_owned_answers(
        HANDED_PAYLOADS,
        &[
            ("mapped_error", &[0, 0]),
            ("mapped", &[0, 0]),
            ("chained", &[0, 0]),
            ("recovered", &[0, 0, 0]),
            ("observed", &[0, 0]),
            ("filled", &[0, 0]),
            ("through_methods", &[0, 0]),
            ("handed_on", &[0]),
        ],
    )
}

/// A generic frame reads its payload or item in place. Each interpolation creates its result; a model also calls
/// its authored `__str__`, so the model instance answers twice as often as the text instance.
#[test]
fn a_payload_that_a_generic_frame_reads_is_no_copy() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(READ_PAYLOADS, "read-payloads")?;
    assert_owned_answers(
        READ_PAYLOADS,
        &[
            ("failed", &[1, 2]),
            ("filled", &[2, 4]),
            ("paired", &[1, 2]),
            ("listed", &[1, 2]),
            ("equal", &[0, 0]),
        ],
    )
}

/// A text stays in place in every reader that a frame without type parameters hands it to.
#[test]
fn a_closed_frame_lends_its_text_to_readers() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(TEXT_READERS, "lent-text-readers")?;
    assert_owned_answers(TEXT_READERS, &[("items", &[0]), ("places", &[0])])
}

/// A generic enum or model over the frame's type parameter is lent whole.
#[test]
fn a_generic_nominal_input_is_lent_whole() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(GENERIC_NOMINALS, "lent-generic-nominals")?;
    assert_owned_answers(
        GENERIC_NOMINALS,
        &[
            ("slotted", &[0]),
            ("binned", &[0, 0]),
            ("forwarded", &[0, 0]),
            ("kept", &[1]),
        ],
    )
}

/// A standard library generic model over the frame's type parameter is lent like any other, and its callers keep it.
#[test]
fn a_standard_generic_model_input_is_lent() -> Result<(), Box<dyn std::error::Error>> {
    let module = super::check_fixture(STANDARD_MODELS)?;
    let mut inputs = 0;
    for body in &module.bodies {
        for parameter in &body.params {
            inputs += 1;
            assert_eq!(
                parameter.input_access,
                IncanInputAccess::InferredShared,
                "{}",
                parameter.name
            );
        }
        let snapshot = body.render_snapshot();
        assert!(!snapshot.contains("clone("), "{snapshot}");
    }
    assert_eq!(inputs, 4);
    Ok(())
}

/// Whether a value of this type owns storage that a copy has to allocate or count.
fn owns_storage(plan: &Plan, ty: &PlanType) -> bool {
    let declared = |index: &i64| usize::try_from(*index).ok();
    match ty {
        PlanType::String | PlanType::List(..) | PlanType::Set(_) | PlanType::Dict(..) | PlanType::Boxed(_) => true,
        PlanType::Tuple(elements) => elements
            .iter()
            .any(|element| owns_storage(plan, &tuple_element_type(element))),
        PlanType::Model(index, _) => declared(index)
            .and_then(|index| plan.models.get(index))
            .is_some_and(|model| model.fields.iter().any(|field| owns_storage(plan, &field.ty))),
        PlanType::Enum(index, _) => declared(index)
            .and_then(|index| plan.enums.get(index))
            .is_some_and(|carrier| {
                let mut fields = carrier.variants.iter().flat_map(|variant| &variant.fields);
                fields.any(|field| owns_storage(plan, field))
            }),
        _ => false,
    }
}

/// Require that each named frame of `source`, with its closures, has one instance per listed count, and that its
/// instances make exactly those numbers of calls that answer with an owned value, in ascending order. A `kept` control
/// answers with the list it starts and with each value it keeps.
fn assert_owned_answers(source: &str, expected: &[(&str, &[usize])]) -> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let plan = super::eager_fixture_plan(directory.path(), source, "program", &[])?;
    let lines = source.lines().collect::<Vec<_>>();
    for &(name, counts) in expected {
        let heading = format!("def {name}");
        let first = lines
            .iter()
            .position(|line| {
                line.strip_prefix(heading.as_str())
                    .is_some_and(|rest| rest.starts_with(['(', '[']))
            })
            .ok_or("missing frame")?;
        let last = lines
            .iter()
            .skip(first + 1)
            .position(|line| !line.is_empty() && !line.starts_with(' '))
            .map_or(lines.len(), |length| first + 1 + length);
        let body = i64::try_from(first + 1)?..=i64::try_from(last)?;
        let frames = plan
            .functions
            .iter()
            .filter(|function| body.contains(&function.span.line))
            .collect::<Vec<_>>();
        let instances = frames
            .iter()
            .filter(|function| function.span.line == *body.start())
            .count();
        assert_eq!(instances, counts.len(), "instances of {name}");
        // Closure frames are told apart from their instance only through their own frame, so the answers of a frame
        // whose several instances hold closures are checked together: exactly, when every instance answers none.
        let closures_of_instances = instances > 1 && frames.len() > instances;
        assert!(
            !closures_of_instances || counts.iter().all(|count| *count == 0),
            "{name} has closures in each of its {instances} instances; only answerless instances can be told apart"
        );
        let mut answers = Vec::new();
        for function in &frames {
            let mut answered = Vec::new();
            for block in &function.blocks {
                let TerminatorKind::Call(callee, _, destination, ..) = &block.terminator.kind else {
                    continue;
                };
                let answer = function
                    .locals
                    .get(usize::try_from(destination.local)?)
                    .ok_or("invalid call destination")?;
                if owns_storage(&plan, &answer.ty) && !matches!(callee.kind, CalleeKind::FormatValue(..)) {
                    answered.push(format!("line {}: {:?}", block.terminator.span.line, callee.kind));
                }
            }
            answers.push(answered);
        }
        if instances == 1 || closures_of_instances {
            let total = answers.concat();
            answers = vec![Vec::new(); instances - 1];
            answers.push(total);
        }
        answers.sort_by_key(Vec::len);
        assert_eq!(
            answers.iter().map(Vec::len).collect::<Vec<_>>(),
            counts,
            "{name} copies per instance: {answers:#?}"
        );
    }
    Ok(())
}
