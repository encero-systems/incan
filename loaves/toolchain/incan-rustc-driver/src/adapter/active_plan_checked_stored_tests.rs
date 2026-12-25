//! Compare stored operations' checked declarations to the native calls requested by demand lowering.

use incan_mir_plan_native::{Callee, CalleeKind, Plan, Projection, TerminatorKind};

use super::{CheckedNativeCompilation, NativeBodySource};
use crate::native_declarations::{CallableDeclarations, CallableHeader, DeclarationInputs};

#[path = "active_plan_checked_stored_source.rs"]
mod stored_source;

/// Checked operations required when compiling the Oven library from stored bodies.
const OVEN_OPERATIONS: &str = concat!(
    "\n\nconst OPTIONAL_REGISTRY: str = \"loaves.pub\"\n\n",
    "pub def rejects_registry(registry_id: Option[str]) -> bool:\n",
    "    return registry_id != None and registry_id != Some(OPTIONAL_REGISTRY)\n",
    "\n\npub model GroupMember:\n",
    "    pub group: str\n",
    "    pub member: str\n",
    "\n\npub def add_indexed_set(entry: GroupMember) -> None:\n",
    "    mut groups: Dict[str, set[str]] = {}\n",
    "    groups[entry.group] = set()\n",
    "    groups[entry.group].add(entry.member)\n",
    "\n\nmodel JoinFields:\n",
    "    values: list[str]\n",
    "\n\npub def join_retained_field(source: JoinFields) -> Option[str]:\n",
    "    return Some(\"; \".join(source.values))\n",
    "\n\npub def debug_retained_slice(values: list[int]) -> str:\n",
    "    return f\"{values:?}\"\n",
    "\n\npub def indexed_frozen_byte_length(values: FrozenList[FrozenBytes], index: int) -> int:\n",
    "    return len(values[index])\n",
    "\n\nconst BYTE_CHUNKS: FrozenList[FrozenBytes] = [b\"one\", b\"two\"]\n",
    "\n\npub def const_frozen_lengths() -> int:\n",
    "    return BYTE_CHUNKS.len() + BYTE_CHUNKS[0].len()\n",
    "\n\npub def frozen_set_length(values: FrozenSet[int]) -> int:\n",
    "    return values.len()\n",
    "\n\npub def frozen_dictionary_length(values: FrozenDict[str, int]) -> int:\n",
    "    return values.len()\n",
    "\n\nconst FROZEN_VALUES: FrozenDict[str, int] = {\"one\": 1}\n",
    "\n\npub def lookup_by_frozen_str(key: FrozenStr) -> int:\n",
    "    return FROZEN_VALUES[key]\n",
    "\n\nconst INT_SET: FrozenSet[int] = {1, 2}\n",
    "const TEXT_SET: FrozenSet[str] = {\"one\", \"two\"}\n",
    "const BYTE_SET: FrozenSet[bytes] = {b\"one\", b\"two\"}\n",
    "\n\npub def set_from_frozen_ints() -> set[int]:\n",
    "    return set(INT_SET)\n",
    "\n\npub def set_from_frozen_text() -> set[str]:\n",
    "    return set(TEXT_SET)\n",
    "\n\npub def set_from_frozen_bytes() -> set[bytes]:\n",
    "    return set(BYTE_SET)\n",
    "\n\npub def indexed_frozen_list_display(values: FrozenList[FrozenList[int]], index: int) -> str:\n",
    "    return f\"{values[index]}\"\n",
    "\n\npub def indexed_frozen_dictionary_display(values: FrozenDict[str, FrozenList[int]], key: str) -> str:\n",
    "    return f\"{values[key]}\"\n",
    "\n\nconst UNIT_KEYS = {(): [1, 2]}\n",
    "\n\npub def unindexed_frozen_dictionary_display() -> str:\n",
    "    values = UNIT_KEYS\n",
    "    return f\"{values[()]}\"\n",
    "\n\nconst FROZEN_POINTS: FrozenDict[tuple[str, int], int] = {(\"a\", 1): 2}\n",
    "\n\npub def lookup_frozen_tuple_key(key: tuple[str, int]) -> int:\n",
    "    if key in FROZEN_POINTS:\n",
    "        return FROZEN_POINTS[key]\n",
    "    return 0\n",
    "\n\nconst NUMBERS: FrozenList[int] = [3, 1, 2]\n",
    "const NAMES: FrozenList[str] = [\"three\", \"one\"]\n",
    "const BUFFERS: FrozenList[bytes] = [b\"three\", b\"one\"]\n",
    "\n\npub def sort_frozen_numbers() -> list[int]:\n",
    "    return sorted(NUMBERS)\n",
    "\n\npub def sort_frozen_names() -> list[str]:\n",
    "    return sorted(NAMES)\n",
    "\n\npub def sort_frozen_buffers() -> list[bytes]:\n",
    "    return sorted(BUFFERS)\n",
    "\n\npub def tally_frozen_list(values: FrozenList[int]) -> int:\n",
    "    mut tally = 0\n",
    "    for item in values:\n",
    "        tally += item\n",
    "    return tally\n",
    "\n\npub def tally_frozen_set(values: FrozenSet[int]) -> int:\n",
    "    mut tally = 0\n",
    "    for item in values:\n",
    "        tally += item\n",
    "    return tally\n",
    "\n\npub def tally_frozen_dict(values: FrozenDict[int, str]) -> int:\n",
    "    mut tally = 0\n",
    "    for key in values:\n",
    "        tally += key\n",
    "    return tally\n",
    "\n\nconst INT_KEYS: FrozenDict[int, bool] = {1: true}\n",
    "const TEXT_KEYS: FrozenDict[str, bool] = {\"one\": true}\n",
    "const BYTE_KEYS: FrozenDict[bytes, bool] = {b\"one\": true}\n",
    "\n\npub def iterate_frozen_int_keys() -> list[int]:\n",
    "    items = (key for key in INT_KEYS)\n",
    "    return list(items)\n",
    "\n\npub def iterate_frozen_text_keys() -> list[str]:\n",
    "    items = (key for key in TEXT_KEYS)\n",
    "    return list(items)\n",
    "\n\npub def iterate_frozen_byte_keys() -> list[bytes]:\n",
    "    items = (key for key in BYTE_KEYS)\n",
    "    return list(items)\n",
    "\n\nmodel BakedField:\n",
    "    text: FrozenStr\n",
    "\n\npub def format_baked_field(value: BakedField) -> str:\n",
    "    return f\"{value.text}\"\n",
    "\n\npub def typed_list_membership(values: list[int], needle: int) -> bool:\n",
    "    return values.contains(needle)\n",
    "\n\npub def typed_borrowed_iterator(values: list[int]) -> list[int]:\n",
    "    cursor = values.iter()\n",
    "    return list(cursor)\n",
    "\n\npub def typed_text_enumeration(value: str) -> int:\n",
    "    return len(enumerate(value))\n",
    "\n\npub def typed_bytes_enumeration(value: bytes) -> int:\n",
    "    return len(enumerate(value))\n",
    "\n\npub def typed_text_checkpoints(text: str, times: int) -> str:\n",
    "    mut result = \"\"\n",
    "    for index in range(times):\n",
    "        result = text[index]\n",
    "    return result\n",
    "\n\npub def typed_boolean_sum(values: list[bool]) -> int:\n",
    "    return sum(values)\n",
    "\n\npub def typed_integer_sum(values: list[int]) -> int:\n",
    "    return sum(values)\n",
    "\n\npub def typed_float_sort(values: list[float]) -> list[float]:\n",
    "    return sorted(values)\n",
    "\n\npub def typed_slice_join(values: list[str]) -> str:\n",
    "    return \"/\".join(values)\n",
    "\n\npub def owned_frozen_key(key: str) -> int:\n",
    "    return FROZEN_VALUES[key]\n",
    "\n\npub def native_slice_count(values: list[int]) -> int:\n",
    "    return values.count(2)\n",
    "\n\npub def native_slice_position(values: list[int]) -> int:\n",
    "    return values.index(2)\n",
    "\n\npub def native_slice_item(values: list[int]) -> int:\n",
    "    return values[1]\n",
    "\n\npub def native_frozen_difference(left: FrozenSet[int], right: FrozenSet[int]) -> bool:\n",
    "    return left != right\n",
    "\n\nenum OperandState(str):\n",
    "    Ready = \"ready\"\n",
    "    Busy = \"busy\"\n",
    "\n\npub def native_state_message(value: OperandState) -> str:\n",
    "    return value.message()\n",
    "\n\ndef native_float_source() -> Generator[float]:\n",
    "    yield 1.5\n",
    "    yield 2.5\n",
    "\n\npub def native_generator_sum() -> float:\n",
    "    return native_float_source().sum()\n",
);

/// Claim the same cold sibling-module scalar through the resident and transferred body providers.
#[test]
fn sibling_literal_scalar_has_the_same_checked_native_read_in_both_placements() -> Result<(), Box<dyn std::error::Error>>
{
    use incan_mir_plan_native::{Constant, OperandKind, PlanType};

    let directory = tempfile::tempdir()?;
    let root = directory.path();
    let source = root.join("main.incn");
    std::fs::write(
        &source,
        "from reader import read, combine\nfrom provider import store_values\n\ndef main() -> None:\n    println(read())\n    assert combine(0) == 8\n    store_values(11)\n",
    )?;
    std::fs::write(
        root.join("reader.incn"),
        concat!(
            "from provider import VALUE, OTHER, ENABLED\n\n",
            "pub def read() -> int:\n    return VALUE\n\n",
            "pub def combine(offset: int) -> int:\n",
            "    first = VALUE\n    assert ENABLED\n",
            "    if ENABLED:\n        return VALUE + OTHER + offset\n    return first\n",
        ),
    )?;
    std::fs::write(
        root.join("provider.incn"),
        concat!(
            "pub static VALUE: int = 3\n",
            "pub static OTHER: int = 5\n",
            "pub static ENABLED: bool = True\n",
            "static initialized: int = initial()\n\n",
            "def initial() -> int:\n    return 5\n\n",
            "pub def store_values(value: int) -> None:\n    VALUE = value\n    initialized = value\n",
        ),
    )?;
    let descriptor = crate::adapter::tests::describe_native_fixture(&source, "release")?;
    let bakery = root.join("native-bakery");
    std::fs::create_dir(&bakery)?;
    let (resident, _resident_stage) =
        crate::frontend::prepare_fixture_sibling_scalar(&source, &descriptor, &root.join("resident"), &bakery, false)?;
    let (transferred, _transfer_stage) = crate::frontend::prepare_fixture_sibling_scalar(
        &source,
        &descriptor,
        &root.join("transferred"),
        &bakery,
        true,
    )?;
    let from_reader = |header: &CallableHeader| {
        std::path::Path::new(header.span.file.as_str())
            .file_name()
            .is_some_and(|file| file == "reader.incn")
    };
    let reader = |header: &CallableHeader| from_reader(header) && header.parameters.is_empty();
    let path = "incan_native_runtime::read_static_int_in_unit";
    let resident_body = claim_fixture_body(&resident, reader)?;
    let transferred_body = claim_fixture_body(&transferred, reader)?;
    assert!(**resident_body == **transferred_body);
    for native in [&resident, &transferred] {
        let declaration = native
            .declarations()
            .0
            .externals
            .iter()
            .find(|external| external.path == path)
            .ok_or("prepared sibling scalar has no runtime declaration")?;
        assert_eq!(declaration.parameters, [PlanType::U64, PlanType::Int, PlanType::Int]);
        assert_eq!(declaration.return_type, PlanType::Int);
    }
    let read = resident_body.blocks.iter().any(|block| {
        matches!(&block.terminator.kind, TerminatorKind::Call(callee, inputs, ..)
            if matches!(&callee.kind, CalleeKind::External(name) if name == path)
                && matches!(inputs.as_slice(), [_, _, initial]
                    if matches!(initial.kind, OperandKind::Literal(Constant::Int(3)))))
    });
    assert!(read, "sibling scalar lost the selected literal runtime read");
    let combiner = |header: &CallableHeader| from_reader(header) && header.parameters.len() == 1;
    let resident_operands = claim_fixture_body(&resident, combiner)?;
    let transferred_operands = claim_fixture_body(&transferred, combiner)?;
    assert!(**resident_operands == **transferred_operands);
    let int_reads = resident_operands
        .blocks
        .iter()
        .filter(|block| {
            matches!(&block.terminator.kind, TerminatorKind::Call(callee, ..)
            if matches!(&callee.kind, CalleeKind::External(name) if name == path))
        })
        .count();
    assert_eq!(
        int_reads, 3,
        "the checked use and two binary inputs each load their scalar"
    );
    let setter = |header: &CallableHeader| {
        std::path::Path::new(header.span.file.as_str())
            .file_name()
            .is_some_and(|file| file == "provider.incn")
            && matches!(header.parameters.as_slice(), [parameter] if parameter.ty == PlanType::Int)
            && header.return_type == PlanType::Unit
    };
    let resident_write = claim_fixture_body(&resident, setter)?;
    let transferred_write = claim_fixture_body(&transferred, setter)?;
    assert!(**resident_write == **transferred_write);
    let emitted = |check: fn(&CalleeKind) -> bool| {
        resident_write
            .blocks
            .iter()
            .any(|block| matches!(&block.terminator.kind, TerminatorKind::Call(callee, ..) if check(&callee.kind)))
    };
    assert!(emitted(|kind| matches!(kind, CalleeKind::External(path)
        if path == "incan_native_runtime::write_static_int_in_unit")));
    assert!(emitted(|kind| matches!(kind, CalleeKind::StaticStore(_))));
    Ok(())
}

/// Compare the exact roster and requested effects of the stored protocol's normal library operations.
#[test]
fn stored_operations_declare_the_calls_they_lower() -> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let directory = directory.path();
    let source = write_stored_operations_fixture(directory)?;
    let description = crate::adapter::tests::describe_native_fixture(&source, "release")?;
    let bakery = match std::env::var_os("INCAN_BAKERY") {
        Some(configured) => std::path::PathBuf::from(configured),
        None => crate::adapter::tests::native_fixture_home()?.join("bakery"),
    };
    let (native, _staging) = crate::frontend::prepare_fixture_native(
        &source,
        &description,
        &directory.join("libstored_probe.rlib"),
        &bakery,
        &["src/lib.incn", "src/path_probe.incn"],
    )?;
    verify_body_externals(&native, "rejects_registry", &["incan_std_primitives::strings::str_eq"])?;
    verify_body_externals(&native, "join_retained_field", &["incan_native_runtime::join_text"])?;
    verify_body_externals(&native, "debug_retained_slice", &[])?;
    verify_frozen_operations(&native)?;
    for (body, operation) in [
        ("owned_frozen_key", "alloc::string::String::as_str"),
        ("native_slice_count", "incan_std_primitives::collections::list_count"),
        ("native_slice_position", "incan_std_primitives::collections::list_index"),
        ("native_slice_item", "incan_std_primitives::collections::list_get"),
        ("native_frozen_difference", "incan_native_runtime::unequal_model"),
        ("native_state_message", "incan_native_runtime::clone_text_slice"),
        ("native_generator_sum", "core::iter::Sum::sum"),
    ] {
        verify_body_externals(&native, body, &[operation])?;
    }
    for (body, operation) in [
        (
            "typed_list_membership",
            "incan_std_primitives::collections::list_contains",
        ),
        ("typed_borrowed_iterator", "incan_std_primitives::iter::borrowed_list"),
        ("typed_text_enumeration", "incan_native_runtime::enumerate_text"),
        ("typed_bytes_enumeration", "incan_native_runtime::enumerate_bytes"),
        ("typed_text_checkpoints", "incan_native_runtime::empty_list"),
        ("typed_boolean_sum", "incan_native_runtime::sum_list"),
        ("typed_integer_sum", "incan_native_runtime::sum_list"),
        ("typed_float_sort", "incan_native_runtime::sorted_float"),
        ("typed_slice_join", "incan_std_primitives::strings::str_join"),
    ] {
        verify_body_externals(&native, body, &[operation])?;
    }
    verify_body_externals(
        &native,
        "add_indexed_set",
        &[
            "incan_std_primitives::collections::dict_get_mut_with_key_text",
            "incan_native_runtime::insert_set",
        ],
    )?;
    verify_stored_operations(&native)?;
    verify_body_externals(&native, "linked_inferred_shared_callback", &[])?;
    verify_body_externals(&native, "local_inferred_shared_callback", &[])?;
    verify_optional_callable(&native)?;
    verify_body_externals(
        &native,
        "has_entry",
        &["incan_std_primitives::collections::dict_get_with_key_text"],
    )?;
    for (name, method) in [
        ("nested_default", "incan_std_primitives::collections::dict_find_or"),
        ("nested_optional", "incan_std_primitives::collections::dict_find"),
        ("nested_keys", "incan_native_runtime::keys_dict"),
        ("nested_values", "incan_native_runtime::values_dict"),
    ] {
        verify_body_externals(
            &native,
            name,
            &["incan_std_primitives::collections::dict_get_with_key_text", method],
        )?;
    }
    verify_body_externals(
        &native,
        "append_entries",
        &["incan_std_primitives::collections::dict_get_with_key_text"],
    )?;
    verify_body_externals(
        &native,
        "read_frozen_name",
        &[
            "incan_native_runtime::frozen_dict_str_contains",
            "incan_native_runtime::frozen_dict_str_get",
        ],
    )?;
    verify_oven_collection_declarations(&native)
}

/// Write the one consumer and its callback provider for the stored operation probe.
fn write_stored_operations_fixture(directory: &std::path::Path) -> std::io::Result<std::path::PathBuf> {
    let source = directory.join("src/lib.incn");
    std::fs::create_dir(directory.join("src"))?;
    std::fs::write(
        directory.join("loaf.toml"),
        concat!(
            "[project]\nname = \"stored_probe\"\nversion = \"0.1.0\"\n",
            "[dependencies]\ncallback_provider = { path = \"callback-provider\" }\n",
        ),
    )?;
    let provider = directory.join("callback-provider");
    std::fs::create_dir_all(provider.join("src"))?;
    std::fs::write(
        provider.join("loaf.toml"),
        "[project]\nname = \"callback_provider\"\nversion = \"0.1.0\"\n",
    )?;
    std::fs::write(provider.join("src/lib.incn"), stored_source::CALLBACK_PROVIDER)?;
    std::fs::write(&source, format!("{}{OVEN_OPERATIONS}", stored_source::SOURCE))?;
    std::fs::write(directory.join("src/path_probe.incn"), stored_source::PATH_PROBE)?;
    Ok(source)
}

/// Check the collection and cloning calls used by the Oven operations in the fixture.
fn verify_oven_collection_declarations(native: &CheckedNativeCompilation) -> Result<(), Box<dyn std::error::Error>> {
    verify_model_clone(native, "list_indexed_fields")?;
    verify_model_clone(native, "optional_path_argument")?;
    verify_body_externals(native, "retain_workspace", &["core::clone::Clone::clone"])?;
    // The comprehension walks the entries of `references`, and `references[key]` with the key the walk polled reads
    // the value of that entry through the walk's own reference: no lookup hashes the key again.
    verify_body_externals(
        native,
        "retained_json_objects",
        &[
            "core::iter::IntoIterator::into_iter",
            "core::iter::Iterator::next",
            "incan_native_runtime::insert_dict",
        ],
    )?;
    verify_body_omits(
        native,
        "retained_json_objects",
        "incan_std_primitives::collections::dict_get_with_key_text",
    )?;
    verify_body_externals(
        native,
        "measured_dictionary_entry",
        &["incan_native_runtime::length_list", "incan_native_runtime::get_list"],
    )?;
    verify_body_externals(
        native,
        "nested_length",
        &["incan_native_runtime::get_list", "incan_native_runtime::length_list"],
    )?;
    verify_body_externals(
        native,
        "checks_stage_membership",
        &[
            "core::convert::AsRef::as_ref",
            "incan_std_primitives::collections::list_contains",
        ],
    )?;
    verify_static_change(native, "remember_child", "incan_native_runtime::append_list")?;
    verify_body_externals(native, "remembered_labels", &["incan_native_runtime::length_list"])?;
    verify_body_externals(native, "remembered_slice", &["incan_native_runtime::slice_list_view"])?;
    verify_body_externals(native, "default_label_queue", &[])?;
    verify_body_externals(native, "combine_labels_from_cells", &[])?;
    verify_body_externals(native, "display_carrier", &["incan_native_runtime::format_carrier"])?;
    verify_body_externals(native, "display_path_text", &["incan_native_runtime::clone_text_slice"])?;
    verify_body_externals(
        native,
        "replace_frozen_text",
        &[
            "incan_native_runtime::format_frozen",
            "incan_native_runtime::replace_text",
        ],
    )?;
    verify_body_externals(native, "square_root", &["f64::sqrt"])?;
    verify_body_externals(
        native,
        "selected_function_default",
        &["incan_native_runtime::empty_dict"],
    )?;
    verify_body_externals(native, "selected_method_default", &["incan_native_runtime::empty_list"])
}

/// Compare frozen conversions, observations and length reads with their checked native declarations.
fn verify_frozen_operations(native: &CheckedNativeCompilation) -> Result<(), Box<dyn std::error::Error>> {
    verify_body_externals(
        native,
        "indexed_frozen_byte_length",
        &[
            "incan_native_runtime::borrow_frozen_list",
            "incan_native_runtime::length_frozen_bytes",
        ],
    )?;
    verify_body_externals(
        native,
        "const_frozen_lengths",
        &[
            "incan_native_runtime::frozen_list_length_ref",
            "incan_native_runtime::borrow_frozen_list",
            "incan_native_runtime::length_frozen_bytes",
        ],
    )?;
    verify_body_externals(
        native,
        "frozen_set_length",
        &["incan_native_runtime::frozen_set_length_ref"],
    )?;
    verify_body_externals(
        native,
        "frozen_dictionary_length",
        &["incan_native_runtime::frozen_dict_length_ref"],
    )?;
    verify_body_externals(
        native,
        "lookup_by_frozen_str",
        &[
            "incan_std_primitives::frozen::FrozenStr::as_str",
            "incan_native_runtime::frozen_dict_str_get",
        ],
    )?;
    // `set(x)` of a frozen set collects through the loop a `for` over it lowers to: it reads each item at its
    // position and inserts it, with no snapshot list in between.
    for body in ["set_from_frozen_ints", "set_from_frozen_text", "set_from_frozen_bytes"] {
        verify_body_externals(
            native,
            body,
            &[
                "incan_native_runtime::frozen_set_length_ref",
                "incan_native_runtime::frozen_set_item",
                "incan_native_runtime::insert_set",
            ],
        )?;
    }
    verify_body_externals(
        native,
        "indexed_frozen_list_display",
        &["incan_native_runtime::borrow_frozen_list"],
    )?;
    verify_body_externals(
        native,
        "indexed_frozen_dictionary_display",
        &["incan_native_runtime::borrow_indexed_frozen_dict"],
    )?;
    verify_body_externals(
        native,
        "unindexed_frozen_dictionary_display",
        &["incan_native_runtime::borrow_frozen_dict"],
    )?;
    verify_body_externals(
        native,
        "lookup_frozen_tuple_key",
        &[
            "incan_native_runtime::frozen_dict_indexed_contains_by",
            "incan_native_runtime::borrow_indexed_frozen_dict_by",
        ],
    )?;
    for (body, accessor) in [
        ("sort_frozen_numbers", "incan_native_runtime::frozen_list_items"),
        ("sort_frozen_names", "incan_native_runtime::frozen_list_text_items"),
        ("sort_frozen_buffers", "incan_native_runtime::frozen_list_byte_items"),
        ("tally_frozen_list", "incan_native_runtime::frozen_list_item"),
        ("tally_frozen_set", "incan_native_runtime::frozen_set_item"),
        ("tally_frozen_dict", "incan_native_runtime::frozen_dict_key"),
        ("iterate_frozen_int_keys", "incan_native_runtime::frozen_dict_keys"),
        (
            "iterate_frozen_text_keys",
            "incan_native_runtime::frozen_dict_text_keys",
        ),
        (
            "iterate_frozen_byte_keys",
            "incan_native_runtime::frozen_dict_byte_keys",
        ),
        // The frozen field is lent to the interpolation in place, not formatted into a copy first.
        ("format_baked_field", "incan_std_primitives::frozen::FrozenStr::as_str"),
    ] {
        verify_body_externals(native, body, &[accessor])?;
    }
    Ok(())
}

/// Demand one checked function and verify the exact native call paths it requested.
fn verify_body_externals(
    native: &CheckedNativeCompilation,
    name: &str,
    accessors: &[&str],
) -> Result<(), Box<dyn std::error::Error>> {
    verify_externals(native, name, |header| header.name.ends_with(name), accessors)
}

/// Demand one checked function and verify that it never requests the native call `absent`.
fn verify_body_omits(
    native: &CheckedNativeCompilation,
    name: &str,
    absent: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let body = claim_fixture_body(native, |header| header.name.ends_with(name))?;
    let requested = body.blocks.iter().any(|block| match &block.terminator.kind {
        TerminatorKind::Call(callee, ..) => matches!(
            &callee.kind,
            CalleeKind::External(path) | CalleeKind::Instantiated(path, ..) if path.as_str() == absent
        ),
        _ => false,
    });
    assert!(!requested, "{name} requested {absent}");
    Ok(())
}

/// Demand a checked function that changes a static's collection where it is stored: under the static's guard it runs
/// an accessor of its own, and that accessor requests `operation`.
fn verify_static_change(
    native: &CheckedNativeCompilation,
    name: &str,
    operation: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let accessor = format!("{name}__incan_projected_write");
    let body = claim_fixture_body(native, |header| header.name.ends_with(name))?;
    assert!(
        body.blocks.iter().any(|block| {
            matches!(&block.terminator.kind, TerminatorKind::Call(callee, ..)
                if matches!(&callee.kind, CalleeKind::StaticMethod(_, method) if method.contains(&accessor)))
        }),
        "{name} did not change its static under the guard"
    );
    verify_externals(native, name, |header| header.name.contains(&accessor), &[operation])
}

/// Demand the checked function that `matches_owner` selects and verify the exact native call paths it requested.
fn verify_externals(
    native: &CheckedNativeCompilation,
    name: &str,
    matches_owner: impl Fn(&CallableHeader) -> bool,
    accessors: &[&str],
) -> Result<(), Box<dyn std::error::Error>> {
    let body = claim_fixture_body(native, matches_owner)?;
    let calls = body
        .blocks
        .iter()
        .filter_map(|block| match &block.terminator.kind {
            TerminatorKind::Call(callee, ..) => match &callee.kind {
                CalleeKind::External(path) | CalleeKind::Instantiated(path, ..) => Some(path.as_str()),
                _ => None,
            },
            _ => None,
        })
        .collect::<Vec<_>>();
    for accessor in accessors {
        assert!(calls.contains(accessor), "{name} did not request {accessor}: {calls:?}");
        println!("checked-native-body\t{name}\t{accessor}");
    }
    Ok(())
}

/// Open the exact checked owner through the fixture's admitted native declaration and body provider.
fn claim_fixture_body(
    native: &CheckedNativeCompilation,
    matches_owner: impl Fn(&CallableHeader) -> bool,
) -> Result<std::sync::Arc<incan_mir_plan_native::PositionedFunction>, Box<dyn std::error::Error>> {
    let (plan, headers, _) = native.declarations();
    let declarations =
        DeclarationInputs::from_parts(plan, CallableDeclarations::Headers(headers), &native.roster().indexes);
    let Some(position) = headers.iter().position(matches_owner) else {
        return Err(format!(
            "fixture has no selected callable in {:?}",
            headers
                .iter()
                .map(|header| (&header.name, header.span.file.as_str()))
                .collect::<Vec<_>>()
        )
        .into());
    };
    Ok(native.body_provider().claim(position, &declarations)?)
}

/// Demand a checked body that needs to materialize an owned nominal from borrowed storage.
fn verify_model_clone(native: &CheckedNativeCompilation, name: &str) -> Result<(), Box<dyn std::error::Error>> {
    let (plan, headers, _) = native.declarations();
    let declarations =
        DeclarationInputs::from_parts(plan, CallableDeclarations::Headers(headers), &native.roster().indexes);
    let position = headers
        .iter()
        .position(|header| header.name.ends_with(name))
        .ok_or_else(|| format!("the native copy fixture has no declared function {name}"))?;
    let body = native.body_provider().claim(position, &declarations)?;
    assert!(body.blocks.iter().any(|block| {
        matches!(&block.terminator.kind, TerminatorKind::Call(callee, ..)
            if matches!(&callee.kind, CalleeKind::CloneModel(..)))
    }));
    Ok(())
}

/// Demand a constructor that moves a function pointer through an optional owning callable field.
fn verify_optional_callable(native: &CheckedNativeCompilation) -> Result<(), Box<dyn std::error::Error>> {
    let (plan, headers, _) = native.declarations();
    let declarations =
        DeclarationInputs::from_parts(plan, CallableDeclarations::Headers(headers), &native.roster().indexes);
    let position = headers
        .iter()
        .position(|header| header.name.ends_with("register_callback"))
        .ok_or("the optional callable fixture has no declared constructor caller")?;
    let body = native.body_provider().claim(position, &declarations)?;
    assert!(body.blocks.iter().any(|block| {
        matches!(&block.terminator.kind, TerminatorKind::Call(callee, ..)
            if matches!(&callee.kind, CalleeKind::Planned(owner)
                if owner.starts_with("__incan_pointer_closure_") && declarations.function(owner).is_some()))
    }));
    Ok(())
}

/// The checked operation probes and the first authored callback each one selects.
const STORED_OPERATIONS: &[(&str, &str)] = &[
    ("walk_model", "begin_model"),
    ("restore_model", "begin_model"),
    ("walk_sequence", "begin_sequence"),
    ("restore_sequence", "begin_sequence"),
    ("walk_optional", "some"),
    ("restore_optional", "some"),
    ("walk_tuple", "begin_sequence"),
    ("restore_tuple", "begin_sequence"),
    ("walk_set", "begin_sequence"),
    ("restore_set", "begin_sequence"),
    ("walk_dictionary", "begin_dict"),
    ("restore_dictionary", "begin_dict"),
    ("walk_enum", "begin_variant"),
    ("restore_enum", "begin_variant"),
    ("walk_result", "begin_variant"),
    ("restore_result", "begin_variant"),
    ("walk_union", "member"),
    ("restore_union", "member"),
    ("walk_newtype", "integer"),
    ("restore_newtype", "integer"),
    ("walk_scalar", "bool"),
    ("restore_scalar", "bool"),
    ("walk_decimal", "decimal"),
    ("restore_decimal", "decimal"),
    ("walk_frozen", "begin_sequence"),
    ("walk_frozen_set", "begin_sequence"),
    ("walk_frozen_dict", "begin_dict"),
    ("walk_text", "str"),
    ("restore_text", "str"),
    ("walk_bytes", "bytes"),
    ("restore_bytes", "bytes"),
    ("walk_frozen_text", "str"),
    ("walk_frozen_bytes", "bytes"),
    ("report_shape", ""),
];

/// Resolve each probe through its authored entry or its selected generic specialization.
fn verify_stored_operations(native: &CheckedNativeCompilation) -> Result<(), Box<dyn std::error::Error>> {
    let (plan, headers, _) = native.declarations();
    let declarations =
        DeclarationInputs::from_parts(plan, CallableDeclarations::Headers(headers), &native.roster().indexes);
    let mut selected_calls = Vec::new();
    let mut anchors = Vec::new();
    for &(name, first_callback) in STORED_OPERATIONS {
        let root = headers
            .iter()
            .position(|header| header.name.ends_with(name))
            .ok_or_else(|| format!("{name} has no checked declaration"))?;
        let body = native.body_provider().claim(root, &declarations).map_err(|why| {
            let admitted = headers
                .iter()
                .filter(|header| authored_at(header.span.line, "field"))
                .map(|header| (&header.span, &header.return_type))
                .collect::<Vec<_>>();
            format!(
                "{name} ({} declared native effects, field callbacks {admitted:?}): {why}",
                headers[root].native_effects.len()
            )
        })?;
        let source = &headers[root].span.file;
        let specialization = body.blocks.iter().find_map(|block| {
            let TerminatorKind::Call(callee, ..) = &block.terminator.kind else {
                return None;
            };
            let CalleeKind::Planned(owner) = &callee.kind else {
                return None;
            };
            headers.iter().position(|header| {
                &header.name == owner
                    && &header.span.file == source
                    && (authored_at(header.span.line, "visit_stored") || authored_at(header.span.line, "read_stored"))
            })
        });
        let (position, body) = if let Some(position) = specialization {
            (
                position,
                native
                    .body_provider()
                    .claim(position, &declarations)
                    .map_err(|why| format!("{name} specialization {}: {why}", headers[position].name))?,
            )
        } else {
            (root, body)
        };
        let mut selected = false;
        let mut borrowed_metadata = false;
        let mut targets = Vec::new();
        for block in &body.blocks {
            let TerminatorKind::Call(callee, _, destination, ..) = &block.terminator.kind else {
                continue;
            };
            match &callee.kind {
                CalleeKind::Planned(owner) => {
                    let declared = declarations.function(owner);
                    let declared = declared.ok_or_else(|| format!("{name} did not declare {owner}"))?;
                    if destination.projection == Projection::Whole {
                        let stored = &body.locals[usize::try_from(destination.local)?].ty;
                        assert_eq!(stored, declared.return_type, "{name} stores the result of {owner}");
                    }
                    if let Some(header) = headers.iter().find(|header| &header.name == owner) {
                        targets.push((&header.name, &header.span));
                        if &header.span.file == source && authored_at(header.span.line, first_callback) {
                            selected = true;
                            anchors.push(callee.span.clone());
                        }
                    }
                }
                CalleeKind::ShapeMetadata(..) | CalleeKind::CloneModel(..) => {
                    assert!(
                        headers[position]
                            .native_effects
                            .iter()
                            .any(|declared| declared.kind == callee.kind),
                        "{name} did not declare the native effect requested at {:?}",
                        callee.span
                    );
                    selected |= first_callback.is_empty() && matches!(callee.kind, CalleeKind::ShapeMetadata(..));
                }
                CalleeKind::External(path) | CalleeKind::Instantiated(path, ..) => {
                    borrowed_metadata |= path == "incan_native_runtime::borrow_frozen_list";
                    selected_calls.push(callee.clone());
                }
                _ => {}
            }
        }
        assert!(selected, "{name} did not lower {first_callback:?} through {targets:?}");
        if name == "walk_model" {
            assert!(
                borrowed_metadata,
                "stored model traversal did not borrow its frozen field metadata"
            );
            println!("checked-native-body\twalk_model\tincan_native_runtime::borrow_frozen_list");
        }
    }
    verify_declared_externals(plan, &selected_calls, &anchors)
}

/// Resolve an emitted symbol by its checked declaration line rather than by a guessed mangling.
fn authored_at(line: i64, name: &str) -> bool {
    let Some(index) = line.checked_sub(1).and_then(|line| usize::try_from(line).ok()) else {
        return false;
    };
    stored_source::SOURCE.lines().nth(index).is_some_and(|line| {
        line.trim_start()
            .strip_prefix("def ")
            .and_then(|def| def.strip_prefix(name))
            .is_some_and(|rest| rest.starts_with(['(', '[']))
    })
}

/// A stored operation declares exactly the external equations requested by its emitted calls.
fn verify_declared_externals(
    plan: &Plan,
    calls: &[Callee],
    anchors: &[incan_mir_plan_native::SourceSpan],
) -> Result<(), Box<dyn std::error::Error>> {
    for declared in plan
        .externals
        .iter()
        .filter(|external| anchors.contains(&external.span))
    {
        let selected = calls.iter().any(|callee| {
            callee.span == declared.span
                && match &callee.kind {
                    CalleeKind::External(path) => &declared.path == path && declared.type_arguments.is_empty(),
                    CalleeKind::Instantiated(path, types) => {
                        &declared.path == path && &declared.type_arguments == types
                    }
                    _ => false,
                }
        });
        assert!(
            selected,
            "stored preparation declared an unused native call {declared:?}"
        );
    }
    Ok(())
}
