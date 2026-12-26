//! Explicit ownership bodies keep the ordinary contracts of every selected builtin call family.

use super::{InputFlow, checked};

/// The complete text method vocabulary and the dictionary, carrier and constructor shapes named by the boundary.
#[test]
fn explicit_bodies_keep_builtin_contracts() -> Result<(), Box<dyn std::error::Error>> {
    let mut failures = Vec::new();
    let expressions = [
        "text.upper()",
        "text.lower()",
        "text.strip()",
        "text.replace(\"a\", \"b\")",
        "text.join([\"a\", \"b\"])",
        "text.to_string()",
        "text.split_whitespace()",
        "text.split()",
        "text.split(\" \" )",
        "text.contains(\"a\")",
        "text.starts_with(\"a\")",
        "text.ends_with(\"a\")",
        "text.len()",
        "text.encode()",
        "text.encode(\"utf-8\")",
        "text.encode(encoding=\"utf8\")",
        "text.startswith(\"a\")",
        "text.endswith(\"a\")",
        "text[0:1]",
        "table.get(\"a\")",
        "table.contains_key(\"a\")",
        "table.get(\"a\", 1)",
        "table.keys()",
        "table.values()",
        "table.items()",
        "\"a\" in table",
        "option.unwrap_or(0)",
        "option.unwrap()",
        "option.is_some()",
        "option.is_none()",
        "option.clone()",
        "result.unwrap_or(0)",
        "result.unwrap()",
        "result.is_ok()",
        "result.is_err()",
        "result.map_err((error) => error.upper())",
        "result.map((value) => value + 1)",
        "result.and_then((value) => Ok(value + 1))",
        "result.or_else((error) => Err(error.upper()))",
        "result.inspect((value) => println(value))",
        "result.inspect_err((error) => println(error))",
    ];
    for expression in expressions {
        let source = format!(
            "def observe(seed: Owned[int], text: str, table: dict[str, int], option: Option[int], result: Result[int, str]) -> None:\n    value = {expression}\n"
        );
        let checker = checked(&source)?;
        let flow = checker
            .type_info
            .protocols
            .explicit_input_flow
            .iter()
            .find(|(owner, _)| owner.declaration_name == "observe")
            .map(|(_, flow)| flow);
        if !checker.errors.is_empty() || !matches!(flow, Some(InputFlow::Checked { .. })) {
            failures.push(format!("{expression}: {:?}; {flow:?}", checker.errors));
        }
    }
    for expression in expressions
        .into_iter()
        .filter(|expression| expression.starts_with("text."))
        .chain(["text.is_empty()"])
    {
        let source = format!("def observe(text: Borrowed[FrozenStr]) -> None:\n    value = {expression}\n");
        let checker = checked(&source)?;
        if !checker.errors.is_empty() {
            failures.push(format!("FrozenStr {expression}: {:?}", checker.errors));
        }
    }
    for source in [
        "def mapped(value: Borrowed[Result[int, str]], proof: Owned[int]) -> Result[int, int]:\n    match value.clone():\n        Ok(number) => return Ok(number)\n        Err(_) => return Err(1)\n",
        "def produce(seed: Owned[int]) -> Result[int, str]:\n    return Ok(seed)\ndef mapped(seed: Owned[int]) -> Result[int, str]:\n    captured = \"fault\"\n    return produce(seed).map_err((_) => captured)\n",
        "model Row:\n    value: int\ndef mapped(produce: Callable[() -> Result[bool, str]], rows: Borrowed[dict[str, Row]]) -> Result[int, str]:\n    row = rows[\"x\"]\n    if produce().map_err((error) => error.upper())?:\n        return Ok(row.value)\n    return Ok(0)\n",
        "def resize(groups: Borrowed[list[u64]]) -> u8:\n    group = groups[0]\n    return group.saturating_resize[u8]()\n",
        "def resize(groups: Borrowed[list[u64]]) -> u8:\n    group = groups[0]\n    return group.wrapping_resize[u8]()\n",
        "def resize(groups: Borrowed[list[u64]]) -> Option[u8]:\n    group = groups[0]\n    return group.try_resize[u8]()\n",
        "def resize(groups: Borrowed[list[u8]]) -> int:\n    group = groups[0]\n    return group.resize()\n",
        "def observe(option: Borrowed[Option[int]]) -> None:\n    value = option.unwrap_or(0)\n",
        "def observe(result: Borrowed[Result[int, int]]) -> None:\n    value = result.unwrap_or(0)\n",
        "def mapped(result: Result[int, str], text: Borrowed[str]) -> Result[int, str]:\n    return result.map_err((_) => text.upper())\n",
        "def change(mut table: BorrowedMut[dict[str, int]]) -> None:\n    table.insert(\"a\", 1)\n",
        "type Label = newtype str\ndef build(seed: Owned[int]) -> None:\n    value = Label(\"a\")\n",
        "model Box:\n    value: int\ndef build(seed: Owned[int]) -> None:\n    value = Box(value=1)\n",
        "model Box[T]:\n    value: T\ndef build(seed: Owned[int]) -> None:\n    value = Box[int](value=1)\n",
    ] {
        let checker = checked(source)?;
        if !checker.errors.is_empty() {
            failures.push(format!("{source}: {:?}", checker.errors));
        }
    }
    for expression in [
        "option.unwrap()",
        "result.map_err((error) => error.upper())",
        "table.get(\"a\", default)",
    ] {
        let source = format!(
            "def take(option: Owned[Option[str]], result: Owned[Result[int, str]], table: dict[str, str], default: Owned[str]) -> None:\n    value = {expression}\n    println(option)\n    println(result)\n    println(default)\n"
        );
        let checker = checked(&source)?;
        if checker.errors.is_empty() {
            failures.push(format!("value input did not transfer: {expression}"));
        }
    }
    assert_borrowed_mapping_sources(&mut failures)?;
    assert_call_refusals()?;
    assert_projected_constructors(&mut failures)?;
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

/// Refusals preserve the complete user-facing diagnosis, remedy and exact source call.
fn assert_call_refusals() -> Result<(), Box<dyn std::error::Error>> {
    for (source, expression, message, hint) in [
        (
            "def extract(value: Option[Borrowed[str]], marker: Owned[int]) -> None:\n    output = value.unwrap()\n",
            "value.unwrap()",
            "The source of the borrowed value returned by this call cannot be proved",
            "Extract the carried value with a match, or use an independent owned result",
        ),
        (
            "def produce(seed: Owned[int]) -> Result[list[int], str]:\n    return Ok([seed])\ndef mapped(seed: Owned[int]) -> Result[list[int], str]:\n    captured = \"fault\"\n    return produce(seed).map_err((_) => captured)\n",
            "produce(seed).map_err((_) => captured)",
            "This error-mapping call cannot preserve the value it borrows",
            "Use an explicit `.clone()` and match its result to map the error independently",
        ),
    ] {
        let checker = checked(source)?;
        let error = checker
            .errors
            .iter()
            .find(|error| error.message == message)
            .ok_or_else(|| format!("missing call refusal for {expression}: {:?}", checker.errors))?;
        assert_eq!(error.stable_code(), Some("INCAN-T0123"));
        assert_eq!(error.notes(), Vec::<String>::new());
        assert_eq!(error.hints(), [hint]);
        assert_eq!(source.get(error.span.start..error.span.end), Some(expression));
    }
    Ok(())
}

/// Both collected and sealed package surfaces execute the same checked constructor argument contract.
fn assert_projected_constructors(failures: &mut Vec<String>) -> Result<(), Box<dyn std::error::Error>> {
    let provider = "pub model Count:\n    pub value: int\npub class Counter:\n    pub value: int\npub model Packet[T]:\n    pub value: T\npub type Label = newtype str\n";
    for expression in [
        "views.Count(value=1)",
        "views.Counter(value=1)",
        "views.Packet[int](value=1)",
        "views.Label(\"a\")",
    ] {
        let consumer = format!("import views\n\ndef build(seed: Owned[int]) -> None:\n    value = {expression}\n");
        for (route, checker) in super::one_type::package_consumer_checkers(provider, &consumer)? {
            if !checker.errors.is_empty() {
                failures.push(format!("{route} {expression}: {:?}", checker.errors));
            }
        }
    }
    Ok(())
}

/// Ordinary source producers keep their checked call contract inside a body with a live local borrow.
fn assert_borrowed_mapping_sources(failures: &mut Vec<String>) -> Result<(), Box<dyn std::error::Error>> {
    let provider = "pub model Snapshot:\n    pub marker: int\npub model Fault:\n    pub message: str\npub def expired(selected: Snapshot, key: str) -> Result[bool, Fault]:\n    return Ok(true)\n";
    let consumer = "from views import Snapshot, Fault, expired\n\nmodel Row:\n    value: int\ndef mapped(selected: Snapshot, rows: Borrowed[dict[str, Row]]) -> Result[int, str]:\n    row = rows[\"x\"]\n    if expired(selected, \"key\").map_err((error) => error.message)?:\n        return Ok(row.value)\n    return Ok(0)\n";
    for (route, checker) in super::one_type::package_consumer_checkers(provider, consumer)? {
        if !checker.errors.is_empty() {
            failures.push(format!("{route} borrowed mapping: {:?}", checker.errors));
        }
    }
    Ok(())
}
