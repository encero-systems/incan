//! Static generators retain the existing guarded collection loan through their last local use.

/// A checked lazy reader lends its source and read-only items through ordinary native planning.
#[test]
fn static_generator_reads_lend_storage() -> Result<(), Box<dyn std::error::Error>> {
    let declarations = "static ROWS: list[str] = [\"a\", \"bb\"]\n\
        static COUNTS: dict[str, int] = {\"a\": 1}\n\
        static KEYS: set[str] = {\"a\", \"bb\"}\n\
        static TEXT: str = \"ab\"\n\
        def width(row: str) -> int:\n    return len(row)\n";
    let cases = [
        ("list", "(len(row) for row in ROWS)"),
        ("dict", "(len(row) for row in COUNTS)"),
        ("set", "(len(row) for row in KEYS)"),
        ("text", "(len(row) for row in TEXT)"),
        ("adapter", "ROWS.iter().take(1).map((row) => len(row))"),
        ("named_mapper", "ROWS.iter().map(width)"),
        ("slice", "(len(row) for row in ROWS[1:])"),
        ("reverse", "(len(row) for row in ROWS[::-1])"),
        ("dict_keys", "(len(row) for row in COUNTS.keys())"),
        ("dict_values", "(row for row in COUNTS.values())"),
        ("keys_adapter", "COUNTS.keys().iter().map((key) => len(key))"),
        ("values_adapter", "COUNTS.values().iter()"),
        (
            "later_slice",
            "(len(left) + len(right) for left in ROWS for right in ROWS[1:])",
        ),
        ("pair_adapter", "ROWS.iter().enumerate().map((pair) => len(pair[1]))"),
        ("sorted", "(len(row) for row in sorted(ROWS))"),
        ("enumerate", "(len(pair[1]) for pair in enumerate(ROWS))"),
        ("zip", "(len(pair[0]) + len(pair[1]) for pair in zip(ROWS, ROWS))"),
        (
            "later_static",
            "(len(left) + len(right) for left in ROWS for right in ROWS)",
        ),
    ];
    let mut failures = Vec::new();
    for (name, reader) in cases {
        let source = format!(
            "{declarations}\ndef observed() -> int:\n    values = {reader}\n    mut total = 0\n    for value in values:\n        total += value\n    return total\n\ndef terminal() -> int:\n    return ({reader}).sum()\n\ndef header() -> int:\n    mut total = 0\n    for value in {reader}:\n        total += value\n    return total\n"
        );
        for (route, planned) in [
            ("source", super::borrowed_plans::lowered(&source)),
            ("retained", super::borrowed_plans::lowered_retained(&source)),
        ] {
            match planned {
                Ok(plan) => {
                    for form in ["observed", "terminal", "header"] {
                        let (copies, items) = form_copies(&plan, form)?;
                        if items != 0 {
                            failures.push(format!("{route}/{name}/{form}: {items} item copies"));
                        }
                        if copies != 0 {
                            failures.push(format!("{route}/{name}/{form}: {copies} source copies"));
                        }
                    }
                }
                Err(error) => failures.push(format!("{route}/{name}: {error}")),
            }
        }
    }
    let forwarded = format!(
        "{declarations}\ndef observed() -> int:\n    values = (row for row in ROWS)\n    mut total = 0\n    for value in values:\n        total += len(value)\n    return total\n"
    );
    for (route, planned) in [
        ("source", super::borrowed_plans::lowered(&forwarded)),
        ("retained", super::borrowed_plans::lowered_retained(&forwarded)),
    ] {
        match planned {
            Ok(plan) => {
                let copies = plan
                    .functions
                    .iter()
                    .filter(|frame| {
                        frame.name == "observed" || frame.name.starts_with("__incan_generator_step_observed")
                    })
                    .try_fold(0, |count, frame| {
                        super::static_reads::copies(&plan, &frame.name).map(|copies| count + copies)
                    })?;
                if copies != 0 {
                    failures.push(format!("forwarded: {copies} copies"));
                }
            }
            Err(error) => failures.push(format!("{route}/forwarded: {error}")),
        }
    }
    static_lifetime_controls(declarations, &mut failures)?;
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

/// The source copies of the function `form` and the item copies of it and of the generator frames lowered from it.
fn form_copies(plan: &incan_lowering::Plan, form: &str) -> Result<(usize, usize), Box<dyn std::error::Error>> {
    let copies = super::static_reads::copies(plan, form)?;
    let items = plan
        .functions
        .iter()
        .filter(|frame| frame.name == form || frame.name.contains(&format!("_{form}")))
        .try_fold(0, |count, frame| {
            super::static_loop_reads::item_copies(plan, &frame.name).map(|items| count + items)
        })?;
    Ok((copies, items))
}

/// Positive controls distinguish eager acquisition, deferred polling, local Callables and early storage release.
fn static_lifetime_controls(declarations: &str, failures: &mut Vec<String>) -> Result<(), Box<dyn std::error::Error>> {
    let after_use = format!(
        "{declarations}\ndef observed() -> int:\n    values = (len(row) for row in ROWS)\n    mut total = 0\n    for value in values:\n        total += value\n    ROWS.append(\"ccc\")\n    return total\n"
    );
    if let Err(error) = super::borrowed_plans::lowered(&after_use) {
        failures.push(format!("write after final use: {error}"));
    }
    let snapshot = format!(
        "{declarations}\ndef observed() -> int:\n    values = (len(row) for row in ROWS.clone())\n    ROWS.append(\"ccc\")\n    return values.sum()\n"
    );
    if let Err(error) = super::borrowed_plans::lowered(&snapshot) {
        failures.push(format!("independent snapshot: {error}"));
    }
    let ordered = "static ROWS: list[int] = [1]\ndef alter(row: int) -> int:\n    ROWS.append(row)\n    return row\ndef observed() -> int:\n    writer = (alter(row) for row in [1])\n    reader = (row for row in ROWS)\n    println(reader.sum())\n    return writer.sum()\n";
    if let Err(error) = super::borrowed_plans::lowered(ordered) {
        failures.push(format!("deferred write after consumption: {error}"));
    }
    let callable = "static ROWS: list[int] = [1]\ndef observed() -> int:\n    reader = (row for row in ROWS)\n    consume = () => reader.sum()\n    total = consume()\n    ROWS.append(2)\n    return total\n";
    if let Err(error) = super::borrowed_plans::lowered(callable) {
        failures.push(format!("local Callable consumption: {error}"));
    }
    let unused_callable = "static ROWS: list[int] = [1]\ndef observed() -> int:\n    reader = (row for row in ROWS)\n    unused = () => reader\n    ROWS.append(2)\n    return len(ROWS)\n";
    if let Err(error) = super::borrowed_plans::lowered(unused_callable) {
        failures.push(format!("unused Callable releases reader: {error}"));
    }
    let imported = imported_static_errors("(row + OTHER_COUNT for row in OTHER_ROWS)")?;
    if !imported.is_empty() {
        failures.push(format!("initialized source owner: {imported:?}"));
    }
    for (name, body) in [
        ("unused", "    ROWS.append(3)\n"),
        (
            "partial",
            "    for value in values:\n        println(value)\n        break\n    ROWS.append(3)\n",
        ),
        (
            "branch",
            "    if flag:\n        println(values.sum())\n    ROWS.append(3)\n",
        ),
    ] {
        if let Err(error) = ended_reader_storage(body) {
            failures.push(format!("{name}: {error}"));
        }
    }
    let eager = "static ROWS: list[int] = [1]\ndef prepare() -> list[int]:\n    ROWS.append(2)\n    return [1]\ndef observed() -> int:\n    first = (row for row in prepare())\n    second = (row for row in ROWS)\n    println(first.sum())\n    return second.sum()\n";
    if let Err(error) = super::borrowed_plans::lowered(eager) {
        failures.push(format!("eager source effect: {error}"));
    }
    Ok(())
}

/// Keep the unsafe lifetime scenarios together while the diagnostic assertion stays independent of each shape.
fn refused_cases() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "unproven owning capture",
            "model Counter:\n    value: int\ndef observed(counter: Counter) -> None:\n    reader = ROWS.iter().map((row) => row + counter.value)\n    println(reader.sum())\n",
        ),
        (
            "implicit truthiness effect",
            "@derive(Copy)\nmodel Flag:\n    value: int\n    def __bool__(self) -> bool:\n        ROWS.append(2)\n        return true\ndef observed(flag: Flag) -> None:\n    reader = (row for row in ROWS if flag)\n    println(reader.sum())\n",
        ),
        (
            "keys source write",
            "static COUNTS: dict[str, int] = {\"a\": 1}\ndef observed() -> None:\n    values = (len(key) for key in COUNTS.keys())\n    COUNTS.clear()\n    println(values.sum())\n",
        ),
        (
            "values source write",
            "static COUNTS: dict[str, int] = {\"a\": 1}\ndef observed() -> None:\n    values = COUNTS.values().iter()\n    COUNTS.clear()\n    println(values.sum())\n",
        ),
        (
            "earlier deferred writer",
            "static OTHER: list[int] = [1]\ndef alter(row: int) -> int:\n    ROWS.append(row)\n    return row\ndef observed() -> None:\n    writer = (alter(row) for row in OTHER)\n    reader = (row for row in ROWS)\n    println(writer.sum())\n    println(reader.sum())\n",
        ),
        (
            "owned-source deferred writer",
            "def alter(row: int) -> int:\n    ROWS.append(row)\n    return row\ndef observed() -> None:\n    writer = (alter(row) for row in [1])\n    reader = (row for row in ROWS)\n    println(writer.sum())\n    println(reader.sum())\n",
        ),
        (
            "callee polls deferred parameter",
            "def alter(row: int) -> int:\n    ROWS.append(row)\n    return row\ndef consume(values: Generator[int]) -> None:\n    println(values.sum())\ndef observed() -> None:\n    writer = (alter(row) for row in [1])\n    reader = (row for row in ROWS)\n    consume(writer)\n    println(reader.sum())\n",
        ),
        (
            "Callable argument captures reader",
            "def retain(callback: Callable[() -> int]) -> None:\n    pass\ndef observed() -> None:\n    reader = (row for row in ROWS)\n    retain(() => reader.sum())\n",
        ),
        (
            "Callable body writes retained source",
            "def observed() -> None:\n    reader = (row for row in ROWS)\n    change = () => ROWS.append(2)\n    change()\n    println(reader.sum())\n",
        ),
        (
            "captured reader defers a write",
            "def alter(row: int) -> int:\n    ROWS.append(row)\n    return row\ndef observed() -> None:\n    writer = (alter(row) for row in [1])\n    reader = (writer.sum() for row in ROWS)\n    println(reader.sum())\n",
        ),
        (
            "indirect callback write",
            "def observed(callback: Callable[(int) -> int]) -> None:\n    values = ROWS.iter().map(callback)\n    println(values.sum())\n",
        ),
        (
            "projected source",
            "static NESTED: list[list[int]] = [[1]]\ndef observed() -> None:\n    values = (row for row in NESTED[0])\n    println(values.sum())\n",
        ),
        (
            "parameter write",
            "def change(mut rows: list[int]) -> None:
    rows.append(2)
def observed() -> None:
    values = (row for row in ROWS)
    change(ROWS)
    println(values.sum())
",
        ),
        (
            "write",
            "def observed() -> None:\n    values = (row for row in ROWS)\n    ROWS.append(2)\n    println(values.sum())\n",
        ),
        (
            "callee write",
            "def observed() -> None:\n    values = (row for row in ROWS)\n    change_rows()\n    println(values.sum())\n",
        ),
        (
            "deferred write",
            "def observe(row: int) -> int:\n    change_rows()\n    return row\ndef observed() -> None:\n    values = (observe(row) for row in ROWS)\n    println(values.sum())\n",
        ),
        (
            "escape",
            "def observed() -> Generator[int]:\n    return (row for row in ROWS)\n",
        ),
        (
            "direct deferred write",
            "def observed() -> None:\n    values = (len(ROWS) for row in ROWS if ROWS.append(row) == None)\n    println(values.sum())\n",
        ),
        (
            "adapter escape",
            "def observed() -> Generator[int]:\n    return ROWS.iter().take(1)\n",
        ),
        (
            "Callable escape",
            "def observed() -> Callable[() -> int]:\n    values = (row for row in ROWS)\n    return () => values.sum()\n",
        ),
        (
            "method escape",
            "class Reader:\n    def values(self) -> Generator[int]:\n        return (row for row in ROWS)\n",
        ),
        (
            "deferred Callable reader escape",
            "def observed() -> None:\n    maker = () => (row for row in ROWS)\n    println(maker().sum())\n",
        ),
        (
            "stored reader escape",
            "def observed(mut held: list[Generator[int]]) -> None:\n    values = (row for row in ROWS)\n    held.append(values)\n",
        ),
    ]
}

/// Source diagnostics name the retained static reader, its unsafe write or escape, and an explicit snapshot.
#[test]
fn static_generator_reads_refuse_unproven_lifetimes() -> Result<(), Box<dyn std::error::Error>> {
    let declarations = "static ROWS: list[int] = [1]\n\
        def change_rows() -> None:\n    ROWS.append(2)\n";
    let cases = refused_cases();
    for (name, body) in cases {
        let source = format!("{declarations}{body}");
        let result = super::borrowed_plans::body_ir_module(&source);
        let Err(error) = result else {
            return Err(format!("{name}: checker accepted an unproven static generator").into());
        };
        let diagnostic = error.to_string();
        let root = if name == "projected source" {
            "NESTED"
        } else if name.starts_with("keys source") || name.starts_with("values source") {
            "COUNTS"
        } else {
            "ROWS"
        };
        assert!(diagnostic.contains(root), "{name}: {diagnostic}");
        assert!(diagnostic.contains("reading"), "{name}: {diagnostic}");
        assert!(diagnostic.contains("clone()"), "{name}: {diagnostic}");
    }
    for reader in [
        "(row + OTHER_COUNT for row in ROWS)",
        "(row for row in ROWS for other in OTHER_ROWS)",
    ] {
        let errors = imported_static_errors(reader)?;
        let diagnostic = format!("{errors:?}");
        assert!(
            diagnostic.contains("reading") && diagnostic.contains("clone()"),
            "{diagnostic}"
        );
    }
    Ok(())
}

/// Check a foreign static read at the same checked-import boundary that supplies linked source identities.
fn imported_static_errors(reader: &str) -> Result<Vec<crate::diagnostics::CompileError>, Box<dyn std::error::Error>> {
    let parse = |source: &str| -> Result<crate::ast::Program, Box<dyn std::error::Error>> {
        let tokens = crate::lexer::lex(source).map_err(|errors| format!("{errors:?}"))?;
        Ok(crate::parser::parse(&tokens).map_err(|errors| format!("{errors:?}"))?)
    };
    let imported = parse("pub static OTHER_ROWS: list[int] = [2]\npub static OTHER_COUNT: int = 3\n")?;
    let source = format!(
        "from other import OTHER_ROWS, OTHER_COUNT\nstatic ROWS: list[int] = [1]\ndef observed() -> int:\n    values = {reader}\n    return values.sum()\n"
    );
    let program = parse(&source)?;
    let mut checker = super::TypeChecker::new();
    let directory = tempfile::tempdir()?;
    checker.set_loaves(crate::typechecker::diagnostic_test_support::callable_prelude(
        directory.path(),
    )?);
    Ok(checker
        .check_test_program_with_imports(&program, &[("other", &imported)])
        .err()
        .unwrap_or_default())
}

/// The ordinary Body IR drop projection must release even an unpolled reader on each path before a later writer.
fn ended_reader_storage(body: &str) -> Result<(), Box<dyn std::error::Error>> {
    use incan_semantics_core::body_ir::StatementKind;
    let source = format!(
        "static ROWS: list[int] = [1, 2]\ndef observed(flag: bool) -> int:\n    mut values = (row for row in ROWS)\n{body}    return len(ROWS)\n"
    );
    let module = super::borrowed_plans::body_ir_module(&source)?;
    let frame = module
        .bodies
        .iter()
        .find(|frame| frame.name == "observed")
        .ok_or("missing storage frame")?;
    let reader = frame
        .locals
        .iter()
        .find(|local| local.name.as_deref() == Some("values"))
        .ok_or("missing reader local")?;
    let site = source.find("ROWS.append").ok_or("missing source write")?;
    let write = frame
        .block
        .stmts
        .iter()
        .position(|statement| {
            matches!(statement.kind, StatementKind::Call { .. })
                && statement.span.start <= site
                && site < statement.span.end
        })
        .ok_or("missing writer call")?;
    assert!(
        frame.block.stmts[..write]
            .iter()
            .any(|statement| matches!(statement.kind, StatementKind::Drop { local } if local == reader.id)),
        "reader storage must end before its write: {}",
        frame.render_snapshot()
    );
    super::borrowed_plans::lowered(&source)?;
    Ok(())
}

/// A live reader holds its static's lock, so it refuses any later lock on another static: directly, through a callee,
/// in its own deferred work or as a second reader. Uses before creation or after the last use, a leaf scalar and a
/// builtin zip, which takes both locks together in the global order, stay admitted.
#[test]
fn static_generator_reads_take_no_second_static_lock() -> Result<(), Box<dyn std::error::Error>> {
    let declarations = "static ROWS: list[int] = [1]\nstatic OTHER: list[int] = [2]\nstatic COUNT: int = 3\n\
        static NAMES: list[str] = [\"a\"]\nstatic LABELS: list[str] = [\"bb\"]\n\
        def peek() -> int:\n    return len(OTHER)\n";
    let refused = [
        (
            "read",
            "    values = (row for row in ROWS)\n    count = len(OTHER)\n    println(values.sum() + count)\n",
        ),
        (
            "write",
            "    values = (row for row in ROWS)\n    OTHER.append(3)\n    println(values.sum())\n",
        ),
        (
            "callee read",
            "    values = (row for row in ROWS)\n    count = peek()\n    println(values.sum() + count)\n",
        ),
        (
            "deferred read",
            "    values = (row + len(OTHER) for row in ROWS)\n    println(values.sum())\n",
        ),
        (
            "second reader",
            "    first = (row for row in ROWS)\n    second = (row for row in OTHER)\n    println(first.sum() + second.sum())\n",
        ),
        (
            "second for clause",
            "    values = (row + other for row in ROWS for other in OTHER)\n    println(values.sum())\n",
        ),
    ];
    for (name, body) in refused {
        let source = format!("{declarations}def observed() -> None:\n{body}");
        let Err(error) = super::borrowed_plans::body_ir_module(&source) else {
            return Err(format!("{name}: checker accepted a second static lock under a live reader").into());
        };
        let diagnostic = error.to_string();
        assert!(
            diagnostic.contains("`OTHER`") && diagnostic.contains("`ROWS`") && diagnostic.contains("deadlock"),
            "{name}: {diagnostic}"
        );
    }
    let admitted = [
        (
            "read before",
            "    count = len(OTHER)\n    values = (row for row in ROWS)\n    println(values.sum() + count)\n",
        ),
        (
            "write after last use",
            "    values = (row for row in ROWS)\n    total = values.sum()\n    OTHER.append(total)\n",
        ),
        (
            "leaf scalar",
            "    values = (row + COUNT for row in ROWS)\n    println(values.sum())\n",
        ),
        (
            "zip",
            "    values = (len(pair[0]) + len(pair[1]) for pair in zip(NAMES, LABELS))\n    println(values.sum())\n",
        ),
    ];
    for (name, body) in admitted {
        let source = format!("{declarations}def observed() -> None:\n{body}");
        if let Err(error) = super::borrowed_plans::lowered(&source) {
            return Err(format!("{name}: {error}").into());
        }
    }
    Ok(())
}

/// A generator expression whose later `for` clause reads a list parameter snapshots that list per outer item.
#[test]
fn a_nested_generator_clause_snapshots_its_list_parameter() -> Result<(), Box<dyn std::error::Error>> {
    super::borrowed_plans::lowered(
        "def positives(xs: List[int], ys: List[int]) -> Generator[int]:\n    return (x * y for x in xs if x > 0 for y in ys if y > x)\n\ndef main() -> None:\n    println(len(positives([1, 2, -1], [2, 3]).collect()))\n",
    )?;
    Ok(())
}
