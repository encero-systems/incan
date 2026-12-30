//! Compare real program outputs from independent native sessions on the same sealed checked source.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use incan_driver::unit::{UnitDescription, UnitKind};
use incan_mir_plan_native::{CalleeKind, PlanType, TerminatorKind};

use super::source_check::check_fixture_with_loaves;
use super::{issue_fixture, issue_fixture_archive, prepare_frames};
use crate::adapter::CompilationSession;
use crate::adapter::active_plan::checked_frames::CheckedNativeRoster;
use crate::adapter::compilation_session::NativePlacement;
use crate::adapter::tests::{describe_native_fixture, native_fixture_home};

#[path = "partial_presets_tests.rs"]
mod partial_presets;

const FIXTURE: &str = "INCAN_CHECKED_NATIVE_PROGRAM_FIXTURE";
const CASE: &str = "adapter::active_plan::checked_source_tests::program_tests::checked_native_program_matches_independent_native_sessions";
const EXECUTABLE: &str = "checked_program";
const INITIAL: &str =
    "def answer(value: int) -> int:\n    return value + 7\n\ndef main() -> int:\n    return answer(1)\n";
const BODY_EDIT: &str =
    "def answer(value: int) -> int:\n    return value + 8\n\ndef main() -> int:\n    return answer(1)\n";
const SIGNATURE_EDIT: &str = concat!(
    "def answer(value: int, extra: int) -> int:\n    return value + extra + 7\n\n",
    "def main() -> int:\n    return answer(1, 1)\n",
);
const FROZEN_READS: &str = concat!(
    "const NUMBERS: FrozenDict[int, bool] = {1: true, 2: false}\n",
    "const NAMES: FrozenDict[str, bool] = {\"one\": true, \"two\": false}\n",
    "const LABELS: FrozenDict[bytes, bool] = {b\"one\": true, b\"two\": false}\n",
    "const POINTS: FrozenDict[tuple[str, int], int] = {(\"a\", 1): 7}\n",
    "const DATA: FrozenList[FrozenBytes] = [b\"one\", b\"four\"]\n",
    "const VALUES: FrozenSet[bytes] = {b\"a\", b\"b\"}\n\n",
    "const INTS: FrozenSet[int] = {1, 2}\n",
    "const LIST: FrozenList[int] = [3]\n\n",
    "def measured(values: FrozenList[FrozenBytes], index: int) -> int:\n",
    "    return len(values[index])\n\n",
    "def main() -> int:\n",
    "    numbers = (key for key in NUMBERS)\n",
    "    names = (name for name in NAMES)\n",
    "    labels = (label for label in LABELS)\n",
    "    assert len(list(numbers)) == 2\n",
    "    assert len(list(names)) == 2\n",
    "    assert len(list(labels)) == 2\n",
    "    assert (\"a\", 1) in POINTS\n",
    "    assert POINTS[(\"a\", 1)] == 7\n",
    "    assert measured(DATA, -1) == 4\n",
    "    assert DATA.len() == 2\n",
    "    assert len(set(VALUES)) == 2\n",
    "    assert 2 in INTS\n",
    "    assert 3 in LIST\n",
    "    return 0\n",
);
const TYPED_SEQUENCES: &str = concat!(
    "const SINGLETONS: FrozenList[tuple[int]] = [(3,)]\n\n",
    "def observed(values: list[int]) -> list[int]:\n",
    "    cursor = values.iter()\n",
    "    return list(cursor)\n\n",
    "def selected(text: str, times: int) -> str:\n",
    "    mut result = \"\"\n",
    "    for index in range(times):\n",
    "        result = text[index]\n",
    "    return result\n\n",
    "def joined(values: list[str]) -> str:\n    return \"/\".join(values)\n\n",
    "model Entry:\n    pub rank: int\n    pub label: str\n\n",
    "def summed(values: list[int], rows: list[list[int]]) -> int:\n",
    "    mut total = 0\n",
    "    for value in values:\n",
    "        total += value\n",
    "    for row in rows:\n",
    "        total += len(row)\n",
    "    return total\n\n",
    "def ranked(entries: list[Entry], label: str) -> int:\n",
    "    mut total = 0\n",
    "    for entry in entries:\n",
    "        if entry.label == label:\n",
    "            total += entry.rank\n",
    "    return total\n\n",
    "def counted(text: str) -> int:\n",
    "    mut total = 0\n",
    "    for letter in text:\n",
    "        if letter == \"a\":\n",
    "            total += 1\n",
    "    return total\n\n",
    "def main() -> int:\n",
    "    assert summed([1, 2], [[3], [4, 5]]) == 6\n",
    "    assert ranked([Entry(rank=1, label=\"a\"), Entry(rank=2, label=\"b\")], \"b\") == 2\n",
    "    assert counted(\"abah\") == 2\n",
    "    values = observed([1, 2, 3])\n",
    "    assert values.contains(2)\n",
    "    assert len(SINGLETONS) == 1\n",
    "    assert len(enumerate(\"é🙂\")) == 2\n",
    "    assert len(enumerate(b\"AZ\")) == 2\n",
    "    assert selected(\"hé🙂\", 3) == \"🙂\"\n",
    "    assert joined([\"a\", \"b\"]) == \"a/b\"\n",
    "    assert sum([true, false, true]) == 2\n",
    "    assert sum([5, 6]) == 11\n",
    "    sorted_values = sorted([3.5, 0.1, 2.0])\n",
    "    assert sorted_values[0] == 0.1\n",
    "    return 0\n",
);
const GENERATOR_OPERATIONS: &str = concat!(
    "def numbers(limit: int) -> Generator[int]:\n    for value in range(limit):\n        yield value\n\n",
    "def names() -> Generator[str]:\n    yield \"one\"\n    yield \"two\"\n\n",
    "def selects(name: str) -> bool:\n    return name == \"two\"\n\n",
    "def members(number: int) -> set[int]:\n    return {number, number + 1}\n\n",
    "model Item:\n    value: int\n\n",
    "def items() -> Generator[Item]:\n    yield Item(value=3)\n    yield Item(value=5)\n\n",
    "def double(item: Item) -> Item:\n    return Item(value=item.value * 2)\n\n",
    "def typed_count() -> int:\n    return numbers(3).take(2).count()\n\n",
    "def text_any() -> bool:\n    return names().any(selects)\n\n",
    "def set_flat_map() -> int:\n    return numbers(3).flat_map(members).count()\n\n",
    "def map_models() -> int:\n    return items().map(double).count()\n\n",
    "def gen_zip() -> int:\n    return len(numbers(3).zip(numbers(2)).collect())\n\n",
    "def list_zip() -> int:\n",
    "    values = (a + b for a, b in zip([1, 2, 3], [5, 6]))\n",
    "    mut total = 0\n",
    "    for value in values:\n",
    "        total += value\n",
    "    return total\n\n",
    "def main() -> int:\n",
    "    assert typed_count() == 2\n",
    "    assert text_any()\n",
    "    assert set_flat_map() == 6\n",
    "    assert map_models() == 2\n",
    "    assert gen_zip() == 2\n",
    "    assert list_zip() == 14\n",
    "    return 0\n",
);
const NATIVE_OPERANDS: &str = concat!(
    "const COUNTS: FrozenDict[str, int] = {\"one\": 1}\n",
    "const LEFT: FrozenSet[int] = {1}\n",
    "const RIGHT: FrozenSet[int] = {2}\n\n",
    "def select(key: str) -> int:\n    return COUNTS[key]\n\n",
    "def differs(left: FrozenSet[int], right: FrozenSet[int]) -> bool:\n    return left != right\n\n",
    "def numbers() -> Generator[float]:\n    yield 1.5\n    yield 2.5\n\n",
    "def read(values: list[int]) -> int:\n    return values.count(2) + values.index(2) + values[0]\n\n",
    "enum OperandState(str):\n    Ready = \"ready\"\n    Busy = \"busy\"\n\n",
    "def label(value: OperandState) -> str:\n    return value.message()\n\n",
    "def main() -> int:\n",
    "    assert select(\"one\") == 1\n",
    "    assert differs(LEFT, RIGHT)\n",
    "    assert not differs(LEFT, LEFT)\n",
    "    assert numbers().sum() == 4.0\n",
    "    assert read([1, 2, 2, 3]) == 4\n",
    "    assert label(OperandState.Ready) == \"Ready\"\n",
    "    return 0\n",
);
const DIRECT_OPERATIONS: &str = concat!(
    "from std.traits.convert import TryFrom\n\n",
    "type ItemId = newtype int\n\n",
    "def parse[T with TryFrom[str]](text: str) -> Option[T]:\n",
    "    match T.try_from(text):\n",
    "        Ok(value) => return Some(value)\n",
    "        Err(_) => return None\n\n",
    "model CloneState:\n    record: tuple[Option[int], int]\n\n",
    "def snapshot(value: CloneState) -> tuple[Option[int], int]:\n    return value.record\n\n",
    "def bad_input() -> bool:\n",
    "    match b\"\\xff\".decode():\n",
    "        Ok(_) => return false\n",
    "        Err(error) => return len(f\"{error:?}\") > 0\n\n",
    "def parsed_id() -> int:\n",
    "    match parse[ItemId](\"17\"):\n",
    "        Some(value) => return value.0\n",
    "        None => return 0\n\n",
    "def main() -> int:\n",
    "    assert parsed_id() == 17\n",
    "    record = snapshot(CloneState(record=(Some(7), 7)))\n",
    "    assert record.0.is_some()\n",
    "    assert record.1 == 7\n",
    "    assert bad_input()\n",
    "    return 0\n",
);
const METADATA_OPERATIONS: &str = concat!(
    "from std.serde import json\n\n",
    "@derive(Clone, json)\ntype ShortId = newtype str:\n",
    "    def from_underlying(value: str) -> Result[Self, ValidationError]:\n",
    "        if len(value) > 8:\n",
    "            return Err(ValidationError(\"identifier too long\"))\n",
    "        return Ok(ShortId(value))\n\n",
    "@derive(json)\nmodel Document:\n    id: ShortId\n\n",
    "model ReflectedCount:\n    count: int\n\n",
    "def serialize(value: Document) -> str:\n    return value.to_json()\n\n",
    "def lookup(value: ReflectedCount, key: str) -> Option[int]:\n    return value.__field_value__(key)\n\n",
    "def accepted(text: str) -> bool:\n",
    "    match Document.from_json(text):\n",
    "        Ok(value) => return value.id.0 == \"valid\"\n",
    "        Err(_) => return false\n\n",
    "def main() -> int:\n",
    "    assert serialize(Document(id=ShortId(\"valid\"))) == '{\"id\":\"valid\"}'\n",
    "    assert accepted('{\"id\":\"valid\"}')\n",
    "    assert not accepted('{\"id\":\"far-too-long\"}')\n",
    "    assert lookup(ReflectedCount(count=7), \"count\").is_some()\n",
    "    assert lookup(ReflectedCount(count=7), \"missing\").is_none()\n",
    "    return 0\n",
);
const ALLOCATION_OPERATIONS: &str = concat!(
    "from std.traits.callable import Callable\n\n",
    "class Node:\n    pub value: int\n    pub next: Option[Node]\n\n",
    "def link() -> Node:\n    return Node(value=1, next=Some(Node(value=2, next=None)))\n\n",
    "def second(node: Node) -> int:\n",
    "    match node.next:\n",
    "        Some(child) => return child.value\n",
    "        None => return 0\n\n",
    "model Offset with Callable[(int) -> int]:\n",
    "    amount: int\n",
    "    def __call__(self, value: int) -> int:\n        return value + self.amount\n\n",
    "model CallbackHolder:\n    callback: Callable[(int) -> int]\n\n",
    "def hold() -> CallbackHolder:\n    return CallbackHolder(callback=Offset(amount=5))\n\n",
    "def main() -> int:\n",
    "    assert second(link()) == 2\n",
    "    callbacks = hold()\n",
    "    assert callbacks.callback(7) == 12\n",
    "    return 0\n",
);
const DECORATOR_OPERATIONS: &str = concat!(
    "static decorations: int = 0\n\n",
    "def unchanged(func: Callable[(int) -> int]) -> Callable[(int) -> int]:\n    return func\n\n",
    "def counted[F](func: F) -> F:\n    decorations += 1\n    return func\n\n",
    "@unchanged\ndef double(value: int) -> int:\n    return 2 * value\n\n",
    "@counted\ndef echo[T](value: T) -> T:\n    return value\n\n",
    "def main() -> int:\n",
    "    assert double(3) == 6\n",
    "    assert double(4) == 8\n",
    "    assert decorations == 0\n",
    "    assert echo[int](7) == 7\n",
    "    assert echo[int](8) == 8\n",
    "    assert decorations == 1\n",
    "    return 0\n",
);
const DECIMAL_OPERATIONS: &str = concat!(
    "def equal_values() -> bool:\n",
    "    a: decimal[4, 2] = 1.50d\n",
    "    b: decimal[3, 1] = 1.5d\n",
    "    widened: decimal[4, 2] = b\n",
    "    return a == widened\n\n",
    "def ordered_values() -> bool:\n",
    "    a: decimal[4, 2] = 1.49d\n",
    "    b: decimal[3, 1] = 1.5d\n",
    "    return a < b\n\n",
    "def main() -> int:\n",
    "    assert equal_values()\n",
    "    assert ordered_values()\n",
    "    return 0\n",
);

/// Find the stable linker beside this fixture's verified driver generation. The test binary itself cannot serve
/// linker requests, so its native session explicitly selects the installed linker on Darwin.
fn installed_linker() -> Result<PathBuf, Box<dyn std::error::Error>> {
    let home = native_fixture_home()?;
    let legacy = home.join("toolchains").join(incan_lang::version::INCAN_VERSION);
    let root = match fs::canonicalize(home.join("bin/incan")) {
        Ok(installed) => installed
            .parent()
            .and_then(Path::parent)
            .filter(|root| root.join("toolchain.json").is_file())
            .map(Path::to_owned)
            .unwrap_or(legacy),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => legacy,
        Err(error) => return Err(error.into()),
    };
    let manifest: serde_json::Value = serde_json::from_slice(&fs::read(root.join("toolchain.json"))?)?;
    let entry = manifest
        .get("driver")
        .and_then(serde_json::Value::as_str)
        .ok_or("missing installed driver")?;
    let driver = root.join(entry);
    let suffix = driver
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix("incan-rustc-driver"))
        .ok_or("installed driver has no paired linker name")?;
    let linker = driver.with_file_name(format!("incan-link{suffix}"));
    if !linker.is_file() {
        return Err("missing paired stable linker".into());
    }
    Ok(linker)
}

/// Run exactly the declaration-first native consumer in the process selected by the harness.
fn compile_program(directory: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let identity = crate::identity::verify_loaded_test_sysroot()?;
    let unit = UnitDescription::read(&directory.join("unit.comic")).map_err(|why| why.message)?;
    let dependencies = crate::frontend::dependencies(&unit, &[])?;
    let (plan, headers, checked) = prepare_frames(directory, "program", &[])?;
    let roster = CheckedNativeRoster::new(plan, headers, &checked.local_types)?;
    let output = directory.join(EXECUTABLE);
    let reports = directory.join("native").join("reports");
    let kind = UnitKind::Program;
    let darwin = identity.target.ends_with("-apple-darwin");
    let store = darwin.then(|| directory.join("link-store"));
    let rustc_args = if darwin {
        vec![format!("-Clinker={}", installed_linker()?.display())]
    } else {
        Vec::new()
    };
    let deferred = CompilationSession {
        crate_name: EXECUTABLE,
        output: &output,
        identity: &identity,
        externs: &dependencies.externs,
        dependency_search_paths: &dependencies.directories,
        rustc_args: &rustc_args,
        access: &unit.toolchain_access,
        shared_store: store.as_deref(),
        installed: &Default::default(),
        kind,
        archive_reuse: None,
        overflow_checks: true,
        library_facades: Default::default(),
        plan_record_report: Some(&reports),
        previous_link_locator: None,
        captured: Default::default(),
        project_root: directory,
        toolchain_root: None,
    }
    .compile_at(&roster, checked, None, NativePlacement::Detached)?;
    assert!(
        deferred.is_none(),
        "checked program fixture unexpectedly deferred native codegen"
    );
    Ok(())
}

/// Start a fresh native process with the same authored inputs and an empty native cache at the same path.
fn compare_fresh_program(
    directory: &Path,
    revision: &str,
    warm: &[u8],
    expected_status: i32,
) -> Result<(), Box<dyn std::error::Error>> {
    let state = directory.join("native");
    let warm_state = directory.join("warm");
    let store = directory.join("link-store");
    let warm_store = directory.join("warm-link-store");
    let linked = store.is_dir();
    let output = directory.join(EXECUTABLE);
    fs::rename(&state, &warm_state)?;
    fs::create_dir(&state)?;
    if linked {
        fs::rename(&store, &warm_store)?;
    }
    let fresh = Command::new(std::env::current_exe()?)
        .args(["--exact", CASE, "--nocapture"])
        .env(FIXTURE, directory)
        .output()?;
    assert!(
        fresh.status.success(),
        "fresh checked native program refused {revision}\n{}\n{}",
        String::from_utf8_lossy(&fresh.stdout),
        String::from_utf8_lossy(&fresh.stderr),
    );
    assert_eq!(Command::new(&output).status()?.code(), Some(expected_status));
    assert!(
        warm == fs::read(&output)?,
        "warm and independent native program outputs differ after {revision}"
    );
    fs::rename(&state, directory.join(revision))?;
    fs::rename(&warm_state, &state)?;
    if linked {
        fs::rename(&store, directory.join(format!("{revision}-link-store")))?;
        fs::rename(&warm_store, &store)?;
    }
    Ok(())
}

/// Use one native session and immutable checked input for each revision, including body and signature edits.
#[test]
fn checked_native_program_matches_independent_native_sessions() -> Result<(), Box<dyn std::error::Error>> {
    if let Some(directory) = std::env::var_os(FIXTURE) {
        return compile_program(Path::new(&directory));
    }
    let directory = tempfile::tempdir()?;
    let path = directory.path();
    issue_fixture(path, INITIAL)?;
    let descriptor = describe_native_fixture(&path.join("lease.incn"), "debug")?;
    fs::write(path.join("unit.comic"), descriptor)?;
    fs::create_dir(path.join("native"))?;
    compile_program(path)?;
    let output = path.join(EXECUTABLE);
    assert_eq!(Command::new(&output).status()?.code(), Some(8));
    let mut previous = fs::read(&output)?;

    for (revision, source) in [("body-edit", BODY_EDIT), ("signature-edit", SIGNATURE_EDIT)] {
        issue_fixture(path, source)?;
        compile_program(path)?;
        let current = fs::read(&output)?;
        assert!(current != previous, "the native output did not change after {revision}");
        assert_eq!(Command::new(&output).status()?.code(), Some(9));
        compare_fresh_program(path, revision, &current, 9)?;
        previous = current;
    }
    verify_integer_entries()?;
    verify_checked_program(FROZEN_READS, "frozen-reads")?;
    verify_checked_program(super::role_tests::STATIC_OPERATIONS, "static-operations")?;
    verify_typed_sequences()?;
    verify_generator_operations()?;
    verify_checked_program(NATIVE_OPERANDS, "native-operands")?;
    verify_declared_calls(
        DIRECT_OPERATIONS,
        "direct-operations",
        &[
            ("snapshot", &["core::clone::Clone::clone"]),
            ("__incan_string_try_from_", &["incan_native_runtime::parse_newtype_int"]),
            ("bad_input", &["incan_native_runtime::invalid_utf8_error"]),
        ],
    )?;
    verify_declared_calls(
        METADATA_OPERATIONS,
        "metadata-operations",
        &[
            ("serialize", &["incan_native_runtime::serialize_model"]),
            ("lookup", &["incan_native_runtime::equal_text"]),
            (
                "__incan_checked_deserialize",
                &["incan_native_runtime::checked_json_result"],
            ),
        ],
    )?;
    verify_checked_program("async def main() -> None:\n    print(7)\n", "async-entry-unit")?;
    verify_checked_program(
        "async def main() -> Result[None, str]:\n    print(7)\n    return Ok(None)\n",
        "async-entry-result",
    )?;
    verify_declared_calls(
        DECIMAL_OPERATIONS,
        "decimal-operations",
        &[
            (
                "equal_values",
                &[
                    "incan_native_runtime::decimal_from_parts",
                    "incan_native_runtime::equal_decimal",
                ],
            ),
            ("ordered_values", &["incan_native_runtime::less_decimal"]),
        ],
    )?;
    verify_declared_calls(
        ALLOCATION_OPERATIONS,
        "allocation-operations",
        &[("link", &["std::boxed::Box::new"]), ("hold", &["std::boxed::Box::new"])],
    )?;
    verify_declared_calls(
        DECORATOR_OPERATIONS,
        "decorator-operations",
        &[("__incan_binding", &["incan_native_runtime::initialize_binding"])],
    )
}

/// Demand checked generator owners and their helper, then execute both sides of their lazy protocol.
fn verify_generator_operations() -> Result<(), Box<dyn std::error::Error>> {
    verify_declared_calls(
        GENERATOR_OPERATIONS,
        "generator-operations",
        &[
            (
                "typed_count",
                &[
                    "incan_native_runtime::take_generator",
                    "incan_native_runtime::count_generator",
                ],
            ),
            ("text_any", &["incan_native_runtime::any_value_generator"]),
            ("set_flat_map", &["incan_native_runtime::flat_map_value_generator"]),
            ("map_models", &["incan_std_primitives::iter::Generator::map"]),
            (
                "__incan_generator_step_list_zip",
                &["incan_native_runtime::once_generator"],
            ),
            ("gen_zip", &["incan_native_runtime::zip_generators"]),
            ("list_zip", &["incan_native_runtime::zip_lists_generator"]),
        ],
    )
}

/// Demand each checked body once and verify the external identities used by the executable.
fn verify_declared_calls(
    source: &str,
    revision: &str,
    selected: &[(&str, &[&str])],
) -> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    issue_fixture(directory.path(), source)?;
    let (tables, headers, checked) = prepare_frames(directory.path(), "program", &[])?;
    for &(name, operations) in selected {
        let position = headers
            .iter()
            .position(|header| header.name.ends_with(name) || header.name.starts_with(name))
            .ok_or_else(|| format!("no checked fixture body for {name}"))?;
        let body = checked.claim_from(position, &tables)?;
        for &external in operations {
            assert!(
                body.blocks.iter().any(|block| {
                    matches!(&block.terminator.kind, TerminatorKind::Call(callee, ..)
                    if matches!(&callee.kind, CalleeKind::External(path) | CalleeKind::Instantiated(path, ..)
                        if path == external))
                }),
                "{name} did not select {external}"
            );
            println!("checked-native-body\t{name}\t{external}");
        }
    }
    verify_checked_program(source, revision)
}

/// Demand the computed frozen list initializer and execute the same checked sequence cases.
fn verify_typed_sequences() -> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    issue_fixture(directory.path(), TYPED_SEQUENCES)?;
    let (tables, headers, checked) = prepare_frames(directory.path(), "program", &[])?;
    let position = headers
        .iter()
        .position(|header| header.name.starts_with("__incan_static_init_"))
        .ok_or("checked frozen tuple list has no initializer")?;
    let body = checked.claim_from(position, &tables)?;
    let freeze = "incan_native_runtime::freeze_list";
    assert!(body.blocks.iter().any(|block| {
        matches!(&block.terminator.kind, TerminatorKind::Call(callee, ..)
            if matches!(&callee.kind, CalleeKind::Instantiated(path, ..) if path == freeze))
    }));
    println!("checked-native-body\tfrozen_tuple_list_initializer\t{freeze}");
    verify_checked_program(TYPED_SEQUENCES, "typed-sequences")
}

/// Describe executable source before checking so its Rust-only imports have the graph facts Oven selected.
/// The descriptor is retained for native compilation, and the fixture directory owns all source and checked files.
fn issue_program_fixture(directory: &Path, source: &str) -> Result<(), Box<dyn std::error::Error>> {
    let path = directory.join("lease.incn");
    fs::write(&path, source)?;
    let descriptor = describe_native_fixture(&path, "debug")?;
    let unit = UnitDescription::parse(&descriptor, &path).map_err(|why| why.message)?;
    let loaves = crate::adapter::fixture_prelude::from_unit(&unit)?;
    let module = check_fixture_with_loaves(source, None, vec!["lease".into()], loaves)?;
    issue_fixture_archive(directory, module)?;
    fs::write(directory.join("unit.comic"), descriptor)?;
    fs::create_dir(directory.join("native"))?;
    Ok(())
}

/// Run a focused probe through two independent checked native program sessions.
pub(super) fn verify_checked_program(source: &str, revision: &str) -> Result<(), Box<dyn std::error::Error>> {
    verify_program_status(source, revision, 0).map(|_| ())
}

/// Observe a checked program's exact status and streams, then require an independent session's same bytes and status.
fn verify_program_status(
    source: &str,
    revision: &str,
    expected_status: i32,
) -> Result<std::process::Output, Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let path = directory.path();
    issue_program_fixture(path, source)?;
    compile_program(path)?;
    let output = path.join(EXECUTABLE);
    let observed = Command::new(&output).output()?;
    assert_eq!(observed.status.code(), Some(expected_status), "{observed:?}");
    compare_fresh_program(path, revision, &fs::read(output)?, expected_status)?;
    Ok(observed)
}

/// Exercise integer and Result statuses after synchronous or async completion, including buffered owner cleanup.
fn verify_integer_entries() -> Result<(), Box<dyn std::error::Error>> {
    for (signature, value, status, revision) in [
        ("def main() -> int", "3", 3, "integer"),
        ("async def main() -> int", "3", 3, "async-integer"),
        ("def main() -> Result[int, str]", "Ok(3)", 3, "integer-result"),
        (
            "async def main() -> Result[int, str]",
            "Ok(3)",
            3,
            "async-integer-result",
        ),
        ("def main() -> Result[int, str]", r#"Err("bad")"#, 1, "integer-error"),
        (
            "async def main() -> Result[int, str]",
            r#"Err("bad")"#,
            1,
            "async-integer-error",
        ),
    ] {
        let source = format!("{signature}:\n    return {value}\n");
        let observed = verify_program_status(&source, revision, status)?;
        if status == 1 {
            assert!(String::from_utf8_lossy(&observed.stderr).contains("Error: \"bad\""));
        }
    }
    for (keyword, revision) in [("def", "buffered-integer"), ("async def", "buffered-async-integer")] {
        let source = format!(
            r#"from rust::std::io import BufWriter, Write, stdout

{keyword} main() -> int:
    mut writer = BufWriter.new(stdout())
    _ = writer.write_all(b"buffered output\n")
    return 3
"#
        );
        let observed = verify_program_status(&source, revision, 3)?;
        assert_eq!(observed.stdout, b"buffered output\n");
    }
    Ok(())
}

/// Compile a program that must fail, run it once and return its standard error.
fn failed_program_stderr(source: &str) -> Result<String, Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let path = directory.path();
    issue_program_fixture(path, source)?;
    compile_program(path)?;
    let output = Command::new(path.join(EXECUTABLE)).output()?;
    assert!(!output.status.success(), "the failing program succeeded");
    Ok(String::from_utf8(output.stderr)?)
}

/// A failed assert without a message names the condition it asserted, as authored, in a function and in a function
/// called through a Callable; an assert with a message keeps its message.
#[test]
fn a_failed_assert_names_its_condition() -> Result<(), Box<dyn std::error::Error>> {
    const PROGRAMS: [(&str, &str); 3] = [
        (
            "def check(value: int) -> None:\n    assert value == 2\n\ndef main() -> None:\n    check(1)\n",
            "AssertionError: assert value == 2\n",
        ),
        (
            "def positive(value: int) -> None:\n    assert value > 0 and not (value == -3)\n\n\
             def apply(check: Callable[(int) -> None], value: int) -> None:\n    check(value)\n\n\
             def main() -> None:\n    apply(positive, -1)\n",
            "AssertionError: assert value > 0 and not (value == -3)\n",
        ),
        (
            "def check(value: int) -> None:\n    assert value == 2, f\"value was {value}\"\n\n\
             def main() -> None:\n    check(1)\n",
            "AssertionError: value was 1\n",
        ),
    ];
    for (source, expected) in PROGRAMS {
        let stderr = failed_program_stderr(source)?;
        assert!(stderr.starts_with(expected), "{source}\nreported:\n{stderr}");
    }
    Ok(())
}

/// A `raises` assert with a computed message passes when its call raises the expected error, and reports the computed
/// message when the call raises another error.
#[test]
fn a_raises_assert_with_a_computed_message_follows_its_outcome() -> Result<(), Box<dyn std::error::Error>> {
    const PARSE: &str = "def parse_number(value: str) -> int:\n    return int(value)\n\n";
    verify_checked_program(
        &format!(
            "{PARSE}def main() -> None:\n    label = \"bad\"\n    \
             assert parse_number(label) raises ValueError, f\"invalid {{label}}\"\n    println(\"passed\")\n"
        ),
        "raises-computed-message",
    )?;
    let stderr = failed_program_stderr(&format!(
        "{PARSE}def main() -> None:\n    label = \"bad\"\n    \
         assert parse_number(label) raises KeyError, f\"expected a key error for {{label}}\"\n"
    ))?;
    assert!(
        stderr
            .lines()
            .any(|line| line == "AssertionError: expected a key error for bad"),
        "reported:\n{stderr}"
    );
    Ok(())
}

/// A `mut` parameter of a tuple, sized number or frozen value writes through to its caller, and the caller's later
/// reads see the write, including a tuple built from the changed value; an int argument stays the caller's own copy.
#[test]
fn mutable_copy_arguments_reach_the_caller() -> Result<(), Box<dyn std::error::Error>> {
    const PROGRAM: &str = concat!(
        "const SECOND: FrozenStr = \"b\"\n",
        "const SECOND_BYTES: FrozenBytes = b\"b\"\n",
        "const FIRST_LIST: FrozenList[int] = [1]\n",
        "const SECOND_LIST: FrozenList[int] = [2]\n\n",
        "def pair(mut value: tuple[int, int]) -> None:\n    value = (3, 4)\n\n",
        "def narrow(mut value: i16) -> None:\n    value = 2i16\n\n",
        "def text(mut value: FrozenStr) -> None:\n    value = SECOND\n\n",
        "def bytes_value(mut value: FrozenBytes) -> None:\n    value = SECOND_BYTES\n\n",
        "def frozen(mut value: FrozenList[int]) -> None:\n    value = SECOND_LIST\n\n",
        "def copied(mut value: int) -> None:\n    value = 2\n\n",
        "def main() -> None:\n",
        "    mut tuple_value = (1, 2)\n    pair(tuple_value)\n    assert tuple_value == (3, 4)\n",
        "    mut small = 1i16\n    narrow(small)\n    doubled = (small, small)\n    assert doubled == (2i16, 2i16)\n",
        "    mut string: FrozenStr = \"a\"\n    text(string)\n    assert string == SECOND\n",
        "    mut data: FrozenBytes = b\"a\"\n    bytes_value(data)\n    assert data == SECOND_BYTES\n",
        "    mut values: FrozenList[int] = FIRST_LIST\n    frozen(values)\n    assert values == SECOND_LIST\n",
        "    mut original = 1\n    copied(original)\n    assert original == 1\n",
    );
    let directory = tempfile::tempdir()?;
    let path = directory.path();
    issue_fixture(path, PROGRAM)?;
    let descriptor = describe_native_fixture(&path.join("lease.incn"), "debug")?;
    fs::write(path.join("unit.comic"), descriptor)?;
    fs::create_dir(path.join("native"))?;
    compile_program(path)?;
    let output = Command::new(path.join(EXECUTABLE)).output()?;
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    Ok(())
}

/// A function item reaches a Callable bound with keyword defaults: a call that omits a keyword takes the item's own
/// default, held by value or through a `mut` parameter, and a call that supplies it, or omits one of two, runs too.
#[test]
fn a_keyword_default_bound_runs_omitted_and_supplied_keywords() -> Result<(), Box<dyn std::error::Error>> {
    const PROGRAM: &str = concat!(
        "def omitted[F with Callable[(text: str, /, *, limit: int = ...) -> str]](renderer: F) -> str:\n",
        "    return renderer(\"hello\")\n\n",
        "def omitted_mut[F with Callable[(text: str, /, *, limit: int = ...) -> str]](mut renderer: F) -> str:\n",
        "    return renderer(\"hello\")\n\n",
        "def supplied[F with Callable[(text: str, /, *, limit: int = ...) -> str]](renderer: F) -> str:\n",
        "    return renderer(\"hello\", limit=3)\n\n",
        "def one_of_two[F with Callable[(text: str, /, *, start: int = ..., limit: int = ...) -> str]](renderer: F) -> str:\n",
        "    return renderer(\"hello\", limit=3)\n\n",
        "def cut(text: str, /, *, limit: int = 4) -> str:\n    return text[:limit]\n\n",
        "def window(text: str, /, *, start: int = 1, limit: int = 5) -> str:\n    return text[start:limit]\n\n",
        "def main() -> None:\n",
        "    assert omitted(cut) == \"hell\"\n",
        "    assert omitted_mut(cut) == \"hell\"\n",
        "    assert supplied(cut) == \"hel\"\n",
        "    assert one_of_two(window) == \"el\"\n",
    );
    let directory = tempfile::tempdir()?;
    let path = directory.path();
    issue_fixture(path, PROGRAM)?;
    let descriptor = describe_native_fixture(&path.join("lease.incn"), "debug")?;
    fs::write(path.join("unit.comic"), descriptor)?;
    fs::create_dir(path.join("native"))?;
    compile_program(path)?;
    let output = Command::new(path.join(EXECUTABLE)).output()?;
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    Ok(())
}

/// A closed enum that only an instantiated generic frame names has a layout: `Pick[int]` and `Pick[str]` inside
/// `wrap`, and `Pick[int]` nested in an Option inside `unwrap_held`. The written-out frame is the guard.
const GENERIC_FRAME_ENUMS: &str = r#"
enum Pick[T]:
    One(T)
    Two


def wrap[T](value: T, other: T) -> T:
    picked: Pick[T] = Pick.One(value)
    match picked:
        Pick.One(found) =>
            return found
        Pick.Two =>
            return other


def unwrap_held[T](value: T, other: T) -> T:
    held: Option[Pick[T]] = Some(Pick.One(value))
    match held:
        Some(inner) =>
            match inner:
                Pick.One(found) =>
                    return found
                Pick.Two =>
                    return other
        None =>
            return other


def wrap_int(value: int, other: int) -> int:
    picked: Pick[int] = Pick.One(value)
    match picked:
        Pick.One(found) =>
            return found
        Pick.Two =>
            return other


def main() -> None:
    assert wrap(3, 0) == 3
    assert wrap("a", "b") == "a"
    assert unwrap_held(5, 0) == 5
    assert wrap_int(7, 0) == 7
"#;

/// Enums named only inside a generic frame close with each selected instantiation.
#[test]
fn a_generic_frame_closes_the_enums_only_it_names() -> Result<(), Box<dyn std::error::Error>> {
    verify_checked_program(GENERIC_FRAME_ENUMS, "generic-frame-enums")
}

/// Run named functions, bound methods, empty closures, captured closures and stored values through a real generic
/// Rust callback with an independent path input and a Result output, in warm and fresh native sessions.
#[test]
fn rust_callbacks_run_every_checked_storage_form() -> Result<(), Box<dyn std::error::Error>> {
    const PROGRAM: &str = r#"
from rust::std::io import Error
from rust::incan_std_primitives::held_files import when_free


def step() -> Result[None, Error]:
    return Ok(None)


model Step:
    value: int

    def run(self) -> Result[None, Error]:
        assert self.value == 7
        return Ok(None)


def main() -> None:
    assert when_free([], step).is_ok()
    reader = Step(value=7)
    assert when_free([], reader.run).is_ok()
    assert when_free([], () => step()).is_ok()
    value = 7
    assert when_free([], () => Step(value=value).run()).is_ok()
    stored: Callable[() -> Result[None, Error]] = step
    assert when_free([], stored).is_ok()
"#;
    verify_checked_program(PROGRAM, "rust-callback-storage")?;
    verify_consuming_thread_source()?;
    verify_stored_callable_containers()
}

/// Read the unchanged behavior corpus as runtime test input, compile it through this tree's debug driver,
/// and compare the exact streams. No contract source is copied into or embedded by the driver crate.
fn verify_stored_callable_containers() -> Result<(), Box<dyn std::error::Error>> {
    let current = std::env::current_dir()?;
    let fixtures = current
        .ancestors()
        .map(|root| root.join("workspaces/contracts/fixtures/behavior/codegen_functions_and_aliases"))
        .find(|path| path.is_dir())
        .ok_or("stored Callable contract corpus is absent from this checkout")?;
    for (name, expected) in [
        ("stored_callable_mutable_bus", "15\n20\n"),
        ("stored_callable_mutable_dict", "3\n6\n9\n"),
        ("stored_callable_views", "19\n19\n19\n19\n"),
    ] {
        let source = fs::read_to_string(fixtures.join(format!("{name}.incn")))?;
        let output = verify_program_status(&source, name, 0)?;
        assert_eq!(output.stdout, expected.as_bytes(), "{name}");
        assert!(
            output.stderr.is_empty(),
            "{name}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(())
}

/// Run bound and inline consuming thread callbacks through native admission, checked archival and execution.
fn verify_consuming_thread_source() -> Result<(), Box<dyn std::error::Error>> {
    const PROGRAM: &str = r#"
from rust::std::thread import spawn


def consume(value: Owned[str]) -> int:
    """Consume the callback's captured text."""
    return len(value)


def selected(threaded: bool) -> int:
    """Use the same consuming storage through a native call or a direct invocation."""
    text = "branch"
    callback = () => consume(text)
    if threaded:
        worker = spawn(callback)
        match worker.join():
            Ok(value) => return value
            Err(_) => return 0
    return callback()


def main() -> None:
    """Join bound and inline callbacks and exercise both consuming invocation paths."""
    assert selected(true) == 6
    assert selected(false) == 6
    text = "owned"
    callback = () => consume(text)
    worker = spawn(callback)
    match worker.join():
        Ok(value) => assert value == 5
        Err(_) => assert false
    inline_text = "inline"
    inline_worker = spawn(() => consume(inline_text))
    match inline_worker.join():
        Ok(value) => assert value == 6
        Err(_) => assert false
"#;
    verify_checked_program(PROGRAM, "consuming-thread-callback")
}

/// Indexed fields execute without materializing a model just to read its selected text field.
#[test]
fn indexed_model_fields_compile_and_execute() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#""""Read model fields through each structural collection path."""

model Leaf:
    """Store the text selected after a second field projection."""

    pub name: str


model Item:
    """Store a directly readable field and one nested model."""

    pub name: str
    pub leaf: Leaf


def first_name(items: list[Item]) -> str:
    """Return a field directly through a borrowed list element."""
    return items[0].name


def main() -> None:
    """Observe direct, nested-field, sliced and nested-list projections."""
    items = [Item(name="first", leaf=Leaf(name="inner")), Item(name="second", leaf=Leaf(name="other"))]
    println(first_name(items))
    println(items[0].leaf.name)
    println(items[1:][0].name)
    nested = [[Item(name="nested", leaf=Leaf(name="deep"))]]
    println(nested[0][0].name)
"#;
    let output = verify_program_status(source, "indexed-model-fields", 0)?;
    assert_eq!(output.stdout, b"first\ninner\nsecond\nnested\n");
    let directory = tempfile::tempdir()?;
    let plan = super::eager_fixture_plan(directory.path(), source, "program", &[])?;
    let line = source
        .lines()
        .position(|line| line.starts_with("def first_name("))
        .ok_or("missing field reader")?;
    let line = i64::try_from(line + 1)?;
    let reader = plan
        .functions
        .iter()
        .find(|frame| frame.span.line == line)
        .ok_or("missing field reader frame")?;
    assert!(
        reader
            .locals
            .iter()
            .all(|local| !matches!(local.ty, PlanType::Model(..)))
    );
    Ok(())
}
