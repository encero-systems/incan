//! Explicit loops and bodies, carried views, ownership modes, receiver contracts and field views.

use super::{InputFlow, checked, flow_summary};

/// Loops over explicit inputs execute under the conditional profile: a loop reads each item of a borrowed input,
/// and an owned input or local may be transferred inside a loop whose break leaves it before a second iteration.
#[test]
fn explicit_loops_execute_under_the_conditional_profile() -> Result<(), Box<dyn std::error::Error>> {
    for source in [
        "def total(values: Borrowed[list[int]]) -> int:\n    mut sum = 0\n    for value in values:\n        sum += value\n    return sum\n",
        "def consume(text: Owned[str]) -> None:\n    pass\ndef maybe(text: Owned[str], rounds: Borrowed[list[int]]) -> None:\n    for _round in rounds:\n        consume(text)\n        break\n",
        "def consume(value: Owned[str]) -> None:\n    pass\ndef main(flag: bool) -> None:\n    value = \"owner\"\n    if flag:\n        while flag:\n            consume(value)\n            break\n",
    ] {
        let checker = checked(source)?;
        assert!(checker.errors.is_empty(), "{source}: {:?}", checker.errors);
    }
    Ok(())
}

/// `?` continues with the success payload and leaves on the error, like a `return`; `Ok`, `Err` and `Some`
/// construct a fresh carrier from an owned payload; a `match` on a fresh carrier starts every arm from the
/// evaluated scrutinee and binds its payload as a fresh owner.
#[test]
fn explicit_bodies_propagate_construct_and_match_results() -> Result<(), Box<dyn std::error::Error>> {
    let declarations = "def size(text: Owned[str]) -> Result[int, str]:\n    if len(text) == 0:\n        return Err(\"empty\")\n    return Ok(len(text))\n";
    for body in [
        "def both(text: Owned[str], other: Owned[str]) -> Result[int, str]:\n    first = size(text)?\n    second = size(other)?\n    return Ok(first + second)\n",
        "def describe(text: Owned[str]) -> str:\n    match size(text):\n        Ok(count) => return f\"{count}\"\n        Err(message) => return message\n",
        "def keep(value: Owned[str]) -> None:\n    pass\ndef route(text: Owned[str], other: Owned[str]) -> None:\n    match size(text):\n        Ok(_) => keep(other)\n        Err(_) => pass\n",
        "def maybe(text: Owned[str], keep: bool) -> Option[str]:\n    if keep:\n        return Some(f\"{text}!\")\n    return None\n",
    ] {
        let checker = checked(&format!("{declarations}{body}"))?;
        assert!(
            checker.errors.is_empty(),
            "{body}: {:?} {:?}",
            checker.errors,
            flow_summary(&checker)
        );
    }
    let refused = checked(&format!(
        "{declarations}def twice(text: Owned[str]) -> Result[int, str]:\n    first = size(text)?\n    second = size(text)?\n    return Ok(first + second)\n"
    ))?;
    assert!(
        refused
            .errors
            .iter()
            .any(|error| error.stable_code() == Some("INCAN-T0126")),
        "{:?}",
        refused.errors
    );
    // A carrier consumes an owned payload through the same checked move as an explicit owned call argument, and
    // receives a copy of a borrowed one, as a list or tuple element does (RFC 164).
    let accepted = checked("def wrap(text: Owned[str]) -> Option[str]:\n    return Some(text)\n")?;
    assert!(accepted.errors.is_empty(), "{:?}", accepted.errors);
    let copied =
        checked("def wrap(text: Borrowed[str], proof: Owned[int] = 0) -> Option[str]:\n    return Some(text)\n")?;
    assert!(copied.errors.is_empty(), "{:?}", copied.errors);
    Ok(())
}

/// RFC 164's fallible buffer: a view carried in a `Result` comes out of its carrier with `?`, chains into the next
/// call, propagates its error through every caller, and leaves the owner usable for recovery once the failed
/// operation's borrows end. A carried view must still carry its declared source place.
#[test]
fn carried_views_propagate_and_recover() -> Result<(), Box<dyn std::error::Error>> {
    let shared =
        checked("def view(value: Borrowed[str]) -> Result[Borrowed[str], str] from value:\n    return Ok(value)\n")?;
    assert!(
        shared.errors.is_empty(),
        "{:?} {:?}",
        shared.errors,
        flow_summary(&shared)
    );
    let buffer = "class SampleBuffer:\n    pub capacity: int\n    pub samples: list[int]\n\n    pub def append(mut self, sample: int) -> Result[Reference[Self], str] from self:\n        if len(self.samples) >= self.capacity:\n            return Err(\"full\")\n        self.samples.append(sample)\n        return Ok(self)\n\n    pub def append_all(mut self, samples: Borrowed[list[int]]) -> Result[Reference[Self], str] from self:\n        for sample in samples:\n            self.append(sample)?\n        return Ok(self)\n\n";
    let accepted = checked(&format!(
        "{buffer}def fill(mut buffer: BorrowedMut[SampleBuffer]) -> Result[None, str]:\n    (buffer.append(10)?).append_all([20, 30])?\n    return Ok(None)\n\ndef recover() -> Result[None, str]:\n    mut buffer = SampleBuffer(capacity=2, samples=[])\n    match fill(buffer):\n        Ok(_) => println(\"All samples added\")\n        Err(error) =>\n            println(error)\n            assert len(buffer.samples) == 2\n            buffer.capacity = 3\n            buffer.append(30)?\n    assert len(buffer.samples) == 3\n    return Ok(None)\n"
    ))?;
    assert!(
        accepted.errors.is_empty(),
        "{:?} {:?}",
        accepted.errors,
        flow_summary(&accepted)
    );
    // Every call and `?` sees the projected value type, in the checked expression types and in every call-result
    // record Body IR reads: no type still carries the written mode.
    let leaked = accepted
        .type_info
        .expressions
        .expr_types
        .iter()
        .chain(&accepted.type_info.expressions.body_ir_expr_types)
        .chain(&accepted.type_info.calls.body_ir_call_result_types)
        .filter(|(_, ty)| format!("{ty:?}").contains("Reference"))
        .map(|(span, ty)| format!("{span:?}: {ty:?}"))
        .collect::<Vec<_>>();
    assert!(leaked.is_empty(), "{leaked:?}");
    let refused = checked(&format!(
        "{buffer}def other(mut buffer: BorrowedMut[SampleBuffer], mut spare: BorrowedMut[SampleBuffer]) -> Result[Reference[SampleBuffer], str] from buffer:\n    return Ok(spare)\n"
    ))?;
    assert!(
        refused
            .errors
            .iter()
            .any(|error| error.stable_code() == Some("INCAN-T0124")),
        "{:?}",
        refused.errors
    );
    Ok(())
}

/// A builtin list method changes or reads its receiver place in place: an exclusive receiver's field may grow,
/// while a shared input cannot be changed through its borrow.
#[test]
fn explicit_bodies_call_builtin_list_methods_on_places() -> Result<(), Box<dyn std::error::Error>> {
    let accepted = checked(
        "class SampleBuffer:\n    pub capacity: int\n    pub samples: list[int]\n\n    pub def add(mut self, sample: Borrowed[int], proof: Owned[int] = 0) -> bool:\n        self.samples.append(sample)\n        return self.samples.contains(sample)\n\ndef main() -> None:\n    mut buffer = SampleBuffer(capacity=2, samples=[])\n    buffer.add(10)\n    println(len(buffer.samples))\n",
    )?;
    assert!(
        accepted.errors.is_empty(),
        "{:?} {:?}",
        accepted.errors,
        flow_summary(&accepted)
    );
    let refused =
        checked("def grow(values: Borrowed[list[int]], proof: Owned[int] = 0) -> None:\n    values.append(1)\n")?;
    assert!(
        refused
            .errors
            .iter()
            .any(|error| error.message == "Cannot mutate 'values' - parameter is immutable"),
        "{:?} {:?}",
        refused.errors,
        flow_summary(&refused)
    );
    Ok(())
}

/// A plain helper without arguments is an ordinary helper call like one with Copy arguments: a checked body may
/// read its scalar result.
#[test]
fn checked_bodies_call_plain_helpers_without_arguments() -> Result<(), Box<dyn std::error::Error>> {
    let checker = checked(
        "def seven() -> int:\n    return 7\ndef take(text: Owned[str]) -> None:\n    pass\ndef main() -> None:\n    before = seven()\n    take(\"x\")\n    println(before)\n",
    )?;
    assert!(
        checker.errors.is_empty(),
        "{:?} {:?}",
        checker.errors,
        flow_summary(&checker)
    );
    Ok(())
}

/// Printing a list of primitives reaches no nominal display hook, so a checked caller may print the list an
/// exclusive input replaced. A list of models may display through derived or user hooks and stays refused.
#[test]
fn checked_callers_print_lists_of_primitives() -> Result<(), Box<dyn std::error::Error>> {
    let accepted = checked(
        "def collapse(mut values: BorrowedMut[list[int]], proof: Owned[int] = 0) -> None:\n    values = [9]\ndef main() -> None:\n    mut values = [1, 2, 3]\n    collapse(values)\n    println(values)\n",
    )?;
    assert!(accepted.errors.is_empty(), "{:?}", accepted.errors);
    let refused = checked(
        "class Tag:\n    pub name: str\ndef keep(mut tags: BorrowedMut[list[Tag]], proof: Owned[int] = 0) -> None:\n    pass\ndef main() -> None:\n    mut tags = [Tag(name=\"a\")]\n    keep(tags)\n    println(tags)\n",
    )?;
    assert!(
        refused
            .errors
            .iter()
            .any(|error| error.stable_code() == Some("INCAN-T0123")),
        "{:?}",
        refused.errors
    );
    Ok(())
}

/// A transfer inside a loop that can reach another iteration uses an owner the first iteration already moved:
/// the back edge from the body's end, and from a `continue`, carries the transfer to the next one.
#[test]
fn explicit_loops_refuse_a_transfer_another_iteration_repeats() -> Result<(), Box<dyn std::error::Error>> {
    let declarations = "def consume(text: Owned[str]) -> None:\n    pass\n";
    for body in [
        "def again(text: Owned[str], rounds: Borrowed[list[int]]) -> None:\n    for _round in rounds:\n        consume(text)\n",
        "def again(text: Owned[str], flag: bool) -> None:\n    while flag:\n        consume(text)\n",
        "def again(text: Owned[str], flag: bool) -> None:\n    while flag:\n        consume(text)\n        if flag:\n            continue\n        break\n",
    ] {
        let refused = checked(&format!("{declarations}{body}"))?;
        assert!(
            refused
                .errors
                .iter()
                .any(|error| error.stable_code() == Some("INCAN-T0126")),
            "{body}: {:?}",
            refused.errors
        );
    }
    Ok(())
}

/// Reannotation remains outside admission. A method body's alias, an alias returned as the declared view source
/// and a conditional owned local (under the conditional profile) are admitted.
#[test]
fn local_alias_admission_preserves_other_boundaries() -> Result<(), Box<dyn std::error::Error>> {
    for source in [
        "class Counter:\n    value: int\n    pub def read(self, proof: Owned[int] = 0) -> int:\n        let local: Borrowed[int] = self.value\n        return local\n",
        "def read(value: Borrowed[str]) -> Borrowed[str] from value:\n    let local: Borrowed[str] = value\n    return local\n",
        "def read(value: Owned[int], choose: bool) -> int:\n    if choose:\n        let local: Owned[int] = value\n        return local\n    return value\n",
    ] {
        let checker = checked(source)?;
        assert!(checker.errors.is_empty(), "{source}: {:?}", checker.errors);
    }
    for source in [
        "def wrong(proof: Owned[int] = 0) -> int:\n    mut value = 1\n    value: BorrowedMut[int] = 2\n    return value\n",
    ] {
        let checker = checked(source)?;
        assert!(
            checker
                .errors
                .iter()
                .any(|error| error.stable_code() == Some("INCAN-T0123")),
            "{source}: {:?}",
            checker.errors
        );
    }
    local_match_borrows_require_storage()?;
    Ok(())
}

/// A source declaration shadowing a prelude spelling remains an ordinary nominal type.
#[test]
fn shadowed_mode_is_not_an_ownership_contract() -> Result<(), Box<dyn std::error::Error>> {
    let checker = checked(
        "model Borrowed[T]:\n    value: T\ndef identity(value: Borrowed[int]) -> Borrowed[int]:\n    return value\n",
    )?;
    assert!(checker.errors.is_empty(), "{:?}", checker.errors);
    Ok(())
}

/// Every explicit form is refused before executable storage can be selected, also when nested. A nested borrow mode
/// is the native reference instead (RFC 164: `Option[Borrowed[str]]` is `Option[&str]`).
#[test]
fn modes_are_refused_at_every_annotation_depth() -> Result<(), Box<dyn std::error::Error>> {
    for mode in ["Owned", "Reference"] {
        let checker = checked(&format!("def read(value: Option[{mode}[str]]) -> None:\n    pass\n"))?;
        assert!(
            checker
                .errors
                .iter()
                .any(|error| error.stable_code() == Some("INCAN-T0123")),
            "{mode}: {:?}",
            checker.errors
        );
    }
    for mode in ["Borrowed", "BorrowedMut"] {
        let checker = checked(&format!("def read(value: Option[{mode}[str]]) -> None:\n    pass\n"))?;
        assert!(checker.errors.is_empty(), "{mode}: {:?}", checker.errors);
    }
    Ok(())
}

/// Even a single-source signature needs the explicit relationship, and globals cannot fulfill it.
#[test]
fn borrowed_result_source_is_mandatory_and_local_to_signature() -> Result<(), Box<dyn std::error::Error>> {
    for source in [
        "def view(value: Borrowed[str]) -> Borrowed[str]:\n    return value\n",
        "def view(value: Borrowed[str]) -> Result[Borrowed[str], str]:\n    return Ok(value)\n",
        "def view(value: Borrowed[str]) -> FrozenList[Borrowed[str]]:\n    return []\n",
        "const other: str = \"outside\"\ndef view(value: str) -> str from other:\n    return value\n",
    ] {
        let checker = checked(source)?;
        assert!(
            checker
                .errors
                .iter()
                .any(|error| error.stable_code() == Some("INCAN-T0124")),
            "{:?}",
            checker.errors
        );
    }
    Ok(())
}

/// A valid written source is still refused rather than authorizing old copied-result behavior.
#[test]
fn source_relationship_does_not_enable_execution() -> Result<(), Box<dyn std::error::Error>> {
    let checker = checked("def view(value: str) -> str from value:\n    return value\n")?;
    assert!(
        checker
            .errors
            .iter()
            .any(|error| error.stable_code() == Some("INCAN-T0123")),
        "{:?}",
        checker.errors
    );
    Ok(())
}

/// Diagnose a writable place declaration from a read-only source at the source and its permission grant.
#[test]
fn place_binding_requires_writable_source() -> Result<(), Box<dyn std::error::Error>> {
    let checker = checked(
        "model Page:\n    title: str\ndef main() -> None:\n    page = Page(title=\"old\")\n    mut title = page.title\n    title = \"new\"\n",
    )?;
    let error = checker
        .errors
        .iter()
        .find(|error| error.stable_code() == Some("INCAN-T0126"))
        .ok_or("missing INCAN-T0126")?;
    assert!(error.message.contains("requires access not granted"), "{error:?}");
    assert_eq!(error.related_declarations().len(), 1, "{error:?}");
    Ok(())
}

/// A later source read after the last alias use observes the write without a conflict.
#[test]
fn place_binding_allows_source_read_after_loan() -> Result<(), Box<dyn std::error::Error>> {
    let checker = checked(
        "model Page:\n    count: int\ndef changed() -> int:\n    mut page = Page(count=1)\n    mut value: int = page.count\n    value = 2\n    return page.count\ndef independent(flag: bool) -> int:\n    mut page = Page(count=1)\n    mut value = page.count\n    if flag:\n        value = 2\n        return value\n    return page.count\n",
    )?;
    assert!(checker.errors.is_empty(), "{:?}", checker.errors);
    Ok(())
}

/// Keep the overlapping operation and a reachable dependent use for each live place-loan conflict.
#[test]
fn place_binding_reports_live_conflict_sites() -> Result<(), Box<dyn std::error::Error>> {
    let checker = checked(concat!(
        "model Page:\n    count: int\ndef replace() -> int:\n    mut page = Page(count=1)\n    let value = page.count\n    page = Page(count=2)\n    return value\ndef change() -> int:\n    mut values = [1]\n    value = values[0]\n    values[0] = 2\n    return value\ndef read() -> int:\n    mut page = Page(count=1)\n    mut value = page.count\n    before = page.count + 1\n    return before + value\n",
        "model Title:\n    text: str\ndef append() -> str:\n    mut title = Title(text=\"ink\")\n    saved = title.text\n    title.text += \"well\"\n    return saved\n",
    ))?;
    assert_eq!(checker.errors.len(), 4, "{:?}", checker.errors);
    for error in &checker.errors {
        assert_eq!(error.stable_code(), Some("INCAN-T0126"));
        assert_eq!(error.related_spans().len(), 2, "{error:?}");
    }
    Ok(())
}

/// Shared aliases and projections through a borrowed newtype can coexist. A dead exclusive loan leaves its owner
/// available again.
#[test]
fn place_binding_quiet_for_safe_declarations() -> Result<(), Box<dyn std::error::Error>> {
    let checker = checked(concat!(
        "model Page:\n    count: int\ndef main() -> None:\n    mut page = Page(count=1)\n    bare = page.count\n    let saved = page.count\n    println(bare + saved)\n    mut written: int = page.count\n    written = 2\n    println(written)\n    page.count = 3\n    println(page.count)\n",
        "type Label = newtype str\ndef text(input: Borrowed[Option[Label]]) -> str:\n    let held = input\n    return match held:\n        Some(label) => label.0\n        None => \"\"\n",
        "@derive(Clone)\nenum Payload:\n    Binary(bytes)\n    Empty\ndef decode(size: int) -> int:\n    let limit = size\n    row = Payload.Binary(b\"test\")\n    value = match row:\n        Payload.Binary(data) => data\n        _ => return limit\n    return len(value) + limit\n",
        "def precedes[T with (Clone, Ord)](left: T, right: T, size: int) -> bool:\n    let limit = size\n    return left < right and limit > 0\n",
        "enum Category(str):\n    Compiler = \"compiler\"\ndef display(mut proof: BorrowedMut[int], size: int) -> str:\n    let limit = size\n    proof = limit\n    return f\"{Category.Compiler.value()} {limit}\"\n",
        "def lookup(mut proof: BorrowedMut[int], size: int) -> str:\n    mut entries: dict[str, str] = {}\n    entries[\"first\"] = \"value\"\n    let limit = size\n    proof = limit\n    if limit > 0:\n        return entries.get(\"key\", \"default\")\n    return \"\"\n",
        "def print_amount(amount: decimal[3, 1]) -> None:\n    let widened: decimal[4, 2] = amount\n    println(widened)\n",
        "def select(size: int) -> int:\n    let limit = size\n    retained = loop:\n        if limit > 0:\n            break limit\n        break 0\n    return retained\n",
        "def adder(size: int) -> Callable[(int) -> int]:\n    let limit = size + 0\n    return (value) => value + limit\n",
    ))?;
    assert!(checker.errors.is_empty(), "{:?}", checker.errors);
    Ok(())
}

/// A getter borrows its implicit read-only receiver and writes through a mutable receiver can reach its caller.
#[test]
fn place_binding_uses_checked_receiver_permissions() -> Result<(), Box<dyn std::error::Error>> {
    let checker = checked(
        "class Page:\n    count: int\n    property stored -> int:\n        mut value = self.count\n        return value\n    def change(mut self) -> None:\n        mut local = self.count\n        local = 2\n",
    )?;
    let [error] = checker.errors.as_slice() else {
        return Err(format!("expected only the getter to be refused: {:?}", checker.errors).into());
    };
    assert_eq!(error.stable_code(), Some("INCAN-T0126"));
    assert!(error.message.contains("requires access not granted"), "{error:?}");
    Ok(())
}

/// A mutable tuple owner allows replacement of the tuple, while its slots grant only shared loans.
#[test]
fn place_binding_preserves_tuple_slot_permissions() -> Result<(), Box<dyn std::error::Error>> {
    let checker = checked(
        "def shared() -> int:\n    mut pair = (1, 2)\n    let left, right = pair\n    println(pair[-1])\n    return left + right\ndef writable() -> int:\n    mut pair = (1, 2)\n    mut left, right = pair\n    mut first = pair[0]\n    return left + right + first\n",
    )?;
    let [error] = checker.errors.as_slice() else {
        return Err(format!("expected the scalar index to be refused: {:?}", checker.errors).into());
    };
    assert_eq!(error.stable_code(), Some("INCAN-T0126"));
    Ok(())
}

/// Abstract and concrete receiver sources share checked slots; concrete field paths retain their declaration.
/// Both returned views are executable.
#[test]
fn receiver_contracts_cover_abstract_and_concrete_methods() -> Result<(), Box<dyn std::error::Error>> {
    for (source, fields) in [
        ("pub trait Reader:\n    def view(self) -> Borrowed[Self] from self\n", 0),
        (
            "pub class Page:\n    title: str\n    pub def view(self) -> Borrowed[str] from self.title:\n        return self.title\n",
            1,
        ),
    ] {
        let checker = checked(source)?;
        let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        let program = crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?;
        let exports = crate::library_exports::collect_checked_public_exports(&program, &checker);
        let methods = match &exports.first().ok_or("missing public owner")?.kind {
            crate::library_exports::CheckedExportKind::Class(owner) => &owner.methods,
            crate::library_exports::CheckedExportKind::Trait(owner) => &owner.methods,
            _ => return Err("wrong owner kind".into()),
        };
        assert!(methods.first().ok_or("missing public method")?.ownership.is_some());
        let contract = checker
            .type_info
            .declarations
            .ownership_contracts
            .values()
            .next()
            .ok_or("missing method contract")?;
        let dependency = contract.result_source.as_ref().ok_or("missing receiver source")?;
        assert_eq!(dependency.slot, crate::ownership_metadata::SourceSlot::Receiver);
        assert_eq!(dependency.fields.len(), fields);
        assert!(checker.errors.is_empty(), "{source}: {:?}", checker.errors);
    }
    Ok(())
}

/// Annotation constructors and aliases cannot silently opt into ordinary generic value behavior.
#[test]
fn modes_are_not_wrappers_or_alias_escape_hatches() -> Result<(), Box<dyn std::error::Error>> {
    for source in [
        "def main() -> None:\n    value = Owned(1)\n",
        "type View = Borrowed[str]\ndef view(value: View) -> None:\n    pass\n",
        "def read(value: Owned[int, str]) -> None:\n    pass\n",
    ] {
        let checker = checked(source)?;
        assert!(
            checker
                .errors
                .iter()
                .any(|error| error.stable_code() == Some("INCAN-T0123")),
            "{:?}",
            checker.errors
        );
    }
    Ok(())
}

/// Source relationships use slots and canonical fields, including substituted nested generic owners.
#[test]
fn checked_source_retains_nested_field_identities() -> Result<(), Box<dyn std::error::Error>> {
    let checker = checked(
        "model Address:\n    street: str\nmodel Customer[T]:\n    address: T\ndef view(customer: Borrowed[Customer[Address]]) -> Borrowed[str] from customer.address.street:\n    return customer.address.street\n",
    )?;
    let contract = checker
        .type_info
        .declarations
        .ownership_contracts
        .values()
        .next()
        .ok_or("missing ownership contract")?;
    let source = contract.result_source.as_ref().ok_or("missing checked source")?;
    assert_eq!(source.slot, crate::ownership_metadata::SourceSlot::Parameter(0));
    assert_eq!(
        source
            .fields
            .iter()
            .map(|field| field.declaration_name.as_str())
            .collect::<Vec<_>>(),
        ["address", "street"]
    );
    assert!(
        source
            .fields
            .iter()
            .all(|field| field.kind == incan_semantics_core::SemanticSourceTargetKind::Field)
    );
    assert_eq!(contract.modes.len(), 2);
    Ok(())
}

/// An alias-expanded borrowed result still requires a source, and impossible fields have source diagnostics.
#[test]
fn checked_alias_and_invalid_field_contracts() -> Result<(), Box<dyn std::error::Error>> {
    let missing = checked("type View[T] = Borrowed[T]\ndef view(value: View[str]) -> View[str]:\n    return value\n")?;
    assert!(
        missing
            .errors
            .iter()
            .any(|error| error.stable_code() == Some("INCAN-T0124"))
    );
    let invalid = checked(
        "model Page:\n    title: str\ndef view(page: Borrowed[Page]) -> Borrowed[str] from page.absent:\n    return \"\"\n",
    )?;
    assert!(
        invalid
            .errors
            .iter()
            .any(|error| error.stable_code() == Some("INCAN-T0124"))
    );
    assert!(invalid.type_info.declarations.ownership_contracts.is_empty());
    Ok(())
}

/// A method frame is checked like a function, and its caller's receiver loan conflicts with an overlapping
/// explicit argument while a disjoint field argument stays accepted.
#[test]
fn method_frames_check_receiver_and_argument_overlap() -> Result<(), Box<dyn std::error::Error>> {
    let declarations = "class Counter:\n    pub value: int\n    pub step: int\n\n    pub def bump(mut self, mut amount: BorrowedMut[int], proof: Owned[int] = 0) -> None:\n        self.value = self.value + amount\n";
    let accepted = checked(&format!(
        "{declarations}\ndef main() -> int:\n    mut counter = Counter(value=1, step=2)\n    mut step = 2\n    counter.bump(step)\n    return counter.value\n"
    ))?;
    assert!(
        accepted.errors.is_empty(),
        "{:?} {:?}",
        accepted.errors,
        accepted
            .type_info
            .protocols
            .explicit_input_flow
            .values()
            .filter_map(|flow| match flow {
                InputFlow::Unavailable(reason) => Some(reason.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
    );
    let overlapping = checked(&format!(
        "{declarations}\ndef main() -> int:\n    mut counter = Counter(value=1, step=2)\n    counter.bump(counter.step)\n    return counter.value\n"
    ))?;
    assert!(
        overlapping
            .errors
            .iter()
            .any(|error| error.stable_code() == Some("INCAN-T0126")),
        "{:?}",
        overlapping.errors
    );
    Ok(())
}

/// The RFC's returned field views: a method may hold the whole receiver while running, and its result retains
/// only the declared field, so a disjoint sibling edit is accepted while overlapping edits, owner replacement,
/// wrong sources, fresh values and manufactured exclusive access are refused.
#[test]
fn returned_field_views_retain_only_their_declared_source() -> Result<(), Box<dyn std::error::Error>> {
    let declarations = "class Address:\n    pub city: str\n\n    pub def set_city(mut self, city: str) -> Reference[Self] from self:\n        self.city = city\n        return self\n\nclass Customer:\n    pub name: str\n    pub address: Address\n\n    pub def edit_address(mut self) -> Reference[Address] from self.address:\n        return self.address\n";
    let accepted = checked(&format!(
        "{declarations}\ndef main() -> None:\n    mut customer = Customer(name=\"Sam\", address=Address(city=\"Utrecht\"))\n    mut address = customer.edit_address()\n    customer.name = \"Samuel\"\n    address.set_city(\"Rotterdam\")\n    assert customer.address.city == \"Rotterdam\"\n"
    ))?;
    assert!(
        accepted.errors.is_empty(),
        "{:?} {:?}",
        accepted.errors,
        flow_summary(&accepted)
    );
    for (body, code) in [
        (
            "    mut address = customer.edit_address()\n    customer.address.city = \"Amsterdam\"\n    address.set_city(\"Rotterdam\")\n",
            "INCAN-T0126",
        ),
        (
            "    mut address = customer.edit_address()\n    customer = Customer(name=\"Alex\", address=Address(city=\"Amsterdam\"))\n    address.set_city(\"Rotterdam\")\n",
            "INCAN-T0126",
        ),
    ] {
        let refused = checked(&format!(
            "{declarations}\ndef main() -> None:\n    mut customer = Customer(name=\"Sam\", address=Address(city=\"Utrecht\"))\n{body}"
        ))?;
        assert!(
            refused.errors.iter().any(|error| error.stable_code() == Some(code)),
            "{body}: {:?} {:?}",
            refused.errors,
            flow_summary(&refused)
        );
    }
    for source in [
        "class Address:\n    pub city: str\n    pub street: str\n    pub def view(mut self) -> Reference[str] from self.city:\n        return self.street\n",
        "class Address:\n    pub city: str\n    pub def view(mut self) -> Reference[Address] from self:\n        return Address(city=\"Utrecht\")\n",
        "class Address:\n    pub city: str\n    pub def view(self) -> Reference[Address] from self:\n        return self\n",
        "class Address:\n    pub city: str\ndef view(address: Owned[Address]) -> Borrowed[Address] from address:\n    return address\n",
    ] {
        let refused = checked(source)?;
        assert!(
            refused
                .errors
                .iter()
                .any(|error| error.stable_code() == Some("INCAN-T0124")),
            "{source}: {:?}",
            refused.errors
        );
    }
    Ok(())
}

/// A view value holds borrows from its declared source, whole or a part of it: an element, a field or a path through
/// both. A second source, a value of the body itself, and a sibling or the owner of a declared field are refused.
#[test]
fn a_view_value_borrows_from_its_declared_source_or_a_part_of_it() -> Result<(), Box<dyn std::error::Error>> {
    let declarations = "class Reader:\n    pub values: list[int]\n\nclass Shelf:\n    pub first: Reader\n    pub readers: list[Reader]\n\nclass Catalog:\n    pub shelves: list[Shelf]\n\nclass Held:\n    pub reader: Borrowed[Reader]\n\nclass HeldShelf:\n    pub shelf: Borrowed[Shelf]\n\nclass Pair:\n    pub left: Borrowed[Reader]\n    pub right: Borrowed[Reader]\n\nenum Visit:\n    Node(Borrowed[Reader], bool)\n\n";
    for body in [
        "def element(readers: Borrowed[list[Reader]]) -> Held from readers:\n    return Held(reader=readers[0])\n",
        "def variant(readers: Borrowed[list[Reader]]) -> Visit from readers:\n    return Visit.Node(readers[0], true)\n",
        "def field(shelf: Borrowed[Shelf]) -> Held from shelf:\n    return Held(reader=shelf.first)\n",
        "def nested(catalog: Borrowed[Catalog]) -> Held from catalog:\n    return Held(reader=catalog.shelves[0].readers[1])\n",
        "def parts(shelf: Borrowed[Shelf]) -> Pair from shelf:\n    return Pair(left=shelf.first, right=shelf.readers[0])\n",
    ] {
        let accepted = checked(&format!("{declarations}{body}"))?;
        assert!(
            accepted.errors.is_empty(),
            "{body}: {:?} {:?}",
            accepted.errors,
            flow_summary(&accepted)
        );
    }
    for body in [
        "def sources(left: Borrowed[Reader], right: Borrowed[Reader]) -> Pair from left:\n    return Pair(left=left, right=right)\n",
        "def elements(left: Borrowed[list[Reader]], right: Borrowed[list[Reader]]) -> Pair from left:\n    return Pair(left=left[0], right=right[0])\n",
        "def local(shelf: Borrowed[Shelf]) -> Held from shelf:\n    reader = Reader(values=[1])\n    return Held(reader=reader)\n",
        "def local_part(shelf: Borrowed[Shelf]) -> Held from shelf:\n    readers = [Reader(values=[1])]\n    return Held(reader=readers[0])\n",
        "def sibling(shelf: Borrowed[Shelf]) -> Held from shelf.first:\n    return Held(reader=shelf.readers[0])\n",
        "def owner(shelf: Borrowed[Shelf]) -> HeldShelf from shelf.first:\n    return HeldShelf(shelf=shelf)\n",
    ] {
        let refused = checked(&format!("{declarations}{body}"))?;
        assert!(
            refused
                .errors
                .iter()
                .any(|error| error.stable_code() == Some("INCAN-T0124")),
            "{body}: {:?} {:?}",
            refused.errors,
            flow_summary(&refused)
        );
    }
    Ok(())
}

/// `+=` on a bytes local or field has the contract `+=` on text has: it reads its target and writes it again, so a
/// body that binds a place stays analyzable, and a field write under a live alias is the same reported conflict.
#[test]
fn bytes_compound_join_has_the_text_contract() -> Result<(), Box<dyn std::error::Error>> {
    let quiet = checked(
        "def grow(size: int) -> bytes:\n    let limit = size\n    mut data = b\"ink\"\n    data += b\"well\"\n    data += b\"!\"\n    return data\n",
    )?;
    assert!(quiet.errors.is_empty(), "{:?}", quiet.errors);
    let conflict = checked(
        "model Blob:\n    data: bytes\ndef append() -> bytes:\n    mut blob = Blob(data=b\"ink\")\n    saved = blob.data\n    blob.data += b\"well\"\n    return saved\n",
    )?;
    let [error] = conflict.errors.as_slice() else {
        return Err(format!("expected one conflict, found {:?}", conflict.errors).into());
    };
    assert_eq!(error.stable_code(), Some("INCAN-T0126"));
    assert_eq!(error.related_spans().len(), 2, "{error:?}");
    Ok(())
}

/// Value-producing match initializers have a source refusal and remedy; reference-valued matches and an explicit
/// owner bound before the loan remain valid, including exclusive local annotations.
fn local_match_borrows_require_storage() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#""""A borrowed match result should retain the selected model field."""

model Selection:
    """Two dictionaries retained for the lifetime of a lookup."""

    left: Dict[str, int]
    right: Dict[str, int]

    def select(self, left: bool) -> int:
        """Read the selected dictionary without copying it."""
        values: Borrowed[Dict[str, int]] = match left:
            true => self.left
            false => self.right
        return values["key"]


def main() -> None:
    """Exercise both branches of a held dictionary selection."""
    value = Selection(left={"key": 1}, right={"key": 2})
    assert value.select(true) == 1
    assert value.select(false) == 2

"#;
    let exclusive = source.replace("Borrowed[Dict", "BorrowedMut[Dict");
    for source in [source, exclusive.as_str()] {
        let checker = checked(source)?;
        let error = checker
            .errors
            .iter()
            .find(|error| error.stable_code() == Some("INCAN-T0123"))
            .ok_or("missing borrowed-match source refusal")?;
        assert!(error.message.contains("match produces a value"), "{error:?}");
        assert!(
            error.hints().iter().any(|hint| hint.contains("Bind the match result")),
            "{error:?}"
        );
    }
    let accepted = checked(
        r#"model Selection:
    left: dict[str, int]
    right: dict[str, int]

    def owned_result(self, left: bool) -> int:
        selected = match left:
            true => self.left.clone()
            false => self.right.clone()
        values: Borrowed[dict[str, int]] = selected
        return values["key"]

def retained(previous: Borrowed[Option[Selection]]) -> int:
    selected: Borrowed[Selection] = match previous:
        Some(found) => found
        None => return 0
    return selected.left["key"]

def main() -> None:
    value = Selection(left={"key": 1}, right={"key": 2})
    assert value.owned_result(true) == 1
    assert value.owned_result(false) == 2
    previous = Some(value)
    assert retained(previous) == 1
"#,
    )?;
    assert!(accepted.errors.is_empty(), "{:?}", accepted.errors);
    Ok(())
}
