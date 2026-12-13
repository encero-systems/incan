//! Native runtime layout declarations shared with the checked frame provider.

use incan_lowering::{
    CheckedDeclarationAttempt, NamespaceBodyDemand, PreparedOrdinaryFrames, RecordedLayouts, RuntimeInputs,
    SourceInputs,
};
use incan_mir_plan_native::{PlanType, TupleElement, fold_native_product};
use incan_semantics_core::body_ir::{LoafCallable, RuntimeCallableBinding};

use super::{CheckedUnitSpool, check_fixture_for, eager_fixture_plan_for};

/// Select runtime carrier layouts and a compiled facade's forwarding ABI before opening checked bodies.
#[test]
fn governed_zip_layouts_are_declared_before_checked_frame_demand() -> Result<(), Box<dyn std::error::Error>> {
    let source = concat!(
        "pub model Pairs[Left, Right]:\n    left: Left\n    right: Right\n\n",
        "pub def paired(value: Pairs[int, str]) -> Pairs[int, str]:\n    return value\n",
    );
    let mut module = check_fixture_for(source, Some("incan_native_runtime"))?;
    let result = module
        .bodies
        .iter()
        .find(|body| body.name == "paired")
        .and_then(|body| body.canonical.clone())
        .ok_or("missing checked zip result declaration")?;
    module.runtime_callable_bindings.push(RuntimeCallableBinding {
        path: "incan_native_runtime::zip_lists".into(),
        canonical: result,
    });
    let directory = tempfile::tempdir()?;
    let file = directory.path().join("lease.incn");
    let inputs = SourceInputs {
        sources: vec![source.to_owned()],
        files: vec![file.to_str().ok_or("invalid zip fixture path")?.to_owned()],
        ..Default::default()
    };
    let (checked, tables) = PreparedOrdinaryFrames::prepare(std::slice::from_ref(&module), inputs, 0, "library")?;
    let [zip] = tables.zip_carriers.as_slice() else {
        return Err("the checked native declaration omitted the exact zip carrier".into());
    };
    assert_eq!(zip.left, TupleElement::Int);
    assert_eq!(zip.right, TupleElement::String);
    assert!(matches!(zip.target, PlanType::Model(..)));
    assert!(checked.owners().any(|name| name.contains("paired")));
    let placed = eager_fixture_plan_for(directory.path(), source, "library", &[], module)?;
    assert_eq!(tables.zip_carriers, placed.zip_carriers);
    compare_compiled_runtime_frame(directory.path())?;
    compare_checked_collection_access(directory.path())?;
    compare_runtime_declaration_continuation(directory.path())
}

/// Verify that checked collection declarations match lowering after the executable moves into its lease.
fn compare_checked_collection_access(directory: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    use std::sync::Arc;

    const SOURCE: &str = concat!(
        "@derive(Clone, PartialEq)\npub model Snapshot:\n    pub values: List[int]\n\n",
        "@derive(Clone)\npub model SnapshotOwner:\n    pub entries: Dict[int, bool]\n\n",
        "pub def copy_projected(owner: SnapshotOwner) -> Dict[int, bool]:\n    return owner.entries.clone()\n\n",
        "pub def copy_whole_map(values: Dict[int, bool]) -> Dict[int, bool]:\n    return values.clone()\n",
        "pub def has_snapshot_value(value: Snapshot, item: int) -> bool:\n    return item in value.values\n",
        "pub def reserve_snapshot_values(mut snapshot: Snapshot, count: int) -> None:\n",
        "    snapshot.values.reserve(count)\n    snapshot.values.reserve_exact(count)\n",
        "pub def reserve_nested_snapshot_values(mut snapshots: Dict[int, Snapshot], key: int, count: int) -> None:\n",
        "    snapshots[key].values.reserve_exact(count)\n",
        "@derive(Clone)\npub model SnapshotPacket:\n    pub value: Snapshot\n",
        "pub def extract_snapshot(wrapped: Result[SnapshotPacket, str]) -> Result[Snapshot, str]:\n",
        "    return wrapped.map((packet) => packet.value)\n",
        "pub def copy_dictionary_values(value: Snapshot) -> Dict[str, Snapshot]:\n",
        "    return {\"first\": value, \"second\": value}\n",
        "pub def compare_snapshot_loans(left: List[Snapshot], right: List[Snapshot], index: int) -> bool:\n",
        "    first = left[index]\n    second = right[index]\n    return first != second\n",
        "pub def compare_indexed_vectors(left: Dict[int, List[int]], right: Dict[int, List[int]], key: int) -> bool:\n",
        "    return left[key] == right[key]\n",
        "def compare_indexed_generic[T with (Clone, Eq)](items: List[T], value: T, index: int) -> bool:\n",
        "    return items[index] == value\n",
        "pub def compare_indexed_text(items: List[str], value: str, index: int) -> bool:\n",
        "    return compare_indexed_generic(items, value, index)\n",
        "pub def check_sequence_flags(flags: List[bool], index: int) -> bool:\n",
        "    if flags[index]:\n        return True\n    assert flags[index + 1]\n    return False\n",
        "pub def require_present(value: Option[int], result: Result[int, str]) -> int:\n",
        "    assert value is Some(found)\n    assert result is Ok(n), \"result\"\n    return found + n\n",
        "pub def require_absent(value: Option[int], result: Result[str, int]) -> int:\n",
        "    assert value is None\n    assert result is Err(n), \"error\"\n    return n\n",
        "def fail_assertion() -> None:\n    assert False\n",
        "pub def require_raise() -> None:\n    assert fail_assertion() raises AssertionError, \"test\"\n",
        "pub def gather_indexed_rows(values: List[Snapshot], index: int) -> List[Snapshot]:\n",
        "    mut kept: List[Snapshot] = []\n    kept = [values[index]]\n    return kept\n",
        "def count_default_pairs(pairs: List[tuple[str, str]] = []) -> int:\n    return len(pairs)\n",
        "pub def count_lent_pairs(pairs: List[tuple[str, str]]) -> int:\n    return count_default_pairs(pairs)\n",
        "@derive(Clone)\npub class IndexedCounter:\n    pub ticks: int\n",
        "    pub def replace(mut self, value: int) -> None:\n        self.ticks = value\n",
        "pub def replace_list_entry(mut counters: List[IndexedCounter], index: int, value: int) -> None:\n",
        "    counters[index].ticks = value\n",
        "pub def replace_dictionary_entry(mut counters: Dict[int, IndexedCounter], key: int, value: int) -> None:\n",
        "    counters[key].ticks = value\n",
        "pub def replace_nested_entry(mut rows: List[List[int]], row: int, column: int, value: int) -> None:\n",
        "    rows[row][column] = value\n",
        "pub def update_indexed_counter(mut counters: List[IndexedCounter], index: int, value: int) -> None:\n",
        "    counters[index].replace(value)\n",
        "pub def copy_whole_optional(value: Option[Snapshot]) -> Option[Snapshot]:\n    return value.clone()\n",
        "def owned_optional_count(value: Option[Snapshot]) -> int:\n",
        "    match value:\n        Some(selected) => return len(selected.values)\n        None => return 0\n",
        "pub def borrowed_optional_count(value: Borrowed[Snapshot]) -> int:\n",
        "    return owned_optional_count(Some(value))\n",
        "def observe_snapshot_presence(value: Option[Snapshot]) -> bool:\n    return value is not None\n",
        "pub def lend_converted_optional(value: Borrowed[Snapshot]) -> bool:\n",
        "    return observe_snapshot_presence(Some(value))\n",
        "pub trait SnapshotCopy with Clone:\n    def copied(self) -> Self:\n        return self\n",
        "@derive(Clone)\npub model RelayedSnapshot with SnapshotCopy:\n    pub age: int\n",
        "pub def relay_snapshot(value: RelayedSnapshot) -> RelayedSnapshot:\n    return value.copied()\n",
        "pub def copy_field_loan(value: Snapshot) -> List[int]:\n",
        "    mut selected: List[int] = []\n",
        "    if len(value.values) > 0:\n        selected = value.values\n",
        "    assert len(value.values) >= 0\n    return selected\n",
        "pub def copy_indexed(owners: List[SnapshotOwner], index: int) -> Dict[int, bool]:\n",
        "    return owners[index].entries.clone()\n\n",
        "pub def copy_dictionary_list(owners: Dict[int, List[Snapshot]], index: int) -> List[Snapshot]:\n",
        "    return owners[index].clone()\n",
        "pub def append_nested_vector(mut rows: Dict[int, Snapshot], index: int, value: int) -> None:\n",
        "    rows[index].values.append(value)\n",
        "pub def extend_nested_vector(mut values: List[Snapshot], owners: Dict[int, List[Snapshot]], index: int) -> None:\n",
        "    values.extend(owners[index])\n",
        "pub def sum_items(items: List[int]) -> int:\n",
        "    mut total = 0\n    for item in items:\n        total += item\n    return total\n\n",
        "pub def count_projected_items(rows: Dict[int, Snapshot], key: int) -> int:\n",
        "    mut total = 0\n    for item in rows[key].values:\n        total += item\n    return total\n",
        "pub def count_selected_items(rows: Dict[int, List[Snapshot]], key: int) -> int:\n",
        "    mut total = 0\n    for item in rows[key]:\n        total += len(item.values)\n    return total\n",
        "pub def sum_sliced_items(items: List[int], start: int) -> int:\n",
        "    mut total = 0\n    for item in items[start:]:\n        total += item\n    return total\n",
        "pub def update_selected_counters(mut rows: Dict[int, List[IndexedCounter]], key: int) -> None:\n",
        "    for item in rows[key]:\n        item.ticks = item.ticks + 1\n",
        "pub enum CursorPayload:\n    Rows(List[Snapshot])\n    Empty\n\n",
        "pub def lengths(payload: Borrowed[CursorPayload]) -> List[int]:\n",
        "    match payload:\n",
        "        CursorPayload.Rows(rows) => return [len(row.values) for row in rows]\n",
        "        CursorPayload.Empty => return []\n\n",
        "async def delayed_increment(value: int) -> int:\n    return value + 1\n\n",
        "pub async def await_local(value: int) -> int:\n    return await delayed_increment(value)\n\n",
        "pub def numeric_text(text: str) -> float:\n",
        "    if bool(text):\n        return float(text) + float(abs(int(\"4\")))\n    return 0.0\n\n",
        "pub def scalar_truth(pos: int, amount: float, valid: bool) -> bool:\n",
        "    return bool(pos) and bool(amount) and bool(valid)\n\n",
        "pub def divide_and_mod(value: int, divisor: int) -> int:\n",
        "    return (value // divisor) + (value % divisor)\n\n",
        "pub def exact_remainder(value: u16, divisor: u16) -> u16:\n    return value % divisor\n\n",
        "pub def clamp_numeric(value: u16) -> u8:\n    return value.saturating_resize[u8]()\n",
        "pub def try_numeric(value: int) -> Option[u32]:\n    return value.try_resize[u32]()\n",
        "pub def actual_extrema(items: List[int]) -> int:\n    return min(items) + max(items)\n",
        "pub def repeated_bytes(value: u8, count: int) -> bytes:\n    return list.repeat(value, count)\n",
        "pub def filled_range(count: int) -> List[int]:\n    return [0 for _ in range(count)]\n",
        "pub def equal_tagged_flags(value: bool) -> bool:\n",
        "    observed = Some(value)\n    return observed == Some(True)\n",
        "pub def allocated_bytes(enabled: bool) -> int:\n",
        "    mut value: bytes = b\"\"\n    if enabled:\n        value = b\"ok\"\n    return len(value)\n",
        "pub model GenericReader:\n    pub tag: int\n",
        "    pub def read[T](self, value: T) -> T:\n        return value\n",
        "    pub def keep[Callback](self, callback: Callback) -> Callback:\n",
        "        return callback\n",
        "pub def apply_generic_reader(reader: GenericReader, value: u16) -> u16:\n",
        "    return reader.read[u16](value)\n",
        "pub def captured_generic_reader(reader: GenericReader, offset: int) -> int:\n",
        "    transform: Callable[(int) -> int] = (value) => value + offset\n",
        "    selected = reader.keep(transform)\n",
        "    return selected(3)\n",
        "pub class Batch[Item]:\n    pub items: List[Item]\n",
        "    @staticmethod\n    pub def gather(items: List[Item]) -> Self:\n",
        "        return Batch(items=items)\n",
        "pub def associated_batch(value: u16) -> Batch[u16]:\n",
        "    return Batch.gather([value])\n",
        "pub def fraction_power(base: float, exponent: int) -> float:\n    return base ** exponent\n\n",
        "pub def spread_list(values: List[int]) -> List[int]:\n    return [1, *values, 2]\n\n",
        "pub def spread_set(values: List[int]) -> Set[int]:\n    return set(values)\n\n",
        "pub def spread_dict(values: Dict[int, bool]) -> Dict[int, bool]:\n    return {1: True, **values}\n\n",
        "pub def enumerate_text() -> int:\n    return len(enumerate(\"éa\"))\n\n",
        "pub def enumerate_bytes() -> int:\n    return len(enumerate(b\"ab\"))\n\n",
        "pub def enumerate_numbers(values: List[u16]) -> int:\n    return len(enumerate(values))\n\n",
        "pub model IndexedLabel:\n    pub name: str\n\n",
        "pub model IndexedEntry:\n    pub label: str\n\n",
        "pub def indexed_model_field(items: Dict[int, IndexedLabel], code: int) -> IndexedEntry:\n",
        "    return IndexedEntry(label=items[code].name)\n\n",
        "pub def indexed_local_field(items: Dict[int, IndexedEntry], code: int) -> str:\n",
        "    label = items[code].label\n    return label\n\n",
        "@derive(Clone)\npub model SnapshotIndex:\n    pub snapshot: Snapshot\n\n",
        "pub def indexed_comparison(items: Dict[int, SnapshotIndex], code: int, expected: Snapshot) -> bool:\n",
        "    return items[code].snapshot == expected\n\n",
        "pub def indexed_item_differs(items: Dict[int, Snapshot], code: int, expected: Snapshot) -> bool:\n",
        "    return items[code] != expected\n\n",
        "pub model TupleProjection:\n    pub address: (int, str)\n",
        "pub def matches_tuple(first: TupleProjection, second: (int, str)) -> bool:\n",
        "    return first.address == second\n",
        "pub def nested_index(groups: List[List[Snapshot]], row: int, col: int) -> Snapshot:\n",
        "    selected = groups[row][col]\n    return selected\n\n",
        "pub model DiagnosticFields:\n    pub keys: List[str]\n\n",
        "pub model RegistryFields:\n    pub entries: Dict[str, int]\n",
        "pub def has_new_registry(value: RegistryFields, incoming: Dict[str, int]) -> bool:\n",
        "    return value.entries != incoming\n\n",
        "pub def different_bytes(left: bytes, right: bytes) -> bool:\n    return left != right\n",
        "def owned_snapshot_count(value: Snapshot) -> int:\n    return len(value.values)\n",
        "pub def narrowed_union(value: Union[Snapshot, int]) -> int:\n",
        "    if isinstance(value, Snapshot):\n        return owned_snapshot_count(value)\n    return 0\n",
        "def wrap_snapshot(values: List[int]) -> Option[Snapshot]:\n    return Some(Snapshot(values=values))\n",
        "pub def narrowed_option(values: List[int]) -> int:\n",
        "    optional = wrap_snapshot(values)\n",
        "    if optional is not None:\n        return owned_snapshot_count(optional)\n    return 0\n",
        "pub enum SnapshotMessage:\n    Stored(Snapshot)\n",
        "pub def retained_payload(value: Snapshot) -> SnapshotMessage:\n",
        "    result = SnapshotMessage.Stored(value)\n    assert len(value.values) >= 0\n    return result\n",
        "pub def retained_tuple(value: Snapshot) -> tuple[int, List[int]]:\n    return (3, value.values)\n",
        "pub def indexed_tuple_label(values: Dict[int, tuple[str, str]], key: int) -> str:\n",
        "    return values[key][0]\n",
        "pub def copy_tuple_slot(values: tuple[Snapshot, Dict[int, bool]]) -> Snapshot:\n",
        "    mut selected = Snapshot(values=[])\n    selected = values[0]\n    return selected\n",
        "@derive(Clone)\npub model SnapshotEnvelope:\n    pub inner: Snapshot\n",
        "pub def copy_pattern_tail(value: Option[SnapshotEnvelope]) -> Snapshot:\n",
        "    chosen = match value:\n",
        "        Some(owner) => owner.inner\n        None => Snapshot(values=[])\n",
        "    return chosen\n",
        "pub def retained_tuple_member(values: List[tuple[int, Snapshot]]) -> Snapshot:\n",
        "    for key, value in values:\n        return value\n    return Snapshot(values=[])\n",
        "pub model SnapshotCursor:\n    items: List[Snapshot]\n    offset: int\n",
        "    pub def next_copy(mut self) -> Option[Snapshot]:\n",
        "        if self.offset >= len(self.items):\n            return None\n",
        "        value = self.items[self.offset]\n        self.offset += 1\n        return Some(value)\n",
        "pub def byte_slice_count(data: bytes) -> int:\n    return len(data.as_slice())\n",
        "pub const BAKED_PAIR: FrozenList[tuple[str, str]] = [(\"a\", \"b\")]\n",
        "pub def baked_pair_count() -> int:\n    mut count = 0\n",
        "    for left, right in BAKED_PAIR:\n        count += len(left) + len(right)\n    return count\n",
        "def observe_optional(value: Option[Snapshot]) -> int:\n",
        "    match value:\n        Some(_) => return 1\n        None => return 0\n",
        "pub def observe_narrowed(values: List[int]) -> int:\n",
        "    value = wrap_snapshot(values)\n    if value is not None:\n        return observe_optional(value)\n    return 0\n",
        "pub def checkpoint_reads(text: str, passes: int) -> str:\n",
        "    mut result = \"\"\n    for index in range(passes):\n        if index < text.len():\n",
        "            result += text[index] + text[index:index + 1]\n",
        "    return result\n",
        "pub def checkpoint_view(parts: List[str], passes: int) -> str:\n",
        "    text = parts[0]\n    mut result = \"\"\n",
        "    for index in range(passes):\n        if text[index] == \"-\":\n",
        "            result = text[:index]\n            break\n",
        "    return result\n",
        "pub def whitespace_parts(text: str) -> List[str]:\n    return text.split_whitespace()\n",
        "pub model DefaultInventory:\n    pub entries: Dict[str, bool] = {}\n",
        "pub def default_inventory() -> DefaultInventory:\n    return DefaultInventory()\n",
        "def named_source(value: int) -> int:\n    return value\n",
        "pub def named_callback(value: int) -> int:\n    callback = named_source\n    return callback(value)\n",
        "def apply_named(callback: Callable[(int) -> int], value: int) -> int:\n    return callback(value)\n",
        "pub def forward_named(value: int) -> int:\n    return apply_named(named_source, value)\n",
        "pub model CallbackSource:\n    pub transform: Callable[(int) -> int]\n",
        "pub def forward_projected(source: CallbackSource, value: int) -> int:\n",
        "    if value > 0:\n        return apply_named(source.transform, value)\n    return value\n",
        "pub def forward_scoped(value: int, offset: int) -> int:\n",
        "    if value > 0:\n        return apply_named((item) => item + offset, value)\n    return value\n",
        "pub def scoped_error_context(labels: List[str], source: Result[int, str]) -> Result[int, str]:\n",
        "    for label in labels:\n        return source.map_err((reason) => f\"{label}: {reason}\")\n",
        "    return Ok(0)\n",
        "pub def call_snapshot(callback: Callable[(Snapshot) -> int], value: Snapshot) -> int:\n",
        "    result = callback(value)\n    assert len(value.values) >= 0\n    return result\n",
        "def observe_vector(items: Borrowed[List[u8]]) -> int:\n    return len(items)\n",
        "pub def indexed_observation(items: Dict[str, List[u8]], key: str) -> int:\n",
        "    return observe_vector(items[key])\n",
        "pub def append_indexed(mut values: Dict[str, List[int]], key: str) -> None:\n    values[key].append(6)\n",
        "pub def append_from_dictionary(mut output: List[Snapshot], values: Dict[int, Snapshot], key: int) -> None:\n",
        "    output.append(values[key])\n",
        "pub def collect_views(items: List[Snapshot]) -> List[Snapshot]:\n",
        "    mut result: List[Snapshot] = []\n",
        "    for item in items:\n        result.append(item)\n    return result\n",
        "pub const FROZEN_VALUES: FrozenList[int] = [1, 2]\n",
        "const FROZEN_PAYLOAD: bytes = b\"abc\"\n",
        "pub def frozen_lengths() -> int:\n    return len(FROZEN_VALUES) + len(FROZEN_PAYLOAD)\n",
        "const FROZEN_NAMES: FrozenList[str] = [\"first\", \"second\"]\n",
        "pub def contains_frozen_name(name: str) -> bool:\n    return name in FROZEN_NAMES\n",
        "pub def frozen_value(index: int) -> int:\n    return FROZEN_VALUES[index]\n",
        "pub def unpack_snapshot(items: List[tuple[Snapshot, int]], index: int) -> int:\n",
        "    selected, tag = items[index]\n    return len(selected.values) + tag\n",
        "pub def indexed_option_matches(items: List[Option[int]], index: int) -> bool:\n",
        "    match items[index]:\n        Some(_) => return True\n        None => return False\n",
        "pub model MatchEntry:\n    pub name: Option[str]\n",
        "pub def indexed_named_match(items: Dict[str, MatchEntry], key: str) -> int:\n",
        "    match items[key].name:\n        Some(name) => return len(name)\n        None => return 0\n",
        "pub def indexed_named_list_match(items: List[MatchEntry], index: int) -> int:\n",
        "    match items[index].name:\n        Some(name) => return len(name)\n        None => return 0\n",
        "pub def returned_union_bytes(value: Union[bytes, int]) -> bytes:\n",
        "    match value:\n        bytes(raw) => return raw\n        int(_) => return b\"\"\n",
        "pub def format_diagnostic_fields(value: DiagnosticFields) -> str:\n    return f\"missing {value.keys}\"\n\n",
        "pub def format_whole_values(values: List[int]) -> str:\n    return f\"{values}\"\n\n",
        "pub def match_map(result: Result[Dict[int, str], bool]) -> int:\n    mut count = 0\n",
        "    match result:\n        Ok(entries) =>\n            count = len(entries)\n        Err(_) => pass\n",
        "    if result.is_ok():\n        return count\n    return 0\n\n",
        "pub def retain_snapshot(items: List[Snapshot]) -> Snapshot:\n",
        "    for owned_snapshot in items:\n        return owned_snapshot\n    return Snapshot(values=[])\n\n",
        "pub def result_list(flags: List[bool]) -> Result[List[bool], str]:\n    return Ok(flags)\n\n",
        "pub def option_list(texts: List[str]) -> Option[List[str]]:\n    return Some(texts)\n\n",
        "pub def error_list(weights: List[float]) -> Result[int, List[float]]:\n    return Err(weights)\n\n",
        "pub def set_item(mut items: Dict[str, int], key: str, value: int) -> None:\n",
        "    items[key] = value\n\n",
        "pub def dictionary_bytes(keys: List[str]) -> Dict[str, bytes]:\n",
        "    mut values: Dict[str, bytes] = {}\n",
        "    for key in keys:\n        values[key] = b\"\\x00\"\n    return values\n",
        "pub def new_items(key: str) -> Dict[str, int]:\n",
        "    return {key: 1}\n\n",
        "pub def copy_items(mut target: Snapshot, items: List[int]) -> int:\n",
        "    target.values = items\n    target.values.append(0)\n    return len(items)\n\n",
        "pub def sum_snapshot(input: Snapshot) -> int:\n",
        "    mut total = 0\n    for value in input.values:\n        total += value\n    return total\n\n",
        "pub def first_item(input: Snapshot) -> int:\n    return input.values[0]\n\n",
        "pub def first_items(input: Snapshot) -> List[int]:\n    return input.values[:1] + [0]\n",
        "\npub def own_items(items: List[int]) -> Snapshot:\n    return Snapshot(values=items)\n\n",
        "pub def local_items() -> int:\n    items = [1, 2]\n    return sum_items(items)\n\n",
        "pub def split_pair(value: str) -> List[str]:\n    return value.split(\",\")\n\n",
        "pub def split_words(value: str) -> List[str]:\n    return value.split()\n\n",
        "pub def count_characters(value: str) -> int:\n",
        "    mut count = 0\n    for character in value:\n        if character != \" \":\n            count += 1\n",
        "    return count\n\n",
        "model Counter:\n    value: int\n\n",
        "    def current(self) -> int:\n        return self.value\n\n",
        "static COUNTER: Counter = Counter(value=3)\n\n",
        "model TextState:\n    value: str\n",
        "static TEXT_STATE: TextState = TextState(value=\"\")\n\n",
        "pub def guarded_text_matches(value: str) -> bool:\n    return TEXT_STATE.value == value\n",
        "pub def guarded_text_differs() -> bool:\n    return \"other\" != TEXT_STATE.value\n\n",
        "pub def guarded_value() -> int:\n    return COUNTER.current()\n",
        "\nmodel CounterRoot:\n    pub counter: Counter\n",
        "static COUNTER_ROOT: CounterRoot = CounterRoot(counter=Counter(value=8))\n",
        "pub def guarded_projected_model(enabled: bool) -> int:\n",
        "    if enabled:\n        return COUNTER_ROOT.counter.current()\n    return 0\n",
        "\nenum Level(str):\n    LOW = \"low\"\n    HIGH = \"high\"\n",
        "    pub def rank(self) -> int:\n        return 2\n",
        "\n@derive(Clone)\nmodel Settings:\n    pub level: Level\n",
        "static SETTINGS: Settings = Settings(level=Level.HIGH)\n",
        "pub def guarded_projected_enum() -> int:\n    return SETTINGS.level.rank()\n",
        "def selected_settings(settings: Settings) -> int:\n    return settings.level.rank()\n",
        "pub def snapshot_settings() -> int:\n    return selected_settings(SETTINGS)\n",
        "pub def replace_settings(level: Result[Level, bool]) -> None:\n    SETTINGS.level = Level.LOW\n",
        "    match level:\n        Ok(selected) => SETTINGS.level = selected\n        Err(_) => pass\n",
        "model GuardInventory:\n    pub entries: Dict[str, int]\n",
        "static GUARD_INVENTORY: GuardInventory = GuardInventory(entries={\"abc\": 4})\n",
        "pub def guarded_inventory(key: str) -> int:\n",
        "    if key in GUARD_INVENTORY.entries:\n        return GUARD_INVENTORY.entries.get(key, 0)\n",
        "    return GUARD_INVENTORY.entries.get(key).unwrap_or(0)\n",
        "static GUARD_VALUES: Dict[str, int] = {\"abc\": 4}\n",
        "pub def guarded_entry(key: str) -> Option[int]:\n    return Some(GUARD_VALUES[key])\n",
        "pub def guarded_value_count() -> int:\n    return len(GUARD_VALUES)\n",
        "\nclass Slot[T]:\n    pub value: T\n\n",
        "    pub def current(self) -> T:\n        return self.value\n\n",
        "static SLOT: Slot[int] = Slot(value=7)\n",
        "static SLOT_VALUE: int = SLOT.current()\n\n",
        "pub def guarded_slot() -> int:\n    return SLOT_VALUE\n",
        "\npub def selected_snapshot(value: Option[Snapshot]) -> Snapshot:\n",
        "    return value.unwrap_or(Snapshot(values=[]))\n",
        "pub def match_nested_snapshot(traced: Option[Snapshot], enabled: Option[int]) -> int:\n",
        "    match (traced, enabled):\n        (Some(selected), Some(value)) => return len(selected.values) + value\n",
        "        _ => return 0\n",
        "\npub def different(left: Snapshot, right: Snapshot) -> bool:\n    return left != right\n",
        "\npub def sort_values(values: List[int]) -> List[int]:\n    return sorted(values)\n",
        "\npub def sum_values(values: List[int]) -> int:\n    return sum(values)\n",
        "\npub const NAMES: FrozenList[str] = [\"one\", \"two\"]\n",
        "\npub def frozen_count() -> int:\n    mut count = 0\n    for name in NAMES:\n        count += len(name)\n",
        "    return count\n",
        "\npub def sorted_frozen_names() -> List[str]:\n    return sorted(NAMES)\n",
        "\ndef own_generic[T](value: T) -> T:\n    return value\n",
        "\npub def copy_snapshot(value: Snapshot) -> Snapshot:\n    result = own_generic(value)\n",
        "    assert len(value.values) >= 0\n    return result\n",
        "\npub def choose_snapshot(value: Union[Snapshot, int], bias: int = 1) -> int:\n",
        "    if isinstance(value, Snapshot):\n        return bias\n    return 0\n",
        "\npub def send_snapshot(value: Snapshot) -> int:\n    result = choose_snapshot(value)\n",
        "    assert len(value.values) >= 0\n    return result\n",
        "\npub def sum_nested(items: List[List[int]], index: int) -> int:\n    return sum_items(items[index])\n",
        "\n@derive(Clone)\npub model Label:\n    pub value: str\n",
        "\n    pub def size(self) -> int:\n        return len(self.value)\n",
        "\n    pub def measure(self, item: Borrowed[Snapshot]) -> int:\n        return len(item.values)\n",
        "\npub def indexed_receiver(labels: Dict[int, Label], key: int) -> int:\n",
        "    return labels[key].size()\n",
        "\npub def lent_receiver(labels: Dict[int, Label], key: int) -> int:\n",
        "    label = labels[key]\n    return label.size()\n",
        "\npub def indexed_method(label: Label, entries: Dict[int, Snapshot], key: int) -> int:\n",
        "    return label.measure(entries[key])\n",
        "\npub def label_error(result: Result[int, str], label: Label) -> Result[int, str]:\n",
        "    return result.map_err((error) => f\"{label.value}/{error}\")\n",
        "\npub def label_nested(result: Result[int, str], label: Label) -> Result[int, str]:\n",
        "    for item in [0]:\n        if item == 0:\n",
        "            return result.map_err((error) => f\"{label.value}/{error}\")\n",
        "    return result\n",
        "\npub def label_slice(label: Label) -> str:\n    return label.value[0:2]\n",
        "\npub def label_index(label: Label) -> str:\n    return label.value[0]\n",
        "\npub def read_snapshot(entries: Dict[str, Snapshot], key: str) -> int:\n",
        "    let item: Borrowed[Snapshot] = entries[key]\n    return len(item.values)\n",
        "\npub def add_entry(mut entries: Dict[str, int], key: str) -> None:\n",
        "    mut item = entries[key]\n    item += 1\n",
        "\npub const BAKED_TEXT: FrozenStr = \"label\"\n",
        "\npub const BAKED_BYTES: FrozenBytes = b\"payload\"\n",
        "\npub def encode_label(text: str) -> bytes:\n    return text.encode()\n",
        "\npub def encode_baked() -> bytes:\n    return BAKED_TEXT.encode()\n",
        "\npub def decode_text(value: bytes) -> str:\n",
        "    return value.decode(\"utf-8\", \"replace\").unwrap_or(\"\")\n",
        "\npub def decode_baked() -> str:\n    return BAKED_BYTES.decode().unwrap_or(\"\")\n",
        "\npub def describe_decode(value: bytes) -> str:\n    match value.decode():\n",
        "        Ok(text) => return text\n        Err(error) => return f\"invalid text: {error}\"\n",
        "\n@derive(Clone)\npub type CounterName = newtype str:\n",
        "    def from_underlying(name: str) -> Result[Self, ValidationError]:\n",
        "        return Ok(CounterName(name))\n",
        "pub def counter_initial(name: CounterName) -> str:\n    return name.0[0]\n",
        "pub def literal_text_length() -> int:\n    return len(\"text\")\n",
        "pub def join_tail(text: str) -> str:\n    return \"-\".join(text.split(\"-\")[1:])\n",
        "\npub model CounterConfig:\n    pub name: CounterName\n",
        "\npub def configure_counter(name: str) -> CounterConfig:\n    return CounterConfig(name=name)\n",
    );
    let mut module = check_fixture_for(SOURCE, Some("proof"))?;
    let demands = incan_lowering::namespace_nominal_frames(&module);
    let checkpoint_view = module
        .bodies
        .iter()
        .find(|body| body.name == "checkpoint_view")
        .ok_or("missing borrowed text checkpoint fixture")?;
    let checkpoint_demand = demands
        .iter()
        .find(|frame| frame.owner == checkpoint_view.direct_call_id.path())
        .ok_or("missing borrowed text checkpoint demands")?;
    assert!(
        checkpoint_demand
            .demands
            .runtime_calls
            .iter()
            .any(|call| { call.path == "incan_native_runtime::slice_text_cached" && call.local.is_some() }),
        "checked frame omitted the borrowed text slice's cache: {}",
        checkpoint_view.render_snapshot()
    );
    let length = demands
        .iter()
        .find(|frame| frame.canonical.declaration_name == "literal_text_length")
        .ok_or("missing literal text length demands")?;
    assert!(
        length
            .demands
            .runtime_calls
            .iter()
            .any(|call| call.path == "incan_native_runtime::length_text")
    );
    let join = demands
        .iter()
        .find(|frame| frame.canonical.declaration_name == "join_tail")
        .ok_or("missing sliced text join demands")?;
    assert!(
        join.demands
            .runtime_calls
            .iter()
            .any(|call| call.path == "incan_native_runtime::join_text")
    );
    use incan_frontend::typechecker::executable_frames::nominal_planning::{
        decode_nominal_frames, encode_nominal_frames,
    };
    for demand in &demands {
        let bytes = encode_nominal_frames(std::slice::from_ref(demand))
            .map_err(|why| format!("encode nominal frame {}: {why}\n{:?}", demand.owner, demand.demands))?;
        let decoded =
            decode_nominal_frames(&bytes).map_err(|why| format!("decode nominal frame {}: {why}", demand.owner))?;
        assert_eq!(decoded.as_slice(), std::slice::from_ref(demand));
    }
    use incan_semantics_core::body_ir::FormatStyle;
    use internal_models_native::namespace_nominal_records::{CheckedComparison, StaticCollectionOperation};
    for (name, operation) in [
        (
            "guarded_text_matches",
            StaticCollectionOperation::Format(FormatStyle::Display),
        ),
        (
            "guarded_text_differs",
            StaticCollectionOperation::TextComparison(CheckedComparison::Unequal),
        ),
    ] {
        let source = module
            .bodies
            .iter()
            .find(|body| body.name == name)
            .ok_or("missing guarded comparison fixture")?;
        let facts = demands
            .iter()
            .find(|frame| frame.owner == source.direct_call_id.path())
            .ok_or("missing guarded comparison demands")?;
        assert!(
            facts
                .demands
                .static_collections
                .iter()
                .any(|read| read.operation == operation),
            "checked frame did not retain {operation:?}: {}",
            source.render_snapshot()
        );
    }
    let encoded = encode_nominal_frames(&demands).map_err(|why| format!("encode nominal frames: {why}"))?;
    assert_eq!(
        decode_nominal_frames(&encoded).map_err(|why| format!("decode nominal frames: {why}"))?,
        demands
    );
    compare_isolated_declaration_facts(demands)?;

    let placed = eager_fixture_plan_for(directory, SOURCE, "library", &[], module.clone())?;
    let file = directory.join("lease.incn");
    let mut layouts = RecordedLayouts::default();
    let lease = CheckedUnitSpool::issue(directory, &mut layouts, std::slice::from_mut(&mut module))?
        .ok_or("missing checked collection caller's spool")?;
    let _spool = lease.install(directory, &mut layouts)?;
    let inputs = SourceInputs {
        sources: vec![SOURCE.into()],
        files: vec![file.to_str().ok_or("invalid collection fixture path")?.to_owned()],
        recorded_layouts: Arc::new(layouts),
        ..Default::default()
    };
    let (checked, tables) = PreparedOrdinaryFrames::prepare(&[module], inputs, 0, "library")?;
    let default_dictionary = placed
        .externals
        .iter()
        .find(|external| {
            external.path == "incan_native_runtime::empty_dict"
                && external.type_arguments == [PlanType::String, PlanType::Bool]
        })
        .ok_or("positioned fixture did not construct the default dictionary")?;
    assert!(tables.externals.contains(default_dictionary));
    let generic_line = SOURCE
        .lines()
        .position(|line| line.contains("pub def read[T]"))
        .ok_or("fixture has no generic method")?;
    let generic_line = i64::try_from(generic_line)? + 1;
    let generic_method = placed
        .functions
        .iter()
        .find(|function| function.span.line == generic_line && function.return_type == PlanType::U16)
        .ok_or("positioned fixture did not close the generic method")?;
    assert!(checked.owners().any(|owner| owner == generic_method.name));
    let callable_line = SOURCE
        .lines()
        .position(|line| line.contains("pub def keep[Callback]"))
        .ok_or("fixture has no generic callable input method")?;
    let callable_line = i64::try_from(callable_line)? + 1;
    let callable_method = placed
        .functions
        .iter()
        .find(|function| function.span.line == callable_line && matches!(function.return_type, PlanType::Closure(_)))
        .ok_or("positioned fixture did not close the owned callable method")?;
    assert!(checked.owners().any(|owner| owner == callable_method.name));
    for path in [
        "[]::len",
        "[]::to_vec",
        "incan_native_runtime::get_list",
        "incan_native_runtime::append_list",
        "incan_native_runtime::slice_list_view",
        "incan_native_runtime::concat_list",
        "incan_std_primitives::collections::list_get",
        "incan_native_runtime::empty_dict",
        "incan_native_runtime::clone_text",
        "incan_native_runtime::insert_dict",
        "incan_native_runtime::split_text",
        "incan_native_runtime::split_default_text",
        "incan_native_runtime::text_items",
        "core::clone::Clone::clone",
        "incan_native_runtime::unequal_model",
        "incan_native_runtime::unequal_dict",
        "incan_native_runtime::unequal_list",
        "incan_std_primitives::num::saturating_resize",
        "incan_std_primitives::num::try_resize",
        "incan_native_runtime::minimum_int",
        "incan_native_runtime::maximum_int",
        "incan_native_runtime::repeat_list",
        "incan_native_runtime::register_callable_name",
        "incan_native_runtime::sorted_list",
        "incan_native_runtime::sum_int",
        "incan_native_runtime::frozen_list_text_items",
        "incan_native_runtime::index_text_cached",
        "incan_native_runtime::slice_text_cached",
        "incan_native_runtime::length_text_cached",
        "incan_native_runtime::split_whitespace_text",
        "incan_native_runtime::slice_text",
        "incan_std_primitives::strings::str_index",
        "incan_std_primitives::collections::dict_get_with_key_text",
        "incan_native_runtime::borrow_mut_dict_with_key_text",
        "incan_native_runtime::borrow_list_mut",
        "incan_native_runtime::validate_encoder_label",
        "incan_stdlib_primitives::encode_utf8",
        "incan_stdlib_primitives::encode_frozen_utf8",
        "incan_native_runtime::decode_replacement_policy",
        "incan_native_runtime::invalid_decoder_options",
        "incan_stdlib_primitives::copy_frozen_bytes",
        "incan_stdlib_primitives::decode_utf8",
        "incan_native_runtime::invalid_utf8_error",
        "incan_native_runtime::format_validation_error",
        "incan_native_runtime::checked_newtype_field_result",
        "incan_native_runtime::parse_int",
        "incan_native_runtime::parse_float",
        "incan_native_runtime::absolute_int",
        "incan_native_runtime::truth_int",
        "incan_native_runtime::truth_float",
        "incan_native_runtime::truth_bool",
        "incan_native_runtime::truth_text",
        "incan_std_primitives::num::py_floor_div_i64",
        "incan_std_primitives::num::py_mod_i64",
        "incan_native_runtime::py_mod_u16",
        "f64::powf",
        "incan_native_runtime::extend_list",
        "incan_native_runtime::extend_list_set",
        "incan_native_runtime::extend_dict",
        "incan_native_runtime::enumerate_text",
        "incan_native_runtime::enumerate_bytes",
        "incan_native_runtime::enumerate_list",
    ] {
        let expected = placed
            .externals
            .iter()
            .find(|external| external.path == path)
            .ok_or_else(|| format!("fixture did not lower {path}"))?;
        assert!(
            tables.externals.contains(expected),
            "missing checked declaration {expected:?}; selected declarations for the same path: {:?}",
            tables
                .externals
                .iter()
                .filter(|external| external.path == path)
                .collect::<Vec<_>>(),
        );
    }
    let indexed_method_read = placed
        .externals
        .iter()
        .find(|external| {
            external.path == "incan_std_primitives::collections::dict_get_with_key_text"
                && external.type_arguments.first() == Some(&incan_mir_plan_native::PlanType::Int)
        })
        .ok_or("fixture did not lower the integer-key method argument")?;
    assert!(tables.externals.contains(indexed_method_read));
    for source in ["IndexedEntry(label=items[code].name)", "label = items[code].label"] {
        let line = SOURCE
            .lines()
            .position(|line| line.contains(source))
            .ok_or("missing checked indexed field fixture")?;
        let line = i64::try_from(line)? + 1;
        let declaration = placed
            .externals
            .iter()
            .find(|external| {
                external.path == "incan_std_primitives::collections::dict_get_with_key_text"
                    && external.span.line == line
            })
            .ok_or_else(|| format!("{source} did not borrow its dictionary element"))?;
        assert!(tables.externals.contains(declaration));
    }
    let projected_collection_clone = placed
        .externals
        .iter()
        .find(|external| {
            external.path == "core::clone::Clone::clone"
                && matches!(
                    external.type_arguments.as_slice(),
                    [incan_mir_plan_native::PlanType::Dict(..)]
                )
        })
        .ok_or("fixture did not clone a projected dictionary")?;
    assert!(tables.externals.contains(projected_collection_clone));
    let indexed_clone_line = SOURCE
        .lines()
        .position(|line| line.contains("owners[index].entries.clone()"))
        .ok_or("missing selected indexed Clone fixture")?;
    let indexed_clone_line = i64::try_from(indexed_clone_line)? + 1;
    for path in [
        "incan_std_primitives::collections::list_get",
        "incan_native_runtime::clone_dict",
    ] {
        let expected = placed
            .externals
            .iter()
            .find(|external| external.path == path && external.span.line == indexed_clone_line)
            .ok_or_else(|| format!("fixture did not materialize {path} at its indexed Clone"))?;
        assert!(tables.externals.contains(expected));
    }
    let active_payload = placed
        .externals
        .iter()
        .find(|external| {
            external.path == "incan_native_runtime::clone_dict"
                && external.type_arguments
                    == [
                        incan_mir_plan_native::PlanType::Int,
                        incan_mir_plan_native::PlanType::String,
                    ]
        })
        .ok_or("fixture did not copy the matched Result dictionary")?;
    assert!(tables.externals.contains(active_payload));
    for (source, element) in [
        ("return Ok(flags)", incan_mir_plan_native::PlanType::Bool),
        ("return Some(texts)", incan_mir_plan_native::PlanType::String),
        ("return Err(weights)", incan_mir_plan_native::PlanType::Float),
    ] {
        let line = SOURCE
            .lines()
            .position(|line| line.contains(source))
            .ok_or("missing carrier fixture")?;
        let line = i64::try_from(line)? + 1;
        let declaration = placed
            .externals
            .iter()
            .find(|external| {
                external.path == "[]::to_vec"
                    && external.type_arguments == [element.clone()]
                    && external.span.line == line
            })
            .ok_or_else(|| format!("{source} did not materialize the lent slice"))?;
        assert!(tables.externals.contains(declaration));
    }
    let guards: Vec<_> = placed
        .functions
        .iter()
        .flat_map(|function| function.native_uses())
        .filter_map(|effect| match effect {
            incan_mir_plan_native::NativeBodyUse::Call(callee)
                if matches!(callee.kind, incan_mir_plan_native::CalleeKind::StaticMethod(..)) =>
            {
                Some(&callee.kind)
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        guards.len(),
        12,
        "fixture did not lower its direct, projected, exclusive, collection, and observation static guards"
    );
    let signatures = (0..checked.owners().len())
        .map(|position| checked.signature(position))
        .collect::<Result<Vec<_>, _>>()?;
    for observer in placed
        .functions
        .iter()
        .filter(|function| function.name.contains("__incan_static_observation"))
    {
        assert!(
            signatures.iter().any(|signature| signature.name == observer.name),
            "missing checked observer {}",
            observer.name
        );
    }
    let writers = placed
        .functions
        .iter()
        .filter(|function| function.name.contains("__incan_static_write"))
        .collect::<Vec<_>>();
    assert_eq!(
        writers.len(),
        2,
        "fixture did not lower both guarded field replacements"
    );
    for writer in writers {
        assert!(signatures.iter().any(|signature| signature.name == writer.name));
    }
    let field_display = incan_mir_plan_native::CalleeKind::FormatValue(
        incan_mir_plan_native::PlanType::ListRef(incan_mir_plan_native::ListLeaf::Str, 1),
        true,
    );
    assert!(
        placed
            .functions
            .iter()
            .flat_map(|function| function.native_uses())
            .any(|used| {
                matches!(used, incan_mir_plan_native::NativeBodyUse::Call(callee) if callee.kind == field_display)
            })
    );
    assert!(signatures.iter().any(|signature| {
        signature
            .native_effects
            .iter()
            .any(|declared| declared.kind == field_display)
    }));
    let value_display = incan_mir_plan_native::CalleeKind::FormatValue(
        incan_mir_plan_native::PlanType::List(incan_mir_plan_native::ListLeaf::Int, 1),
        true,
    );
    assert!(
        placed
            .functions
            .iter()
            .flat_map(|function| function.native_uses())
            .any(|used| {
                matches!(used, incan_mir_plan_native::NativeBodyUse::Call(callee) if callee.kind == value_display)
            })
    );
    assert!(signatures.iter().any(|signature| {
        signature
            .native_effects
            .iter()
            .any(|declared| declared.kind == value_display)
    }));
    let snapshot_line = SOURCE
        .lines()
        .position(|line| line.contains("return selected_settings(SETTINGS)"))
        .ok_or("missing selected static snapshot fixture")?;
    let snapshot_line = i64::try_from(snapshot_line)? + 1;
    let snapshot = placed
        .functions
        .iter()
        .flat_map(|function| function.native_uses())
        .find_map(|effect| match effect {
            incan_mir_plan_native::NativeBodyUse::Call(callee)
                if matches!(callee.kind, incan_mir_plan_native::CalleeKind::StaticLoad(_))
                    && callee.span.line == snapshot_line =>
            {
                Some(&callee.kind)
            }
            _ => None,
        })
        .ok_or("fixture did not select a whole static snapshot")?;
    assert!(signatures.iter().any(|signature| {
        signature
            .native_effects
            .iter()
            .any(|declared| &declared.kind == snapshot && declared.span.line == snapshot_line)
    }));
    let helpers = placed
        .functions
        .iter()
        .filter(|function| function.name.starts_with("__incan_closure_"))
        .collect::<Vec<_>>();
    assert_eq!(
        helpers.len(),
        11,
        "expected five checked evaluator and constructor pairs and one capture-free evaluator"
    );
    for helper in helpers {
        assert!(
            checked.owners().any(|owner| owner == helper.name),
            "checked declaration omitted a callback helper"
        );
    }
    let mut scoped_adapters = 0;
    for helper in &placed.functions {
        if (helper.name.starts_with("__incan_pointer_closure_")
            || helper.name.starts_with("__incan_borrowed_callable_"))
            && helper.name.contains("_then_s")
        {
            assert!(checked.owners().any(|owner| owner == helper.name));
            scoped_adapters += 1;
        }
    }
    assert!(
        scoped_adapters >= 3,
        "missing projected pointer or scoped callback adapters"
    );
    for call in [
        "return wrapped.map((packet) => packet.value)",
        "own_generic(value)",
        "choose_snapshot(value)",
        "for owned_snapshot in items",
        "match (traced, enabled)",
        "selected, tag = items[index]",
    ] {
        let line = SOURCE
            .lines()
            .position(|line| line.contains(call))
            .ok_or_else(|| format!("fixture has no call site for {call}"))?;
        let call_line = i64::try_from(line)? + 1;
        let copied = placed
            .functions
            .iter()
            .flat_map(|function| function.native_uses())
            .find_map(|effect| match effect {
                incan_mir_plan_native::NativeBodyUse::Call(callee)
                    if matches!(callee.kind, incan_mir_plan_native::CalleeKind::CloneModel(..))
                        && callee.span.line == call_line =>
                {
                    Some(&callee.kind)
                }
                _ => None,
            })
            .ok_or_else(|| format!("{call} did not copy the live Snapshot argument"))?;
        assert!(
            signatures.iter().any(|signature| signature
                .native_effects
                .iter()
                .any(|effect| &effect.kind == copied && effect.span.line == call_line)),
            "checked source boundary omitted the copy at {call}"
        );
    }
    for guard in guards {
        assert!(
            signatures
                .iter()
                .any(|signature| signature.native_effects.iter().any(|effect| &effect.kind == guard)),
            "checked declaration omitted a computed static guard"
        );
        if let incan_mir_plan_native::CalleeKind::StaticMethod(_, method) = guard {
            assert!(
                checked.owners().any(|owner| owner == method),
                "guard's exact source method was not declared"
            );
            if method.contains("__incan_static_projection") {
                let expected = placed
                    .functions
                    .iter()
                    .find(|function| function.name == *method)
                    .ok_or("positioned lowering omitted the guarded field forwarder")?;
                let signature = signatures
                    .iter()
                    .find(|signature| signature.name == method)
                    .ok_or("checked declaration omitted the guarded field forwarder")?;
                assert_eq!(signature.parameters, &expected.parameters);
                assert_eq!(signature.return_type, &expected.return_type);
            }
        }
    }
    Ok(())
}

/// A newly resolved native facade extends the preserved declaration authority before its checked body opens.
fn compare_runtime_declaration_continuation(directory: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    use std::sync::Arc;

    const SOURCE: &str = "pub def report(value: int) -> None:\n    print(value)\n";
    const FORMAT: &str = "incan_native_runtime::format_int";
    const FACADE: &str = "incan_native_runtime::println_text";
    let mut module = check_fixture_for(SOURCE, Some("proof"))?;
    module
        .runtime_binding_scopes
        .push(("incan_native_runtime".into(), vec![FORMAT.into()]));
    let file = directory.join("lease.incn");
    let mut layouts = RecordedLayouts::default();
    let lease = CheckedUnitSpool::issue(directory, &mut layouts, std::slice::from_mut(&mut module))?
        .ok_or("missing continued runtime caller's checked spool")?;
    let _spool = lease.install(directory, &mut layouts)?;
    let inputs = SourceInputs {
        sources: vec![SOURCE.into()],
        files: vec![file.to_str().ok_or("invalid continued runtime source path")?.to_owned()],
        recorded_layouts: Arc::new(layouts),
        ..Default::default()
    };
    let before = PreparedOrdinaryFrames::start(std::slice::from_ref(&module), inputs.clone(), 0, "library")?;
    let CheckedDeclarationAttempt::NeedsRuntime(continuation, requests) = before else {
        return Err("checked declaration attempt failed to suspend on its unresolved facade".into());
    };
    assert_eq!(
        requests.iter().map(|request| request.path.as_str()).collect::<Vec<_>>(),
        [FACADE]
    );
    module.runtime_binding_scopes[0].1.push(FACADE.into());
    let modules = [module];
    let resumed = continuation.resume(&RuntimeInputs {
        modules: &modules,
        sources: &inputs.sources,
        files: &inputs.files,
        selected: Some(&[0]),
        entry: 0,
        kind: "library",
        package_versions: &inputs.package_versions,
        dependency_diagnostics: &inputs.dependency_diagnostics,
    })?;
    let CheckedDeclarationAttempt::Ready(resumed) = resumed else {
        return Err("checked declaration attempt repeated the resolved facade request".into());
    };
    let (fresh, fresh_tables) = PreparedOrdinaryFrames::prepare(&modules, inputs, 0, "library")?;
    assert!(resumed.0.owners().eq(fresh.owners()));
    assert_eq!(resumed.0.body_input(0)?, fresh.body_input(0)?);
    assert_eq!(resumed.1.externals, fresh_tables.externals);
    Ok(())
}

/// Match a borrowed runtime adapter and the checked caller it rewrites against the ordinary placed products.
fn compare_compiled_runtime_frame(directory: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    use std::sync::Arc;

    const SOURCE: &str = "pub def report(value: int) -> None:\n    print(value)\n";
    const FACADE: &str = "incan_native_runtime::println_text";
    let runtime_source = "pub def forward(value: Borrowed[str]) -> None:\n    pass\n";
    let producer = check_fixture_for(runtime_source, Some("incan_native_runtime"))?;
    let frame = producer.bodies.into_iter().find(|frame| frame.name == "forward");
    let linked = frame
        .and_then(|frame| LoafCallable::from_owned_frame(Box::new(frame)))
        .ok_or("missing compiled runtime frame declaration")?;
    let target = linked.item.clone();
    let mut module = check_fixture_for(SOURCE, Some("proof"))?;
    module.runtime_callable_bindings.push(RuntimeCallableBinding {
        path: FACADE.into(),
        canonical: linked.canonical.clone(),
    });
    module.loaf_callables.push(linked);
    let placed = eager_fixture_plan_for(directory, SOURCE, "library", &[], module.clone())?;
    let file = directory.join("lease.incn");
    let mut layouts = RecordedLayouts::default();
    let lease = CheckedUnitSpool::issue(directory, &mut layouts, std::slice::from_mut(&mut module))?
        .ok_or("missing runtime caller's checked spool")?;
    let _spool = lease.install(directory, &mut layouts)?;
    let inputs = SourceInputs {
        sources: vec![SOURCE.into()],
        files: vec![file.to_str().ok_or("invalid runtime caller source path")?.to_owned()],
        recorded_layouts: Arc::new(layouts),
        ..Default::default()
    };
    let (mut checked, tables) = PreparedOrdinaryFrames::prepare(&[module], inputs, 0, "library")?;
    assert_eq!(tables.externals, placed.externals);
    assert!(tables.externals.iter().any(|external| external.path == target));
    assert!(tables.externals.iter().all(|external| external.path != FACADE));
    assert!(checked.owners().any(|owner| owner.ends_with("__runtime_frame")));
    assert!(
        checked
            .owners()
            .eq(placed.functions.iter().map(|frame| frame.name.as_str()))
    );
    for (position, expected) in placed.functions.iter().enumerate() {
        assert!(checked.body_input(position)?.is_some());
        let (function, mut externals, instances, helpers) = checked.lower(
            position,
            NamespaceBodyDemand::OrdinaryFrame {
                page_miss: "declared runtime fixture",
            },
        )?;
        assert!(instances.is_empty() && helpers.is_empty());
        let product = fold_native_product(function, &mut externals, tables.source_enums)?;
        assert_eq!(&*product, &**expected);
    }
    Ok(())
}

/// Staging transfers only the selected module, and a failed write preserves its original executable.
#[test]
fn checked_spool_retains_its_source_on_staging_failure() -> Result<(), Box<dyn std::error::Error>> {
    use incan_lowering::RecordedLayouts;

    use super::{CheckedUnitSpool, SOURCE, check_fixture};

    let mut module = check_fixture(SOURCE)?;
    let mut layouts = RecordedLayouts::default();
    let authored: Vec<_> = module
        .executable_roles()
        .map(|(frame, _)| frame.block.stmts.len())
        .collect();
    let directory = tempfile::tempdir()?;
    let absent = directory.path().join("uncreated");
    assert!(CheckedUnitSpool::issue(&absent, &mut layouts, std::slice::from_mut(&mut module)).is_err());
    assert!(
        module
            .executable_roles()
            .map(|(frame, _)| frame.block.stmts.len())
            .eq(authored.iter().copied())
    );
    let mut retained = check_fixture(SOURCE)?;
    let modules = [&mut module, &mut retained];
    let lease = CheckedUnitSpool::issue(directory.path(), &mut layouts, modules.into_iter().take(1))?
        .ok_or("checked archive has no selected module")?;
    let _reader = lease.install(directory.path(), &mut layouts)?;
    assert!(module.executable_roles().all(|(frame, _)| frame.block.stmts.is_empty()));
    assert!(
        retained
            .executable_roles()
            .map(|(frame, _)| frame.block.stmts.len())
            .eq(authored)
    );
    Ok(())
}
/// Round-trip a checked collection loan and a native record constructor with isolated declaration facts.
fn compare_isolated_declaration_facts(
    frames: Vec<internal_models_native::namespace_nominal_records::NominalFrameFacts>,
) -> Result<(), String> {
    use incan_frontend::typechecker::executable_frames::nominal_planning::{
        decode_nominal_frames, encode_nominal_frames,
    };
    use internal_models_native::namespace_nominal_records::{
        CheckedCollectionMethod, CheckedOperandAccess, CheckedTextInput, CollectionCallFacts, CollectionCallKind,
        CollectionMethodFacts, ExternalUseOrder, FrameDemandFacts, NativeCallFacts, NativeOperandFacts,
    };
    let mut frame = frames
        .into_iter()
        .find(|frame| frame.local_count != 0)
        .ok_or("checked fixture has no declared local")?;
    // The projected operand adds the storage identity of a checked dereference.
    frame.demands = FrameDemandFacts::default();
    frame.demands.collection_calls.push(CollectionCallFacts {
        kind: CollectionCallKind::Method(CollectionMethodFacts {
            fields: Vec::new(),
            receiver_index: None,
            receiver_path: None,
            method: CheckedCollectionMethod::List(incan_lang::lang::surface::list_methods::ListMethodId::Append),
            inputs: vec![CheckedTextInput::Other],
            projected_inputs: vec![NativeOperandFacts {
                parameter: 0,
                value: CheckedTextInput::Local { slot: 0, clone: true },
                fields: Vec::new(),
                access: CheckedOperandAccess::Direct,
                indexed_field: Vec::new(),
                payload_steps: Vec::new(),
            }],
            result: None,
        }),
        local: 0,
        start: 0,
        text_literal: None,
    });
    frame.demands.external_order.push(ExternalUseOrder::Collection);
    frame.demands.collection_calls.push(CollectionCallFacts {
        kind: CollectionCallKind::ProjectedReturn(NativeOperandFacts {
            parameter: 0,
            value: CheckedTextInput::Local { slot: 0, clone: true },
            fields: Vec::new(),
            access: CheckedOperandAccess::Direct,
            indexed_field: Vec::new(),
            payload_steps: Vec::new(),
        }),
        local: 0,
        start: 0,
        text_literal: None,
    });
    frame.demands.external_order.push(ExternalUseOrder::Collection);
    let encoded = encode_nominal_frames(std::slice::from_ref(&frame))?;
    assert_eq!(
        decode_nominal_frames(&encoded)?.as_slice(),
        std::slice::from_ref(&frame)
    );

    let target = incan_semantics_core::body_ir::rust_item_identity("fixture::CheckedRecord")
        .ok_or("checked fixture lacks a Rust record identity")?;
    // Keep the frame's checked local roster and select the constructor wire version with its sole demand.
    frame.demands = FrameDemandFacts::default();
    frame.demands.native_calls.push(NativeCallFacts {
        target,
        arguments: Vec::new(),
        receiver: None,
        trait_arguments: None,
        future_site: None,
        result: Some(0),
        operands: vec![NativeOperandFacts {
            parameter: 0,
            value: CheckedTextInput::Local { slot: 0, clone: true },
            fields: Vec::new(),
            access: Default::default(),
            indexed_field: Vec::new(),
            payload_steps: Vec::new(),
        }],
        defaults: Vec::new(),
        native_constructor: true,
        start: 0,
    });
    frame.demands.external_order.push(ExternalUseOrder::Native);
    let encoded = encode_nominal_frames(std::slice::from_ref(&frame))?;
    assert!(encoded.starts_with(b"NSNT\x43"));
    assert_eq!(
        decode_nominal_frames(&encoded)?.as_slice(),
        std::slice::from_ref(&frame)
    );
    frame.demands.native_calls[0].receiver = Some(0);
    let encoded = encode_nominal_frames(&[frame])?;
    assert_eq!(
        decode_nominal_frames(&encoded).err().as_deref(),
        Some("invalid namespace native record constructor")
    );
    Ok(())
}
