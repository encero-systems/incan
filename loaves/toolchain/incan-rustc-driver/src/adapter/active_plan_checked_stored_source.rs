//! Authored Incan operations for the checked native dependency comparison.

/// Exercise all stored operation families with known checked storage and a typed codec.
pub(super) const SOURCE: &str = r#"from std.collections import Deque
from std.fs import Path
from std.json import JsonValue
from pub::callback_provider import apply_reader, read_next
from path_probe import observe_paths
from std.reflection import (
    ByteView,
    DecimalValue,
    FieldInfo,
    Reconstruct,
    SequenceKind,
    ShapeInfo,
    Source,
    TextView,
    VariantInfo,
    Walk,
    Walker,
)


pub model Child:
    pub value: int


pub model Sample:
    pub scalar: int
    pub rows: list[Child]
    pub optional: Option[int]
    pub nested: Child
    secret: str = "retained"


pub enum Choice:
    Empty
    Item(Child)


pub type Number = newtype int[gt=0]

type Rows = list[Child]
type Maybe = Option[int]
type Pair = tuple[int, Child]
type Flags = set[bool]
type NamedFlags = dict[int, bool]
type Sum = bool | int
type Money = decimal[10, 2]
type Outcome = Result[Child, str]


pub class ProbeWalker with Walker[str]:
    observations: int = 0

    def begin_model(mut self, shape: ShapeInfo) -> Result[None, str]:
        return Ok(None)

    def field[V with Walk](mut self, info: FieldInfo, value: V) -> Result[None, str]:
        return Ok(None)

    def element[V with Walk](mut self, value: V) -> Result[None, str]:
        return Ok(None)

    def some[V with Walk](mut self, value: V) -> Result[None, str]:
        return Ok(None)


    def begin_sequence(mut self, kind: SequenceKind, length: int) -> Result[None, str]:
        return Ok(None)

    def begin_dict(mut self, length: int) -> Result[None, str]:
        return Ok(None)

    def begin_variant(mut self, info: VariantInfo) -> Result[None, str]:
        return Ok(None)

    def member(mut self, spelling: FrozenStr) -> Result[None, str]:
        return Ok(None)

    def integer(mut self, value: i128) -> Result[None, str]:
        return Ok(None)

    def bool(mut self, value: bool) -> Result[None, str]:
        return Ok(None)

    def decimal(mut self, value: DecimalValue) -> Result[None, str]:
        return Ok(None)


    def str(mut self, value: TextView) -> Result[None, str]:
        return Ok(None)

    def bytes(mut self, value: ByteView) -> Result[None, str]:
        return Ok(None)


pub class ProbeSource with Source[str]:
    observations: int = 0

    def bool(mut self) -> Result[bool, str]:
        return Err("end of test input")

    def str(mut self) -> Result[str, str]:
        return Err("end of test input")

    def bytes(mut self) -> Result[bytes, str]:
        return Err("end of test input")

    def integer(mut self) -> Result[i128, str]:
        return Err("end of test input")

    def unsigned(mut self) -> Result[u128, str]:
        return Err("end of test input")

    def float(mut self) -> Result[f64, str]:
        return Err("end of test input")

    def decimal(mut self) -> Result[DecimalValue, str]:
        return Err("end of test input")

    def none(mut self) -> Result[None, str]:
        return Err("end of test input")

    def some[V with Reconstruct](mut self) -> Result[Option[V], str]:
        return Ok(None)

    def begin_sequence(mut self, kind: SequenceKind) -> Result[None, str]:
        return Ok(None)

    def element[V with Reconstruct](mut self) -> Result[Option[V], str]:
        return Ok(None)

    def end_sequence(mut self) -> Result[None, str]:
        return Ok(None)

    def begin_dict(mut self) -> Result[None, str]:
        return Err("end of test input")

    def entry[K with Reconstruct, V with Reconstruct](mut self) -> Result[Option[tuple[K, V]], str]:
        return Err("end of test input")

    def end_dict(mut self) -> Result[None, str]:
        return Err("end of test input")

    def begin_model(mut self, shape: ShapeInfo) -> Result[None, str]:
        return Ok(None)

    def field[V with Reconstruct](mut self, info: FieldInfo) -> Result[Option[V], str]:
        return Ok(None)

    def end_model(mut self) -> Result[None, str]:
        return Ok(None)

    def begin_variant(mut self, shape: ShapeInfo) -> Result[VariantInfo, str]:
        return Err("end of test input")

    def end_variant(mut self) -> Result[None, str]:
        return Err("end of test input")

    def member(mut self) -> Result[FrozenStr, str]:
        return Err("end of test input")

    def reference(mut self, kind: FrozenStr) -> Result[FrozenBytes, str]:
        return Err("end of test input")

    def missing(mut self, info: FieldInfo) -> str:
        return "missing"

    def takes_default(self, info: FieldInfo) -> bool:
        return true

    def invalid(mut self, error: ValidationError) -> str:
        return "invalid"

    def collects(self) -> bool:
        return false

    def collected(self) -> Option[str]:
        return None

    def malformed(mut self, reason: str) -> str:
        return reason

    def numeric_range(mut self, requested_type: FrozenStr) -> str:
        return "range"

    def shape_mismatch(mut self, expected: FrozenStr, actual: FrozenStr) -> str:
        return "shape mismatch"


pub def walk_model(value: Sample, mut walker: ProbeWalker) -> Result[None, str]:
    return value.__walk__(walker)


pub def restore_model(mut source: ProbeSource) -> Result[Sample, str]:
    return Sample.__reconstruct__(source)


def visit_stored[T with Walk](value: T, mut walker: ProbeWalker) -> Result[None, str]:
    return value.__walk__(walker)


def read_stored[T with Reconstruct](mut source: ProbeSource) -> Result[T, str]:
    return T.__reconstruct__(source)


pub def walk_sequence(value: Rows, mut walker: ProbeWalker) -> Result[None, str]:
    return visit_stored[Rows](value, walker)


pub def restore_sequence(mut source: ProbeSource) -> Result[Rows, str]:
    return read_stored[Rows](source)


pub def walk_optional(value: Maybe, mut walker: ProbeWalker) -> Result[None, str]:
    return visit_stored[Maybe](value, walker)


pub def restore_optional(mut source: ProbeSource) -> Result[Maybe, str]:
    return read_stored[Maybe](source)


pub def walk_tuple(value: Pair, mut walker: ProbeWalker) -> Result[None, str]:
    return visit_stored[Pair](value, walker)


pub def restore_tuple(mut source: ProbeSource) -> Result[Pair, str]:
    return read_stored[Pair](source)


pub def walk_set(value: Flags, mut walker: ProbeWalker) -> Result[None, str]:
    return visit_stored[Flags](value, walker)


pub def restore_set(mut source: ProbeSource) -> Result[Flags, str]:
    return read_stored[Flags](source)


pub def walk_dictionary(value: NamedFlags, mut walker: ProbeWalker) -> Result[None, str]:
    return visit_stored[NamedFlags](value, walker)


pub def restore_dictionary(mut source: ProbeSource) -> Result[NamedFlags, str]:
    return read_stored[NamedFlags](source)


pub def walk_enum(value: Choice, mut walker: ProbeWalker) -> Result[None, str]:
    return visit_stored[Choice](value, walker)


pub def restore_enum(mut source: ProbeSource) -> Result[Choice, str]:
    return read_stored[Choice](source)


pub def walk_result(value: Outcome, mut walker: ProbeWalker) -> Result[None, str]:
    return visit_stored[Outcome](value, walker)


pub def restore_result(mut source: ProbeSource) -> Result[Outcome, str]:
    return read_stored[Outcome](source)


pub def walk_union(value: Sum, mut walker: ProbeWalker) -> Result[None, str]:
    return visit_stored[Sum](value, walker)


pub def restore_union(mut source: ProbeSource) -> Result[Sum, str]:
    return read_stored[Sum](source)


pub def walk_newtype(value: Number, mut walker: ProbeWalker) -> Result[None, str]:
    return visit_stored[Number](value, walker)


pub def restore_newtype(mut source: ProbeSource) -> Result[Number, str]:
    return read_stored[Number](source)


pub def walk_scalar(value: bool, mut walker: ProbeWalker) -> Result[None, str]:
    return visit_stored[bool](value, walker)


pub def restore_scalar(mut source: ProbeSource) -> Result[bool, str]:
    return read_stored[bool](source)


pub def walk_decimal(value: Money, mut walker: ProbeWalker) -> Result[None, str]:
    return visit_stored[Money](value, walker)


pub def restore_decimal(mut source: ProbeSource) -> Result[Money, str]:
    return read_stored[Money](source)


pub def walk_frozen(value: FrozenList[int], mut walker: ProbeWalker) -> Result[None, str]:
    return visit_stored[FrozenList[int]](value, walker)


pub def walk_frozen_set(value: FrozenSet[int], mut walker: ProbeWalker) -> Result[None, str]:
    return visit_stored[FrozenSet[int]](value, walker)


pub def walk_frozen_dict(value: FrozenDict[int, bool], mut walker: ProbeWalker) -> Result[None, str]:
    return visit_stored[FrozenDict[int, bool]](value, walker)


pub def walk_text(value: str, mut walker: ProbeWalker) -> Result[None, str]:
    return visit_stored[str](value, walker)


pub def restore_text(mut source: ProbeSource) -> Result[str, str]:
    return read_stored[str](source)


pub def walk_bytes(value: bytes, mut walker: ProbeWalker) -> Result[None, str]:
    return visit_stored[bytes](value, walker)


pub def restore_bytes(mut source: ProbeSource) -> Result[bytes, str]:
    return read_stored[bytes](source)


pub def walk_frozen_text(value: FrozenStr, mut walker: ProbeWalker) -> Result[None, str]:
    return visit_stored[FrozenStr](value, walker)


pub def walk_frozen_bytes(value: FrozenBytes, mut walker: ProbeWalker) -> Result[None, str]:
    return visit_stored[FrozenBytes](value, walker)


pub def report_shape() -> ShapeInfo:
    return Sample.__shape__()


pub model CallbackRegistration:
    pub callback: Option[Callable[() -> int]]


def available_callback() -> int:
    return 17


pub def register_callback() -> CallbackRegistration:
    pending = Some(available_callback)
    return CallbackRegistration(callback=pending)


pub model LookupTables:
    pub files: dict[str, dict[str, str]]


pub def has_entry(tables: LookupTables, file: str, entry: str) -> bool:
    return file in tables.files and entry in tables.files[file]


pub def nested_default(tables: LookupTables, file: str, entry: str) -> str:
    return tables.files[file].get(entry, "")


pub def nested_optional(tables: LookupTables, file: str, entry: str) -> Option[str]:
    return tables.files[file].get(entry)


pub def nested_keys(tables: LookupTables, file: str) -> list[str]:
    return tables.files[file].keys()


pub def nested_values(tables: LookupTables, file: str) -> list[str]:
    return tables.files[file].values()


pub def append_entries(current: list[int], tables: dict[str, list[int]], file: str) -> list[int]:
    return current + tables[file]


const STORED_NAMES: FrozenDict[str, str] = {"primary": "value"}


pub def read_frozen_name(name: str) -> str:
    if STORED_NAMES.contains_key(name):
        return "picked: " + STORED_NAMES[name]
    return ""


pub model LookupKey:
    pub label: str


pub model LookupEntry:
    pub key: LookupKey


pub def list_indexed_fields(entries: Borrowed[Dict[str, LookupEntry]], name: str) -> list[LookupKey]:
    return [entries[name].key]


def maybe_workspace(path: Path) -> Result[Option[tuple[Path, Dict[str, str]]], str]:
    return Ok(Some((path.clone(), {"scope": "workspace"})))


pub def retain_workspace(path: Path) -> Result[Option[tuple[Path, Dict[str, str]]], str]:
    found = maybe_workspace(path)?
    if found is not None:
        return Ok(found)
    return Ok(None)


pub def optional_path_argument(source: Path, store: Path, trace: Path) -> bool:
    _ = source.parent()
    observed = observe_paths(source, store, trace=trace)
    _ = source.parent()
    _ = trace.parent()
    return observed


pub def linked_inferred_shared_callback(root: int) -> int:
    return apply_reader(root, read_next)


def apply_local_reader(root: int, read: Callable[(int) -> int]) -> int:
    return read(root)


def read_local(root: int) -> int:
    return root + 2


pub def local_inferred_shared_callback(root: int) -> int:
    return apply_local_reader(root, read_local)


pub def retained_json_objects(references: dict[str, dict[str, JsonValue]]) -> dict[str, JsonValue]:
    return {key: JsonValue.object(references[key]) for key in references.keys()}


pub def measured_dictionary_entry(rows: Borrowed[dict[str, list[Child]]], key: str) -> int:
    entries = rows[key]
    mut count = len(entries)
    for entry in entries:
        count += entry.value
    return count


pub def nested_length(rows: Owned[list[list[int]]]) -> int:
    return len(rows[1])


pub def checks_stage_membership(waves: Owned[list[list[str]]]) -> bool:
    return "vocab" not in waves[0] and "system" in waves[0]


pub model RememberedChild:
    pub label: str
    pub source: Path


static remembered_children: list[RememberedChild] = []


pub def remember_child(value: RememberedChild) -> None:
    remembered_children.append(value)


pub def remembered_labels() -> list[str]:
    mut labels: list[str] = []
    for child in remembered_children:
        labels.append(child.label)
    remembered_children = []
    return labels


pub def remembered_slice(limit: int) -> list[RememberedChild]:
    return remembered_children[0:limit]


pub model RememberedLabels:
    pub entries: Deque[str] = Deque.from_iter([])


pub def default_label_queue() -> RememberedLabels:
    return RememberedLabels()


static remembered_label_by_id: dict[int, str] = {}


def combine_labels(first: str, second: str) -> str:
    return first + second


pub def combine_labels_from_cells(first: int, second: int) -> str:
    return combine_labels(remembered_label_by_id[first], remembered_label_by_id[second])


pub def display_carrier(status: Option[i32]) -> str:
    return f"status={status}"


pub def display_path_text(path: Path) -> str:
    return f"path={path.0}"


const FROZEN_REPLACEMENT_SOURCE: str = "return 2"


pub def replace_frozen_text() -> str:
    return FROZEN_REPLACEMENT_SOURCE.replace("2", "4")


pub def square_root(value: float) -> float:
    return value.sqrt()


def count_default_flags(flags: Dict[str, bool] = {}) -> int:
    return len(flags)


pub def selected_function_default() -> int:
    return count_default_flags()


pub model DefaultValues:
    pub value: int

    pub def count(self, values: list[u16] = []) -> int:
        return self.value + len(values)


pub def selected_method_default(input: DefaultValues) -> int:
    return input.count()
"#;

/// Name the optional Path input through a sibling Loaf module, as the ordinary Oven project does.
pub(super) const PATH_PROBE: &str = r#"from std.fs import Path


pub def observe_paths(source: Path, store: Path, trace: Option[Path] = None) -> bool:
    _ = source.parent()
    _ = store.parent()
    if let Some(directory) = trace:
        _ = directory.parent()
        return True
    return False
"#;

/// A linked Loaf that lends an inferred shared callable from the consumer's frame.
pub(super) const CALLBACK_PROVIDER: &str = r#"pub def apply_reader(root: int, read: Callable[(int) -> int]) -> int:
    return read(root)


pub def read_next(root: int) -> int:
    return root + 1
"#;
