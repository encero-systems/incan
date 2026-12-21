//! Programs whose operations were selected outside the declared native roster, compiled and run end to end.

use incan_mir_plan_native::PlanType;

use super::program_tests::verify_checked_program;

/// A tuple-keyed dictionary probes, inserts and reads through its declared key helpers.
const TUPLE_KEYS: &str = concat!(
    "def main() -> int:\n",
    "    mut contexts: Dict[tuple[str, str], int] = {}\n",
    "    key = (\"compiler\", \"project\")\n",
    "    if key not in contexts:\n",
    "        contexts[key] = 1\n",
    "    assert contexts[key] == 1\n",
    "    return 0\n",
);

/// Two lent models compare through their authored ordering without copying either operand, and a sort reaches the
/// same bodies through the native ordering bridge.
const BORROWED_MODEL_ORDER: &str = concat!(
    "from rust::incan_std_primitives::collections import list_get\n",
    "from std.derives.comparison import Ord\n\n",
    "model Held with Ord:\n",
    "    pub rank: int\n",
    "    pub items: list[int]\n\n",
    "    def __eq__(self, other: Self) -> bool:\n        return self.rank == other.rank\n\n",
    "    def __lt__(self, other: Self) -> bool:\n        return self.rank < other.rank\n\n",
    "    def __le__(self, other: Self) -> bool:\n        return self.rank <= other.rank\n\n",
    "    def __gt__(self, other: Self) -> bool:\n        return self.rank > other.rank\n\n",
    "    def __ge__(self, other: Self) -> bool:\n        return self.rank >= other.rank\n\n",
    "def less_borrowed(values: list[Held], left_index: int, right_index: int) -> bool:\n",
    "    left: Borrowed[Held] = list_get(values, left_index)\n",
    "    right: Borrowed[Held] = list_get(values, right_index)\n",
    "    return left < right\n\n",
    "def main() -> int:\n",
    "    values = [Held(rank=3, items=[1]), Held(rank=5, items=[2]), Held(rank=4, items=[3])]\n",
    "    assert less_borrowed(values, 0, 1)\n",
    "    assert not less_borrowed(values, 1, 2)\n",
    "    ordered = sorted(values)\n",
    "    assert ordered[0].rank == 3 and ordered[1].rank == 4 and ordered[2].rank == 5\n",
    "    return 0\n",
);

/// A lent optional scalar's payload compares with an owned scalar, directly and in a closed generic instance.
const BORROWED_OPTION_SCALAR: &str = concat!(
    "from rust::incan_std_primitives::collections import list_get\n\n",
    "model Ring[T with (Clone, Eq)]:\n",
    "    slots: list[Option[T]] = []\n\n",
    "    def holds(self, value: T) -> bool:\n",
    "        for position in range(len(self.slots)):\n",
    "            slot: Borrowed[Option[T]] = list_get(self.slots, position)\n",
    "            match slot:\n",
    "                Some(stored) =>\n",
    "                    if stored == value:\n",
    "                        return true\n",
    "                None => pass\n",
    "        return false\n\n",
    "def contains_borrowed(slots: list[Option[int]], value: int) -> bool:\n",
    "    for position in range(len(slots)):\n",
    "        slot: Borrowed[Option[int]] = list_get(slots, position)\n",
    "        match slot:\n",
    "            Some(stored) =>\n",
    "                if stored == value:\n",
    "                    return true\n",
    "            None => pass\n",
    "    return false\n\n",
    "def main() -> int:\n",
    "    ring = Ring[int](slots=[Some(1), None, Some(7)])\n",
    "    assert ring.holds(7)\n",
    "    assert not ring.holds(2)\n",
    "    assert contains_borrowed(ring.slots, 7)\n",
    "    assert not contains_borrowed(ring.slots, 2)\n",
    "    return 0\n",
);

/// A whole list displays for an assertion message and a string conversion without a copy of its elements.
const DISPLAYED_LIST: &str = concat!(
    "def main() -> int:\n",
    "    listed = [\"a\", \"b\"]\n",
    "    assert len(listed) == 2, str(listed)\n",
    "    shown = str(listed)\n",
    "    assert shown == \"[\\\"a\\\", \\\"b\\\"]\", shown\n",
    "    assert len(listed) == 2\n",
    "    return 0\n",
);

/// A list literal takes its own copy of each list field while the owning models stay in use.
const FIELD_LIST_LITERAL: &str = concat!(
    "model Page:\n",
    "    pub key: str\n\n",
    "model Graph:\n",
    "    pub pages: list[Page]\n\n",
    "def main() -> int:\n",
    "    first = Graph(pages=[Page(key=\"a\")])\n",
    "    again = Graph(pages=[Page(key=\"a\"), Page(key=\"b\")])\n",
    "    mut counts: list[int] = []\n",
    "    for pages in [again.pages, first.pages]:\n",
    "        counts.append(len(pages))\n",
    "    assert counts == [2, 1]\n",
    "    assert len(first.pages) == 1 and len(again.pages) == 2\n",
    "    return 0\n",
);

/// A comprehension over a dictionary's keys reads the dictionary by each text key.
const KEYED_COMPREHENSION: &str = concat!(
    "def main() -> int:\n",
    "    built: Dict[str, list[int]] = {\"w\": [1, 2, 3, 4], \"v\": [1]}\n",
    "    workers = [process for process in built.keys() if len(built[process]) >= 4]\n",
    "    assert workers == [\"w\"]\n",
    "    return 0\n",
);

/// Two keyed byte lists compare element by element inside a comprehension over the first one's keys.
const KEYED_BYTE_ELEMENTS: &str = concat!(
    "def main() -> int:\n",
    "    fresh: Dict[str, list[bytes]] = {\"a|1\": [b\"1\", b\"2\", b\"3\"], \"b|2\": [b\"4\", b\"5\", b\"6\"]}\n",
    "    before: Dict[str, list[bytes]] = {\"a|1\": [b\"1\", b\"2\", b\"3\"], \"b|2\": [b\"4\", b\"5\", b\"7\"]}\n",
    "    dirty = sorted([owner.split(\"|\")[0] for owner in fresh.keys() if fresh[owner][2] != before[owner][2]])\n",
    "    assert dirty == [\"b\"]\n",
    "    return 0\n",
);

/// A dictionary field reached through a list element lists its keys and tests membership in each value.
const PROJECTED_DICTIONARY_KEYS: &str = concat!(
    "model Roots:\n",
    "    pub project: str\n",
    "    pub registrations: dict[str, list[str]]\n\n",
    "def main() -> int:\n",
    "    registrations = [Roots(project=\"p\", registrations={\"a\": [\"x\"], \"b\": [\"y\"]})]\n",
    "    identity = \"x\"\n",
    "    entries = registrations[0].registrations\n",
    "    labels = [label for label in entries.keys() if identity in entries[label]]\n",
    "    assert labels == [\"a\"]\n",
    "    return 0\n",
);

/// Sorted copies of two list ranges compare by element, with the list displayed in the failure message.
const SORTED_RANGES: &str = concat!(
    "def main() -> int:\n",
    "    listed = [5, 4, 3, 2, 1, 6, 7, 8]\n",
    "    assert sorted(listed[3:6])[0] <= sorted(listed[0:3])[2], f\"keys listed per edit: {listed}\"\n",
    "    assert sorted(listed[3:6]) == [1, 2, 6]\n",
    "    return 0\n",
);

/// A text value read by a key it iterates encodes through a loan of the stored text.
const KEYED_TEXT_CODEC: &str = concat!(
    "def main() -> int:\n",
    "    expected: Dict[str, str] = {\"a\": \"x\", \"b\": \"y\"}\n",
    "    for key in sorted([name for name in expected.keys()]):\n",
    "        assert expected[key].encode(\"utf-8\") == key.replace(\"a\", \"x\").replace(\"b\", \"y\").encode(\"utf-8\"), f\"{key} reads another value\"\n",
    "    return 0\n",
);

/// `json_stringify` writes a model through its Serialize derive, a list, a lent text parameter, and literals.
const JSON_TEXT: &str = concat!(
    "from std.serde.json import Serialize\n",
    "\n",
    "@derive(Serialize)\n",
    "model Summary:\n",
    "    pub count: int\n",
    "    pub name: str\n",
    "\n",
    "def describe(label: str) -> str:\n",
    "    values = [1, 2]\n",
    "    return json_stringify(values) + json_stringify(label)\n",
    "\n",
    "def main() -> int:\n",
    "    summary = Summary(count=2, name=\"a\")\n",
    "    assert json_stringify(summary) == \"{\\\"count\\\":2,\\\"name\\\":\\\"a\\\"}\"\n",
    "    assert describe(\"b\") == \"[1,2]\\\"b\\\"\"\n",
    "    assert json_stringify(\"c\") + json_stringify(3) + json_stringify(True) == \"\\\"c\\\"3true\"\n",
    "    return 0\n",
);

/// A list element that is itself a list displays through a loan of the stored element, in an assertion message and an
/// interpolation.
const ELEMENT_DISPLAY: &str = concat!(
    "def main() -> int:\n",
    "    idle: list[list[int]] = [[1], [2, 3]]\n",
    "    assert sum(idle[-1]) == 5, f\"the idle worker still holds {idle[-1]}\"\n",
    "    assert f\"last {idle[-1]}\" == \"last [2, 3]\"\n",
    "    return 0\n",
);

/// C spans own a copy of a lent buffer, report their count and capacity, and finish with their written prefix.
const C_SPANS: &str = concat!(
    "from std.interop import c\n\n",
    "def span_length(data: bytes) -> usize:\n",
    "    source = c.bytes_span(data)\n",
    "    unsafe:\n",
    "        return source.byte_length()\n\n",
    "def finish_bytes(written: int) -> str:\n",
    "    mut buffer = c.mutable_bytes_span(b\"abcd\")\n",
    "    unsafe:\n",
    "        capacity = buffer.byte_capacity()\n",
    "        match buffer.into_bytes(written):\n",
    "            Ok(kept) => return f\"{capacity} {len(kept)} {kept.decode().unwrap_or(\"?\")}\"\n",
    "            Err(error) => return error\n\n",
    "def f32_total() -> f32:\n",
    "    first: f32 = 0.5\n",
    "    second: f32 = 0.25\n",
    "    source = c.f32_span([first, second])\n",
    "    mut target = c.mutable_f32_span([first, second])\n",
    "    unsafe:\n",
    "        assert source.element_count() == 2usize\n",
    "        match target.into_f32s(2):\n",
    "            Ok(values) => return values[0] + values[1]\n",
    "            Err(_) => return 0.0\n\n",
    "def main() -> int:\n",
    "    assert span_length(b\"hello\") == 5usize\n",
    "    assert finish_bytes(2) == \"4 2 ab\"\n",
    "    assert finish_bytes(5) != \"4 5 abcd\"\n",
    "    assert f32_total() == 0.75\n",
    "    return 0\n",
);

/// A generic lookup closed with integer keys compares a lent list's elements with the key. Closed with a model or
/// text, a generic function and a generic model's method are lent the inputs they only read, and the caller keeps
/// them. A generic method's loop items and match payloads are lent where its argument is a model or text, and are
/// values where it is a scalar.
const GENERIC_ELEMENT_COMPARISON: &str = concat!(
    "from std.derives.comparison import Eq\n\n",
    "model Key with Eq:\n",
    "    pub rank: int\n",
    "    pub label: str\n\n",
    "    def __eq__(self, other: Self) -> bool:\n",
    "        return self.rank == other.rank\n\n",
    "model Shelf[K with (Clone, Eq)]:\n",
    "    pub items: list[K]\n",
    "    pub slots: list[Option[K]] = []\n\n",
    "    def holds(self, key: K) -> bool:\n",
    "        for index in range(len(self.items)):\n",
    "            if same(self.items[index], key):\n",
    "                return true\n",
    "        return false\n\n",
    "    def count(self, key: K) -> int:\n",
    "        mut found = 0\n",
    "        for item in self.items:\n",
    "            if item == key:\n",
    "                found += 1\n",
    "        for index in range(len(self.slots)):\n",
    "            match self.slots[index]:\n",
    "                Some(stored) =>\n",
    "                    if stored == key:\n",
    "                        found += 1\n",
    "                None => pass\n",
    "        return found\n\n",
    "def shadowed[K with Eq](visible: list[K], shown: int, key: K) -> bool:\n",
    "    for index in range(shown):\n",
    "        if visible[index] == key:\n",
    "            return true\n",
    "    return false\n\n",
    "def forwarded[K with Eq](visible: list[K], key: K) -> bool:\n",
    "    return shadowed(visible, len(visible), key)\n\n",
    "def same[K with Eq](left: K, right: K) -> bool:\n",
    "    return left == right\n\n",
    "def main() -> int:\n",
    "    assert shadowed([1, 2, 3], 2, 2)\n",
    "    assert not shadowed([1, 2, 3], 2, 3)\n",
    "    assert forwarded([1, 2, 3], 3)\n",
    "    keys = [Key(rank=1, label=\"a\"), Key(rank=2, label=\"b\"), Key(rank=3, label=\"c\")]\n",
    "    probe = Key(rank=2, label=\"probe\")\n",
    "    assert same(keys[1], probe)\n",
    "    shelf = Shelf[Key](items=keys)\n",
    "    assert shelf.holds(probe)\n",
    "    assert not shelf.holds(Key(rank=4, label=\"d\"))\n",
    "    assert probe.label == \"probe\"\n",
    "    name = probe.label + \"!\"\n",
    "    assert same(name, \"probe!\")\n",
    "    assert name == \"probe!\"\n",
    "    marked = Shelf[Key](items=[Key(rank=2, label=\"e\")], slots=[Some(Key(rank=2, label=\"f\")), None])\n",
    "    assert marked.count(probe) == 2\n",
    "    texts = Shelf[str](items=[\"a\", \"b\"], slots=[Some(\"b\"), None])\n",
    "    assert texts.count(\"b\") == 2\n",
    "    numbers = Shelf[int](items=[1, 2], slots=[Some(2), None])\n",
    "    assert numbers.count(2) == 2\n",
    "    return 0\n",
);

/// A generic model visits its items and payloads at every compound element type, handing each to a reader that names
/// its own type parameter differently. A generic function loops over lists of lists and of generic models, and a plain
/// one over rows and tables.
const COMPOUND_READS: &str = concat!(
    "model Bin[T]:\n",
    "    pub items: T\n",
    "    pub rank: int\n\n",
    "def read[E](value: E) -> int:\n",
    "    return 1\n\n",
    "model Stock[K with Clone]:\n",
    "    pub items: list[K]\n",
    "    pub slots: list[Option[K]]\n\n",
    "    def visit(self) -> int:\n",
    "        mut found = 0\n",
    "        for item in self.items:\n",
    "            found += read(item)\n",
    "        for index in range(len(self.slots)):\n",
    "            match self.slots[index]:\n",
    "                Some(stored) => found += read(stored)\n",
    "                None => pass\n",
    "        return found\n\n",
    "def nested[T](rows: list[list[T]], bins: list[Bin[T]]) -> int:\n",
    "    mut found = 0\n",
    "    for row in rows:\n",
    "        for cell in row:\n",
    "            found += read(cell)\n",
    "    for bin in bins:\n",
    "        found += bin.rank + read(bin.items)\n",
    "    return found\n\n",
    "def plain(rows: list[list[int]], tables: list[dict[str, int]], slot: Option[list[int]]) -> int:\n",
    "    mut found = 0\n",
    "    for row in rows:\n",
    "        found += len(row)\n",
    "    for table in tables:\n",
    "        found += len(table)\n",
    "    match slot:\n",
    "        Some(stored) => found += len(stored)\n",
    "        None => pass\n",
    "    return found\n\n",
    "def main() -> int:\n",
    "    assert plain([[1], [2, 3]], [{\"a\": 1}], Some([4, 5])) == 6\n",
    "    assert Stock[list[int]](items=[[1], [2]], slots=[Some([3]), None]).visit() == 3\n",
    "    assert Stock[dict[str, int]](items=[{\"a\": 1}, {\"b\": 2}], slots=[Some({\"c\": 3}), None]).visit() == 3\n",
    "    assert Stock[set[int]](items=[{1}, {2}], slots=[Some({3}), None]).visit() == 3\n",
    "    assert Stock[tuple[int, str]](items=[(1, \"a\"), (2, \"b\")], slots=[Some((3, \"c\")), None]).visit() == 3\n",
    "    bins = [Bin(items=1, rank=1), Bin(items=2, rank=2)]\n",
    "    assert Stock[Bin[int]](items=bins, slots=[Some(Bin(items=3, rank=3)), None]).visit() == 3\n",
    "    assert nested([[\"a\"], [\"b\", \"c\"]], [Bin(items=\"d\", rank=2)]) == 6\n",
    "    assert nested([[[1]], [[2], [3]]], [Bin(items=[4], rank=2)]) == 6\n",
    "    return 0\n",
);

/// A generic lookup closed with integer keys compares a field of a lent list's elements with the key.
const GENERIC_ENTRY_COMPARISON: &str = concat!(
    "model Entry[K with (Clone, Eq), V with Clone]:\n",
    "    pub key: K\n",
    "    pub value: V\n\n",
    "def entry_index[K with (Clone, Eq), V with Clone](entries: list[Entry[K, V]], key: K) -> int:\n",
    "    for index in range(len(entries)):\n",
    "        if entries[index].key == key:\n",
    "            return index\n",
    "    return -1\n\n",
    "def main() -> int:\n",
    "    entries = [Entry(key=1, value=\"a\"), Entry(key=2, value=\"b\")]\n",
    "    assert entry_index(entries, 2) == 1\n",
    "    assert entry_index(entries, 3) == -1\n",
    "    return 0\n",
);

/// A membership test against a list a local borrows from a dictionary is one collection operation.
const LOANED_MEMBERSHIP: &str = concat!(
    "def kept(table: Dict[str, list[str]], digit: str, text: str) -> int:\n",
    "    marks = table[digit]\n",
    "    mut count = 0\n",
    "    for row in text.split(\",\"):\n",
    "        if row[:2] not in marks:\n",
    "            continue\n",
    "        count += 1\n",
    "    return count\n\n",
    "def main() -> int:\n",
    "    mut table: Dict[str, list[str]] = {}\n",
    "    table[\"a\"] = [\"ab\", \"cd\"]\n",
    "    assert kept(table, \"a\", \"abx,zz,cdy\") == 2\n",
    "    return 0\n",
);

/// A function item with a defaulted keyword input passes to a generic callable parameter.
const KEYWORD_CALLBACK: &str = concat!(
    "def render_through[F with Callable[(text: str, /, *, limit: int = ...) -> str]](mut renderer: F) -> str:\n",
    "    return renderer(\"hello\", limit=3)\n\n",
    "def render_default[F with Callable[(text: str, /, *, limit: int = ...) -> str]](mut renderer: F) -> str:\n",
    "    return renderer(\"hello\")\n\n",
    "def slice(text: str, /, *, limit: int = 4) -> str:\n",
    "    return text[:limit]\n\n",
    "def main() -> int:\n",
    "    assert render_through(slice) == \"hel\"\n",
    "    assert render_default(slice) == \"hell\"\n",
    "    return 0\n",
);

/// Slices of stored entries: iterated through a text key, compared through a loop key, and compared from a list
/// element.
const ENTRY_SLICE: &str = concat!(
    "def tail_total(built: Dict[str, list[list[int]]], worker: str) -> int:\n",
    "    mut total = 0\n",
    "    for kept in built[worker][1:]:\n",
    "        total += len(kept)\n",
    "    return total\n\n",
    "def same_heads(fresh: Dict[str, list[str]], after: Dict[str, list[str]]) -> bool:\n",
    "    for owner in fresh.keys():\n",
    "        if fresh[owner][:2] != after[owner][:2]:\n",
    "            return false\n",
    "    return true\n\n",
    "def main() -> int:\n",
    "    built: Dict[str, list[list[int]]] = {\"a\": [[1], [2, 3], [4]]}\n",
    "    assert tail_total(built, \"a\") == 3\n",
    "    rows = [[5, 6, 7], [8]]\n",
    "    assert rows[0][1:] == [6, 7]\n",
    "    fresh: Dict[str, list[str]] = {\"x\": [\"p\", \"q\", \"r\"]}\n",
    "    after: Dict[str, list[str]] = {\"x\": [\"p\", \"q\", \"s\"]}\n",
    "    assert same_heads(fresh, after)\n",
    "    return 0\n",
);

/// A tuple key reaches its probe, insert and read helpers through the declared roster.
#[test]
fn checked_tuple_keys_use_their_declared_helpers() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(TUPLE_KEYS, "tuple-keys")
}

/// An ordering of two lent models calls the authored method with both loans.
#[test]
fn checked_borrowed_models_compare_without_a_copy() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(BORROWED_MODEL_ORDER, "borrowed-model-order")
}

/// A lent scalar payload compares with an owned scalar of its type.
#[test]
fn checked_borrowed_scalar_payloads_compare_by_value() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(BORROWED_OPTION_SCALAR, "borrowed-option-scalar")
}

/// A whole list displays through a loan of its storage.
#[test]
fn checked_displayed_lists_are_lent_to_their_formatter() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(DISPLAYED_LIST, "displayed-list")
}

/// A list literal copies each list field it reads from a model still in use.
#[test]
fn checked_list_literals_copy_their_list_fields() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(FIELD_LIST_LITERAL, "field-list-literal")
}

/// A comprehension reads a dictionary by the text keys it iterates.
#[test]
fn checked_comprehensions_read_dictionaries_by_text_key() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(KEYED_COMPREHENSION, "keyed-comprehension")
}

/// A comprehension compares byte elements of two dictionaries read by the same text key.
#[test]
fn checked_comprehensions_compare_keyed_byte_elements() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(KEYED_BYTE_ELEMENTS, "keyed-byte-elements")
}

/// A projected dictionary lists its keys and tests membership in its values.
#[test]
fn checked_projected_dictionaries_list_their_keys() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(PROJECTED_DICTIONARY_KEYS, "projected-dictionary-keys")
}

/// Sorted list ranges compare by element.
#[test]
fn checked_sorted_ranges_compare_by_element() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(SORTED_RANGES, "sorted-ranges")
}

/// A stored text value encodes through a loan of its storage.
#[test]
fn checked_keyed_text_values_encode_in_place() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(KEYED_TEXT_CODEC, "keyed-text-codec")
}

/// The C span operations declare the copy, length, view and prefix copy lowering selects.
#[test]
fn checked_c_spans_declare_their_buffer_operations() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(C_SPANS, "c-spans")
}

/// A generic comparison of a lent list's element reaches the element through the declared roster, and no instance of
/// the generic method that loops over its items and matches its payloads copies one.
#[test]
fn checked_generic_elements_compare_with_their_key() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(GENERIC_ELEMENT_COMPARISON, "generic-element-comparison")?;
    instances_hold_no_element(GENERIC_ELEMENT_COMPARISON, "    def count(", 3)
}

/// A frame copies no list, dict, set, tuple or generic model it only reads as a loop item or a match payload, whether
/// it is an instance of a generic callable or a plain function.
#[test]
fn checked_frames_lend_the_compound_elements_they_read() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(COMPOUND_READS, "generic-compound-reads")?;
    instances_hold_no_element(COMPOUND_READS, "    def visit(", 5)?;
    instances_hold_no_element(COMPOUND_READS, "def nested[", 2)?;
    instances_hold_no_element(COMPOUND_READS, "def plain(", 1)
}

/// Lower every instance of the callable that `heading` starts and require that none holds a lendable element by value:
/// text, a collection, a tuple, a model or an enum.
fn instances_hold_no_element(source: &str, heading: &str, instances: usize) -> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let plan = super::eager_fixture_plan(directory.path(), source, "program", &[])?;
    let above = source
        .lines()
        .position(|line| line.starts_with(heading))
        .ok_or("missing generic callable")?;
    let line = i64::try_from(above + 1)?;
    let functions = plan
        .functions
        .iter()
        .filter(|function| function.span.line == line)
        .collect::<Vec<_>>();
    assert_eq!(functions.len(), instances, "one instance per element type of {heading}");
    for function in functions {
        for (slot, local) in function.locals.iter().enumerate() {
            assert!(
                !matches!(
                    local.ty,
                    PlanType::Model(..)
                        | PlanType::Enum(..)
                        | PlanType::String
                        | PlanType::List(..)
                        | PlanType::Dict(..)
                        | PlanType::Set(_)
                        | PlanType::Tuple(_)
                ),
                "{} holds an element by value at slot {slot}: {:?}",
                function.name,
                local.ty
            );
        }
    }
    Ok(())
}

/// A generic comparison of an element's field reaches the element through the declared roster.
#[test]
fn checked_generic_entries_compare_with_their_key() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(GENERIC_ENTRY_COMPARISON, "generic-entry-comparison")
}

/// A borrowed list's membership test declares one operation at its site.
#[test]
fn checked_loaned_membership_is_one_operation() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(LOANED_MEMBERSHIP, "loaned-membership")
}

/// A function item with a defaulted keyword input reaches a generic callable parameter.
#[test]
fn checked_keyword_callbacks_reach_generic_parameters() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(KEYWORD_CALLBACK, "keyword-callback")
}

/// A slice of a stored entry declares the entry's loan and the copied selection its consumer reads.
#[test]
fn checked_entry_slices_view_the_stored_list() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(ENTRY_SLICE, "entry-slice")
}

/// `json_stringify` declares the writer its operand's storage selects.
#[test]
fn checked_json_text_declares_its_writer() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(JSON_TEXT, "json-text")
}

/// A displayed list element is lent to its formatter.
#[test]
fn checked_displayed_elements_are_lent_to_their_formatter() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(ELEMENT_DISPLAY, "element-display")
}
