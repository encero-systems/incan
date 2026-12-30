//! A program reads and changes a collection where it is stored: a list or a static that it only measures, searches or
//! changes, a value that a dictionary lookup finds, a list that a frame hands on, and a text of a tuple (RFC 164). Each
//! test counts the whole values that a frame's native plan asks for.

use incan_mir_plan_native::{CalleeKind, Plan, PlanType, TerminatorKind};

use super::super::program_tests::verify_checked_program;
use super::assert_owned_answers;

#[path = "active_plan_checked_static_loop_tests.rs"]
mod static_loops;

/// Each read of one element of a constant or static list, with a control that reads the whole list.
const ELEMENT_READS: &str = r#"
model Row:
    pub name: str

model State:
    pub rows: list[Row]
    pub names: list[str]

const FIXED: FrozenList[str] = ["a", "bb", "ccc"]
static NAMES: list[str] = ["a", "bb", "ccc"]
static STATE: State = State(rows=[Row(name="r")], names=["n", "mm"])

def fixed(index: int) -> int:
    return len(FIXED[index]) + len(FIXED[-1])

def element(index: int) -> int:
    return len(NAMES[index]) + len(NAMES[-1])

def field(index: int) -> int:
    return len(STATE.names[index]) + len(STATE.rows[0].name)

def kept() -> int:
    held = NAMES.clone()
    return len(held) + len(NAMES[1])

def main() -> int:
    assert fixed(1) == 5
    assert element(1) == 5
    assert field(1) == 3
    assert kept() == 5
    return 0
"#;

/// Reading one element of a constant or static list copies no other element: no frame takes the whole list out of its
/// storage, except the control that keeps it.
#[test]
fn an_element_of_a_shared_list_is_read_alone() -> Result<(), Box<dyn std::error::Error>> {
    let plan = checked_plan(ELEMENT_READS, "shared-list-elements")?;
    let whole = |name| whole_values(&plan, ELEMENT_READS, name);
    assert_eq!(whole("fixed")?, 0);
    assert_eq!(whole("element")?, 0);
    assert_eq!(whole("field")?, 1, "the row that holds the name");
    assert_eq!(whole("kept")?, 1, "the list that the frame keeps");
    for size in [10, 1_000] {
        assert_sized_element_reads(size)?;
    }
    Ok(())
}

/// Execute exactly `size` element reads from each storage kind without copying a whole collection. A guarded static
/// may copy its selected text; one getter per iteration bounds that work to `size` elements rather than `size` lists.
fn assert_sized_element_reads(size: usize) -> Result<(), Box<dyn std::error::Error>> {
    let items = "\"v\",".repeat(size);
    let source = format!(
        r#"
const FIXED: FrozenList[str] = [{items}]
static SHARED: list[str] = [{items}]

def frozen() -> tuple[int, int]:
    mut total = 0
    mut reads = 0
    for index in range({size}):
        total += len(FIXED[index])
        reads += 1
    return (total, reads)

def shared() -> tuple[int, int]:
    mut total = 0
    mut reads = 0
    for index in range({size}):
        total += len(SHARED[index])
        reads += 1
    return (total, reads)

def kept() -> int:
    held = SHARED.clone()
    return len(held) + len(SHARED)

def main() -> int:
    assert frozen() == ({size}, {size})
    assert shared() == ({size}, {size})
    assert kept() == {size} * 2
    return 0
"#
    );
    let plan = checked_plan(&source, &format!("shared-element-count-{size}"))?;
    assert_eq!(whole_values(&plan, &source, "frozen")?, 0);
    assert_eq!(whole_values(&plan, &source, "shared")?, 0);
    assert_eq!(whole_values(&plan, &source, "kept")?, 1);
    let first = source
        .lines()
        .position(|line| line.starts_with("def shared("))
        .ok_or("missing shared reader")?;
    let last = source
        .lines()
        .position(|line| line.starts_with("def kept("))
        .ok_or("missing copy control")?;
    let lines = i64::try_from(first + 1)?..i64::try_from(last + 1)?;
    let getters = plan
        .functions
        .iter()
        .filter(|frame| lines.contains(&frame.span.line))
        .flat_map(|frame| &frame.blocks)
        .filter(|block| {
            matches!(&block.terminator.kind,
            TerminatorKind::Call(callee, ..) if matches!(&callee.kind,
                CalleeKind::Instantiated(path, _) if path == "incan_native_runtime::get_list"))
        })
        .count();
    assert_eq!(getters, 1, "one element getter in the loop, executed {size} times");
    Ok(())
}

/// Every way to change a static collection, or a collection in a static model, and the operations that only read one.
const CHANGED_STATICS: &str = r#"
model State:
    pub names: list[str]
    pub table: dict[str, int]
    pub seen: set[str]

static ROWS: list[str] = ["a", "b"]
static GRID: list[list[str]] = [["a"], ["b"]]
static TABLE: dict[str, int] = {"k": 1}
static SEEN: set[str] = {"s"}
static STATE: State = State(names=["n", "m"], table={"k": 1}, seen={"s"})
static SLICED: list[str] = ["a", "bb", "ccc", "dddd"]

def sliced(start: int, stop: int, stride: int) -> int:
    return len(SLICED[start:stop:stride])

def reversed(stride: int) -> list[str]:
    return SLICED[::stride]

def projected(stop: int) -> list[str]:
    return STATE.names[0:stop]

def listed(name: str) -> str:
    ROWS.append(name)
    ROWS.swap(0, 1)
    ROWS.remove(0)
    ROWS.reserve(8)
    ROWS[0] = name
    GRID[1].append(name)
    GRID[1][0] = name
    return ROWS.pop()

def keyed(name: str) -> None:
    TABLE[name] = 2
    TABLE.insert("j", 3)
    SEEN.add(name)

def field(name: str) -> str:
    STATE.names.append(name)
    STATE.names[0] = name
    STATE.names.swap(0, 1)
    STATE.table[name] = 2
    STATE.table.insert("j", 3)
    STATE.seen.add(name)
    return STATE.names.pop()

def emptied() -> None:
    ROWS.clear()
    TABLE.clear()
    SEEN.clear()
    STATE.names.clear()
    STATE.table.clear()
    STATE.seen.clear()

def itself() -> None:
    ROWS.append(f"{len(ROWS)}")

def read(name: str) -> int:
    mut found = len(ROWS) + ROWS.count(name) + len(STATE.names) + len(GRID[0])
    if name in ROWS and name not in STATE.names and bool(ROWS):
        found += ROWS.index(name)
    return found

def measured() -> int:
    mut found = len(TABLE) + len(SEEN) + len(STATE.table) + len(STATE.seen)
    if bool(TABLE) and bool(SEEN) and bool(STATE.table) and bool(STATE.seen):
        found += 100
    return found

def kept(name: str) -> int:
    before = ROWS.clone()
    ROWS.append(name)
    return len(before)

def main() -> int:
    assert sliced(1, 4, 2) == 2
    assert sliced(-3, -1, 1) == 2
    assert reversed(-1) == ["dddd", "ccc", "bb", "a"]
    assert projected(1) == ["n"]
    assert listed("c") == "c" and len(ROWS) == 1
    keyed("c")
    assert len(TABLE) == 3 and len(SEEN) == 2
    assert field("c") == "c"
    assert measured() == 110
    itself()
    assert ROWS[1] == "1"
    assert read("1") == 7
    assert kept("z") == 2
    emptied()
    assert len(ROWS) + len(TABLE) + len(SEEN) + len(STATE.names) == 0
    return 0
"#;

/// A static collection changes in its storage, and an operation that only reads one reads it there: no frame takes the
/// collection out or writes it back, except the control that keeps a copy.
#[test]
fn a_static_collection_changes_in_its_storage() -> Result<(), Box<dyn std::error::Error>> {
    let plan = checked_plan(CHANGED_STATICS, "changed-statics")?;
    for name in ["listed", "keyed", "field", "emptied", "itself", "read", "measured"] {
        assert_eq!(whole_values(&plan, CHANGED_STATICS, name)?, 0, "{name}");
    }
    assert_eq!(whole_values(&plan, CHANGED_STATICS, "kept")?, 1);
    Ok(())
}

/// Frames that ask a dictionary for a value which they only read, and controls that keep it or change the dictionary.
const DICTIONARY_LOOKUPS: &str = r#"
model Held:
    pub name: str
    pub tags: list[str]

class Shelf:
    pub table: dict[str, Held]

    pub def size(self, key: str) -> int:
        match self.table.get(key):
            Some(held) => return len(held.name) + len(held.tags)
            None => return 0

def matched(table: dict[str, str], key: str) -> int:
    found = table.get(key)
    match found:
        Some(value) => return len(value)
        None => return 0

def renamed(table: dict[str, str], key: str) -> int:
    found = table.get(key)
    again = found
    match again:
        Some(value) => return len(value)
        None => return 0

def asked(table: dict[str, list[str]], key: str) -> bool:
    return table.get(key).is_some()

def opened(table: dict[str, list[str]], key: str, other: list[str]) -> int:
    first = table.get(key).unwrap()
    return len(first) + len(table.get("missing").unwrap_or(other))

def looped(table: dict[str, list[str]], keys: list[str]) -> int:
    mut total = 0
    for key in keys:
        if let Some(items) = table.get(key):
            for item in items:
                total += len(item)
    return total

def paired(table: dict[int, tuple[str, int]], key: int) -> int:
    match table.get(key):
        Some(pair) => return pair[1] + len(pair[0])
        None => return -1

def missing(mut table: dict[str, int], names: dict[str, str], key: str) -> int:
    match names.get(key):
        Some(name) => return len(name)
        None =>
            table.clear()
            return len(table)

def ensured(mut table: dict[str, list[int]], key: str) -> int:
    match table.get(key):
        Some(items) => return len(items)
        None =>
            table[key] = [1, 2]
            return 0

def kept(table: dict[str, str], key: str) -> str:
    match table.get(key):
        Some(value) => return value
        None => return key

def changed(mut table: dict[str, str], key: str, value: str) -> int:
    found = table.get(key)
    table.clear()
    match found:
        Some(before) => return len(before) + len(value)
        None => return 0

def cleared(mut table: dict[str, str], key: str) -> int:
    match table.get(key):
        Some(value) =>
            table.clear()
            return len(value)
        None => return 0

def main() -> int:
    shelf = Shelf(table={"a": Held(name="held", tags=["x"])})
    assert shelf.size("a") == 5 and shelf.size("b") == 0
    names = {"k": "value"}
    assert matched(names, "k") == 5 and matched(names, "z") == 0
    assert renamed(names, "k") == 5 and renamed(names, "z") == 0
    lists = {"a": ["one", "two"], "b": ["three"]}
    assert asked(lists, "a") and not asked(lists, "z")
    assert opened(lists, "a", ["p"]) == 3
    assert looped(lists, ["a", "z", "b"]) == 11
    assert paired({1: ("pair", 5)}, 1) == 9 and paired({1: ("pair", 5)}, 2) == -1
    assert missing({"a": 1}, names, "k") == 5 and missing({"a": 1}, names, "z") == 0
    mut numbers: dict[str, list[int]] = {}
    assert ensured(numbers, "n") + ensured(numbers, "n") == 2
    assert kept(names, "k") + kept(names, "z") == "valuez"
    assert changed({"k": "old"}, "k", "new") == 6
    assert cleared({"k": "old"}, "k") == 3
    return 0
"#;

/// A dictionary lends the value it finds to a frame that only reads it: no frame answers with an owned one, except the
/// controls that return the value or change the dictionary while they still need it.
#[test]
fn a_dictionary_lookup_lends_the_value_it_finds() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(DICTIONARY_LOOKUPS, "lent-dictionary-lookups")?;
    assert_owned_answers(
        DICTIONARY_LOOKUPS,
        &[
            ("matched", &[0]),
            ("renamed", &[0]),
            ("asked", &[0]),
            ("opened", &[1]),
            ("looped", &[0]),
            ("paired", &[0]),
            ("missing", &[0]),
            ("changed", &[1]),
            ("cleared", &[1]),
        ],
    )
}

/// Frames that hand a list on whole: to a callable value, to a parameter of a type variable, or to a search for it.
const HANDED_LISTS: &str = r#"
model Runner:
    pub measure: Callable[(list[str]) -> int]

    pub def run(self, items: list[str]) -> int:
        return self.measure(items) + self.measure(items)

class Stack[T]:
    pub items: list[T]

    pub def each(self, items: list[T], measure: Callable[(list[T]) -> int]) -> int:
        return measure(items) + measure(self.items)

def called(items: list[str], measure: Callable[(list[str]) -> int]) -> int:
    return measure(items) + measure(items)

def twice(items: list[str], measure: Callable[(list[str]) -> int]) -> int:
    again = items
    return called(again, measure) + called(items, measure) + len(items)

def walked(rows: list[list[str]], measure: Callable[(list[str]) -> int]) -> int:
    mut total = 0
    for row in rows:
        total += measure(row)
    return total

def picked(items: list[str], handlers: list[Callable[(list[str]) -> int]]) -> int:
    mut total = 0
    for handler in handlers:
        total += handler(items)
    return total

def captured(items: list[str], measure: Callable[(list[str]) -> int]) -> int:
    run = () => measure(items) + len(items)
    return run() + run()

def generic[T](items: list[T], measure: Callable[(list[T]) -> int]) -> int:
    return measure(items)

def seen[T](value: T) -> int:
    return 1

def shown(items: list[str]) -> int:
    return seen(items) + seen(items)

def found(rows: list[list[str]], row: list[str]) -> bool:
    return row in rows and rows.index(row) + 1 == rows.count(row)

def keyed(table: dict[str, int], measure: Callable[(dict[str, int]) -> int]) -> int:
    return measure(table)

def part(items: list[str], measure: Callable[(list[str]) -> int]) -> int:
    return called(items[1:], measure)

def callers(items: list[str]) -> int:
    count: Callable[(list[str]) -> int] = (values) => len(values)
    return called(items, count) + twice(items, count) + generic(items, count) + captured(items, count)

def main() -> int:
    items = ["a", "b", "c"]
    assert callers(items) == 6 + 15 + 3 + 12
    assert part(items, (values) => len(values)) == 4
    assert walked([["a"], ["b", "c"]], (values) => len(values)) == 3
    assert picked(items, [(values) => len(values)]) == 3
    assert shown(items) == 2
    assert found([["a"], ["b"]], ["a"])
    assert keyed({"a": 1}, (values) => len(values)) == 1
    assert Runner(measure=(values) => len(values)).run(items) == 6
    assert Stack(items=["x"]).each(items, (values) => len(values)) == 4
    return 0
"#;

/// A list that a frame hands on whole is its caller's list, so neither the frame nor its callers copy it. The control
/// hands on a part of a list, which is a list of its own.
#[test]
fn a_list_that_is_handed_on_is_not_copied() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(HANDED_LISTS, "lent-handed-lists")?;
    assert_owned_answers(
        HANDED_LISTS,
        &[
            ("called", &[0]),
            ("twice", &[0]),
            ("walked", &[0]),
            ("picked", &[0]),
            ("captured", &[0]),
            ("generic", &[0]),
            ("shown", &[0]),
            ("found", &[0]),
            ("keyed", &[0]),
            ("callers", &[0]),
            ("part", &[1]),
        ],
    )
}

/// Frames that read a text of a tuple they are lent.
const TUPLE_TEXTS: &str = r#"
model Labeled:
    pub pair: tuple[str, int]

def measured(pair: tuple[str, int]) -> int:
    return len(pair[0]) + pair[1]

def compared(pair: tuple[str, int], other: str) -> bool:
    return pair[0] == other

def nested(pair: tuple[tuple[str, int], str]) -> int:
    return len(pair[0][0]) + len(pair[1])

def looped(pairs: list[tuple[str, list[str]]]) -> int:
    mut total = 0
    for pair in pairs:
        total += len(pair[0]) + len(pair[1])
    return total

def labeled(item: Labeled) -> int:
    return len(item.pair[0])

def shown(pair: tuple[str, int]) -> str:
    return f"{pair[0]}!"

def kept(pair: tuple[str, int]) -> str:
    return pair[0]

def main() -> int:
    pair = ("one", 2)
    assert measured(pair) == 5 and compared(pair, "one") and not compared(pair, "two")
    assert nested((pair, "four")) == 7
    assert looped([("a", ["b"]), ("cd", [])]) == 4
    assert labeled(Labeled(pair=pair)) == 3
    assert shown(pair) == "one!" and kept(pair) == "one"
    return 0
"#;

/// A frame reads a text of a tuple in place. The controls answer with a text of their own: one they return, and one
/// they format from the lent tuple field.
#[test]
fn a_text_of_a_tuple_is_read_in_place() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(TUPLE_TEXTS, "lent-tuple-texts")?;
    assert_owned_answers(
        TUPLE_TEXTS,
        &[
            ("measured", &[0]),
            ("compared", &[0]),
            ("nested", &[0]),
            ("looped", &[0]),
            ("labeled", &[0]),
            ("shown", &[1]),
            ("kept", &[1]),
        ],
    )
}

/// Interpolation lends each text to the result, while an explicit clone and a returned field retain their owner. Text
/// held in a const, a static, an element of a frozen collection, a match arm, a loop and a Callable is lent the same
/// way.
#[test]
fn interpolated_texts_are_lent_to_one_result() -> Result<(), Box<dyn std::error::Error>> {
    const SOURCE: &str = r#"
model Label:
    pub text: str

static LABEL: Label = Label(text="static")
const PINNED: str = "pinned"
const TARGETS: FrozenList[str] = ["arm", "x86"]
const TABLE: FrozenDict[str, str] = {"a": "va"}
static GREETING: str = "hi"
static WORDS: list[str] = ["s0", "s1"]

enum Pick:
    Named(str)
    Empty

def constant() -> str:
    return f"{PINNED} has no pin for {TARGETS[1]}"

def keyed() -> str:
    return f"{TABLE["a"]}:{TARGETS[-1]}"

def stored() -> str:
    return f"{GREETING}:{WORDS[1]}"

def borrowed(text: Borrowed[str]) -> str:
    return f"{text}!"

def called() -> str:
    return f"{kept(("call", 1))}!"

def arm(pick: Pick) -> str:
    match pick:
        Pick.Named(name) => return f"{name}|{TARGETS[0]}|{GREETING}"
        Pick.Empty => return f"{PINNED:?}"

def looped() -> str:
    mut out = ""
    for word in WORDS:
        out = f"{out}{word}{TARGETS[0]}"
    return out

def through_callable(index: int) -> str:
    shown: Callable[(int) -> str] = (at) => f"{TARGETS[at]}|{WORDS[at]}|{PINNED}"
    return shown(index)

def frozen_debug() -> str:
    frozen: FrozenStr = "f"
    return f"{frozen:?}{PINNED:?}{TARGETS[0]:?}"

def shown(pair: tuple[str, int]) -> str:
    return f"{pair[0]}!"

def many(pair: tuple[str, int], names: list[str], other: str) -> str:
    return f"{pair[0]}:{names[0]}:{other}:{pair[0]}"

def static_text() -> str:
    return f"{LABEL.text}:{LABEL.text}"

def explicit(pair: tuple[str, int]) -> str:
    return f"{pair[0].clone()}!"

def generic[T with Display](text: T) -> str:
    return f"{text}/{text}"

def number(value: int) -> str:
    return f"{value}!"

def exclusive(mut text: str) -> str:
    return f"{text}/{text}"

def replace(mut names: list[str]) -> str:
    names[0] = "changed"
    return "done"

def ordered(mut names: list[str]) -> str:
    return f"{names[0]}:{replace(names)}:{names[0]}"

def reassigned() -> str:
    mut text = "a"
    text = f"{text}b"
    return text

def kept(pair: tuple[str, int]) -> str:
    return pair[0]

def main() -> int:
    pair = ("one", 2)
    assert shown(pair) == "one!"
    assert many(pair, ["two"], "three") == "one:two:three:one"
    assert static_text() == "static:static"
    assert explicit(pair) == "one!" and kept(pair) == "one"
    assert generic("word") == "word/word" and number(7) == "7!"
    mut text = "lent"
    assert exclusive(text) == "lent/lent" and text == "lent"
    mut names = ["old"]
    assert ordered(names) == "old:done:changed"
    assert reassigned() == "ab"
    assert constant() == "pinned has no pin for x86" and keyed() == "va:x86"
    assert stored() == "hi:s1" and borrowed("b") == "b!" and called() == "call!"
    assert arm(Pick.Named("n")) == "n|arm|hi" and arm(Pick.Empty) == "\"pinned\""
    assert looped() == "s0arms1arm" and through_callable(1) == "x86|s1|pinned"
    assert frozen_debug() == "\"f\"\"pinned\"\"arm\""
    return 0
"#;
    assert_owned_answers(
        SOURCE,
        &[
            ("shown", &[1]),
            ("many", &[1]),
            ("explicit", &[1]),
            ("kept", &[1]),
            ("generic", &[1]),
            ("number", &[2]),
            ("constant", &[1]),
            ("keyed", &[1]),
            ("borrowed", &[1]),
        ],
    )?;
    verify_checked_program(SOURCE, "borrowed-interpolated-texts")
}

/// Frames that ask a dictionary for what its keys and values hold, and controls that need a list of them.
const TABLE_VIEWS: &str = r#"
def measured(table: dict[str, str]) -> int:
    return len(table.keys()) + len(table.values())

def searched(table: dict[str, str], name: str) -> bool:
    return name in table.keys() and name not in table.values()

def named(table: dict[str, str], wanted: list[str]) -> int:
    names = table.keys()
    held = table.values()
    mut found = len(names)
    for name in wanted:
        if name in names or name in held:
            found += 1
    for name in names:
        found += len(name)
    for value in held:
        found += len(value)
    return found

def generic[K with (Eq, Hash), V with Eq](table: dict[K, V], key: K, value: V) -> bool:
    return key in table.keys() and value in table.values()

def sized(table: dict[str, str]) -> int:
    names = table.keys()
    return len(names) + len(names[0])

def main() -> int:
    table = {"a": "x", "bb": "yy"}
    assert measured(table) == 4
    assert searched(table, "a") and not searched(table, "x") and not searched(table, "c")
    assert named(table, ["a", "yy", "z"]) == 10
    assert generic(table, "a", "yy") and not generic(table, "a", "b") and generic({"k": 1}, "k", 1)
    assert sized({"abc": "x"}) == 4
    return 0
"#;

/// The dictionary answers for a list of its keys or values that a frame only asks about, so the frame makes no list and
/// copies no key or value. The control reads one key by its position, for which it needs the list.
#[test]
fn a_dictionary_answers_for_its_keys_and_values() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(TABLE_VIEWS, "lent-table-views")?;
    assert_owned_answers(
        TABLE_VIEWS,
        &[
            ("measured", &[0]),
            ("searched", &[0]),
            ("named", &[0]),
            ("generic", &[0, 0]),
            ("sized", &[1]),
        ],
    )
}

/// Check, compile and run `source`, then plan it eagerly.
fn checked_plan(source: &str, name: &str) -> Result<Plan, Box<dyn std::error::Error>> {
    verify_checked_program(source, name)?;
    let directory = tempfile::tempdir()?;
    super::super::eager_fixture_plan(directory.path(), source, "program", &[])
}

/// Count the calls in the frame of `name` that answer with a whole collection or model, or that replace a static.
fn whole_values(plan: &Plan, source: &str, name: &str) -> Result<usize, Box<dyn std::error::Error>> {
    let heading = format!("def {name}(");
    let line = source
        .lines()
        .position(|line| line.starts_with(&heading))
        .ok_or("missing frame")?;
    let line = i64::try_from(line + 1)?;
    let frame = plan
        .functions
        .iter()
        .find(|function| function.span.line == line)
        .ok_or("missing planned frame")?;
    let mut taken = 0;
    for block in &frame.blocks {
        let TerminatorKind::Call(callee, _, destination, ..) = &block.terminator.kind else {
            continue;
        };
        let answer = frame
            .locals
            .get(usize::try_from(destination.local)?)
            .ok_or("invalid call destination")?;
        taken += usize::from(
            matches!(callee.kind, CalleeKind::StaticStore(_))
                || matches!(
                    answer.ty,
                    PlanType::List(..) | PlanType::Dict(..) | PlanType::Set(_) | PlanType::Model(..)
                ),
        );
    }
    Ok(taken)
}

/// Owning bodies retain the inferred access of the ordinary helpers they invoke.
#[test]
fn owned_inputs_lend_to_ordinary_helpers() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(
        r#""""Forward owned collections and models through inferred exclusive helper inputs."""

from rust::std::mem import drop, take


model Counter:
    """Store the value changed by the helper."""

    pub value: int


class Sink:
    """Consume owned inputs while preserving ordinary helper contracts."""

    pub def consume(mut self, mut values: Owned[list[int]]) -> None:
        """Lend the owned list to the draining helper."""
        self.release(values)
        assert len(values) == 0

    def release(mut self, mut values: list[int]) -> None:
        """Drain the caller's list through Rust's existing move primitive."""
        drop(take(values))

    pub def consume_dict(mut self, mut values: Owned[dict[str, int]]) -> None:
        """Lend the owned dictionary to an ordinary helper."""
        self.clear_dict(values)
        assert len(values) == 0

    def clear_dict(mut self, mut values: dict[str, int]) -> None:
        """Drain a borrowed dictionary."""
        drop(take(values))

    pub def consume_model(mut self, mut value: Owned[Counter]) -> None:
        """Lend the owned model and observe the helper's change."""
        self.change_model(value)
        assert value.value == 9

    def change_model(mut self, mut value: Counter) -> None:
        """Change the caller's model in place."""
        value.value = 9


def release_values(mut values: list[int]) -> None:
    """Drain a list through an ordinary free function."""
    drop(take(values))


def consume_values(mut values: Owned[list[int]]) -> None:
    """Lend an owned list to an ordinary free function."""
    release_values(values)
    assert len(values) == 0


def main() -> None:
    """Exercise the owning method and three nearby forwarding forms."""
    mut sink = Sink()
    sink.consume([1])
    sink.consume_dict({"one": 1})
    sink.consume_model(Counter(value=1))
    consume_values([2])
    println("owned helpers passed")
"#,
        "owned-helper-inputs",
    )
}
