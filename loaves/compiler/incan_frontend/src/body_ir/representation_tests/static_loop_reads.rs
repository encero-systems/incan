//! Whole-loop loans retain static storage while read-only elements stay lent.

/// Inventory builtin iteration shapes through their checked native plans, including owning controls.
#[test]
fn static_loop_reads_lend_storage() -> Result<(), Box<dyn std::error::Error>> {
    let declarations = r#"static ROWS: list[str] = ["a", "bb"]
static OTHER: list[str] = ["c", "ddd"]
static TEXT: str = "ab"
static KEYS: set[str] = {"a", "bb"}
static COUNTS: dict[str, int] = {"a": 1, "bb": 2}

def read_rows() -> int:
    return len(ROWS)

def change_rows() -> None:
    ROWS.append("changed")

def recursive_read(n: int) -> int:
    if n > 0:
        return recursive_read(n - 1)
    return len(ROWS)
"#;
    let cases = [
        ("list", "for row in ROWS:\n        total += len(row)", 0),
        ("dict", "for row in COUNTS:\n        total += len(row)", 0),
        ("set", "for row in KEYS:\n        total += len(row)", 0),
        ("text", "for row in TEXT:\n        total += len(row)", 0),
        ("slice", "for row in ROWS[1:]:\n        total += len(row)", 0),
        (
            "enumerate_pair",
            "for pair in enumerate(ROWS):\n        total += pair[0] + len(pair[1])",
            0,
        ),
        (
            "zip_pair",
            "for pair in zip(ROWS, OTHER):\n        total += len(pair[0]) + len(pair[1])",
            0,
        ),
        ("sorted", "for row in sorted(ROWS):\n        total += len(row)", 0),
        (
            "dict_comprehension",
            "lengths = {len(row): len(row) for row in ROWS}\n    total += len(lengths)",
            0,
        ),
        ("list_iter", "for row in ROWS.iter():\n        total += len(row)", 0),
        ("split", "for row in TEXT.split(\"a\"):\n        total += len(row)", 0),
        (
            "enumerate",
            "for i, row in enumerate(ROWS):\n        total += i + len(row)",
            0,
        ),
        (
            "zip",
            "for left, right in zip(ROWS, OTHER):\n        total += len(left) + len(right)",
            0,
        ),
        (
            "nested",
            "for left in ROWS:\n        for right in OTHER:\n            total += len(left) + len(right)",
            0,
        ),
        (
            "comprehension",
            "lengths = [len(row) for row in ROWS]\n    total += len(lengths)",
            0,
        ),
        (
            "generator_snapshot",
            "lengths = (len(row) for row in ROWS.clone())\n    for size in lengths:\n        total += size",
            1,
        ),
        ("values", "for size in COUNTS.values():\n        total += size", 0),
        ("keys", "for row in COUNTS.keys():\n        total += len(row)", 0),
        ("reversed", "for row in ROWS[::-1]:\n        total += len(row)", 0),
        (
            "callee_read",
            "for row in ROWS:\n        total += len(row) + read_rows()",
            0,
        ),
        (
            "callee_write",
            "for row in ROWS:\n        change_rows()\n        total += len(row)",
            1,
        ),
        (
            "recursive_read",
            "for row in ROWS:\n        total += len(row) + recursive_read(2)",
            0,
        ),
        (
            "retained_item",
            "mut kept = \"\"\n    for row in ROWS:\n        kept = row\n    total += len(kept)",
            0,
        ),
        ("break", "for row in ROWS:\n        total += len(row)\n        break", 0),
        (
            "continue",
            "for row in ROWS:\n        if len(row) == 1:\n            continue\n        total += len(row)",
            0,
        ),
        ("return", "for row in ROWS:\n        return len(row)", 0),
        (
            "write",
            "for row in ROWS:\n        ROWS.append(\"c\")\n        total += len(row)",
            1,
        ),
        (
            "earlier_static_read",
            "for row in ROWS:\n        total += len(row) + len(OTHER)",
            0,
        ),
        (
            "later_static_read",
            "for row in OTHER:\n        total += len(row) + len(ROWS)",
            0,
        ),
        (
            "nested_inner_write",
            "for left in ROWS:\n        for right in OTHER:\n            total += len(left) + len(right)\n        OTHER.append(\"d\")",
            1,
        ),
    ];
    let mut failures = Vec::new();
    for (name, body, expected) in cases {
        let source =
            format!("{declarations}\ndef observed() -> int:\n    mut total = 0\n    {body}\n    return total\n");
        match super::borrowed_plans::lowered(&source) {
            Ok(plan) => {
                let count = super::static_reads::copies(&plan, "observed")?;
                let items = item_copies(&plan, "observed")?;
                eprintln!("static-loop {name}: copies={count} item-copy-sites={items} expected={expected}");
                let expected_items = usize::from(name == "retained_item");
                if expected == 0 && items != expected_items {
                    failures.push(format!("{name}: {items} read-only item copies"));
                }
                if count != expected {
                    failures.push(format!("{name}: {count} != {expected}"));
                }
                // OTHER precedes ROWS in the global lock order, whichever loop reads which first.
                let order = guard_order(&plan, "observed")?;
                if ["nested", "earlier_static_read", "later_static_read"].contains(&name)
                    && order.get(..2) != Some(&["OTHER".to_string(), "ROWS".to_string()][..])
                {
                    failures.push(format!("{name}: guards taken as {order:?}"));
                }
            }
            Err(error) => failures.push(format!("{name}: {error}")),
        }
    }
    let linked = linked_list_plan()?;
    assert_eq!(super::static_reads::copies(&linked, "observed")?, 0);
    assert_eq!(item_copies(&linked, "observed")?, 0);
    eprintln!("static-loop linked_list: copies=0 item-copy-sites=0");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

/// The statics whose loop guards the frame takes, in the order it takes them.
fn guard_order(plan: &incan_lowering::Plan, name: &str) -> Result<Vec<String>, String> {
    use incan_mir_plan_native::{CalleeKind, TerminatorKind};
    let frame = plan
        .functions
        .iter()
        .find(|frame| frame.name == name)
        .ok_or("missing guard-order frame")?;
    let mut order = Vec::new();
    for block in &frame.blocks {
        let TerminatorKind::Call(callee, ..) = &block.terminator.kind else {
            continue;
        };
        let (CalleeKind::External(path) | CalleeKind::Instantiated(path, _)) = &callee.kind else {
            continue;
        };
        let Some(binding) = path
            .strip_suffix("__read_guard")
            .and_then(|accessor| accessor.rsplit('_').next())
        else {
            continue;
        };
        let bytes = (0..binding.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(binding.get(at..at + 2).unwrap_or("zz"), 16))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?;
        order.push(String::from_utf8(bytes).map_err(|error| error.to_string())?);
    }
    Ok(order)
}

/// Count native selected-element and method-result copying operations, including inside guarded observers.
pub(super) fn item_copies(plan: &incan_lowering::Plan, name: &str) -> Result<usize, String> {
    use incan_mir_plan_native::{CalleeKind, TerminatorKind};
    let frame = plan
        .functions
        .iter()
        .find(|frame| frame.name == name)
        .ok_or("missing inventory frame")?;
    let mut copies = 0;
    for block in &frame.blocks {
        let TerminatorKind::Call(callee, ..) = &block.terminator.kind else {
            continue;
        };
        match &callee.kind {
            CalleeKind::StaticMethod(_, helper) | CalleeKind::LinkedStaticMethod(_, helper) => {
                copies += item_copies(plan, helper)?
            }
            CalleeKind::Instantiated(path, _) | CalleeKind::External(path)
                if [
                    "get_list",
                    "slice_list_view",
                    "nth_dict",
                    "nth_set",
                    "keys_dict",
                    "values_dict",
                    "enumerate_list",
                    "sorted_list",
                    "sorted_float",
                    "clone_zip",
                ]
                .iter()
                .any(|name| path == &format!("incan_native_runtime::{name}")) =>
            {
                copies += 1
            }
            _ => {}
        }
    }
    Ok(copies)
}

/// Exercise the published static ABI independently of local storage naming, with the same checked loop body.
fn linked_list_plan() -> Result<incan_lowering::Plan, Box<dyn std::error::Error>> {
    use incan_semantics_core::body_ir::{
        LinkedStaticAccessors, Operand, PlaceRoot, Rvalue, StatementKind, StaticInitializer,
    };
    let source = "static ROWS: list[str] = [\"a\", \"bb\"]\ndef observed() -> int:\n    mut total = 0\n    for row in ROWS:\n        total += len(row)\n    return total\n";
    let mut module = super::borrowed_plans::body_ir_module(source)?;
    if module.static_declarations.len() != 1 {
        return Err("linked-loop fixture requires one storage declaration".into());
    }
    let mut declaration = module.static_declarations.remove(0);
    declaration.canonical.origin = incan_semantics_core::SymbolOrigin::Package {
        library: "rows".into(),
        module_path: vec!["source".into()],
    };
    let identity = declaration.canonical.clone();
    let accessors = LinkedStaticAccessors::for_declaration(&declaration).ok_or("missing linked-loop accessors")?;
    declaration.initial = StaticInitializer::Linked(Box::new(accessors));
    let body = module
        .bodies
        .iter_mut()
        .find(|body| body.name == "observed")
        .ok_or("missing linked-loop frame")?;
    let mut replaced = false;
    let block = std::sync::Arc::get_mut(&mut body.block).ok_or("linked-loop fixture block is shared")?;
    for statement in &mut block.stmts {
        if let StatementKind::Assign {
            rvalue: Rvalue::Use(Operand::Place(read)),
            ..
        } = &mut statement.kind
            && let PlaceRoot::Global(global) = &mut read.place.root
        {
            global.identity = identity.clone();
            replaced = true;
        }
    }
    assert!(replaced, "linked control must read the producer's storage");
    let owner = incan_semantics_core::canonical_module_identity(&identity).ok_or("linked-loop storage has no owner")?;
    let mut producer = incan_semantics_core::body_ir::BodyIrModule::declarations_only(owner);
    producer.static_declarations.push(declaration);
    super::borrowed_plans::lower_modules(source, &[module, producer])
}

/// A call that lends a static exclusively keeps its guard while the callee may call a Callable argument, so each such
/// Callable is proven to leave that static alone, or the call is refused. A model method on a static takes the same
/// route as a Rust function or method that changes static storage in place.
#[test]
fn locked_statics_hold_only_callables_proven_not_to_reach_them() -> Result<(), Box<dyn std::error::Error>> {
    let declarations = r#"model Basket:
    items: list[int]

    def update(mut self, keep: Callable[(int) -> bool]) -> None:
        if keep(1):
            self.items.append(1)

static ALPHA: list[int] = [1]
static BASKET: Basket = Basket(items=[3, 1, 2])
static ZETA: list[int] = [1]

def basket_size() -> int:
    return len(BASKET.items)
"#;
    let cases = [
        ("unrelated", "BASKET.update((row) => row > 1)", None),
        ("later_static", "BASKET.update((row) => row > len(ZETA))", None),
        (
            "same_static",
            "BASKET.update((row) => len(BASKET.items) > 0)",
            Some("argument 1 reads `BASKET`"),
        ),
        (
            "reached_static",
            "BASKET.update((row) => basket_size() > 0)",
            Some("reads `BASKET`"),
        ),
        (
            "earlier_static",
            "BASKET.update((row) => row > len(ALPHA))",
            Some("reads `ALPHA`, whose lock is taken before"),
        ),
        (
            "unknown_target",
            "mut keep: Callable[(int) -> bool] = (row) => row > 1\n    BASKET.update(keep)\n    keep = (row) => row > 2",
            None,
        ),
    ];
    let mut failures = Vec::new();
    for (name, call, expected) in cases {
        let source = format!("{declarations}\ndef observed() -> None:\n    {call}\n");
        let outcome = super::borrowed_plans::lowered(&source)
            .map(|_| ())
            .map_err(|error| error.to_string());
        eprintln!("locked-static {name}: {outcome:?}");
        match (expected, &outcome) {
            (None, Ok(())) => {}
            (Some(reason), Err(error)) if error.contains(reason) && error.contains("store it back") => {}
            _ => failures.push(format!("{name}: {outcome:?}")),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

/// A method called on a static runs while that static stays locked. A method whose body, or a source body it calls,
/// names its own static again is refused at compile time; one that only uses `self` is accepted.
#[test]
fn static_methods_that_reach_their_own_static_are_refused() -> Result<(), Box<dyn std::error::Error>> {
    let declarations = r#"model Basket:
    items: list[int]

    def grow(mut self) -> None:
        self.items.append(len(BASKET.items))

    def tally(self) -> int:
        return basket_size()

    def describe(self) -> str:
        return f"{self}"

    def add(mut self) -> None:
        self.items.append(len(self.items))

    def __str__(self) -> str:
        return f"basket of {len(BASKET.items)}"

static BASKET: Basket = Basket(items=[3, 1, 2])

def basket_size() -> int:
    return len(BASKET.items)
"#;
    let cases = [
        ("own_self", "BASKET.add()", None),
        ("direct", "BASKET.grow()", Some("`grow` reads `BASKET`, which would")),
        (
            "helper",
            "total: int = BASKET.tally()",
            Some("`tally` reads `BASKET` through `basket_size`"),
        ),
        (
            "format_hook",
            "text: str = BASKET.describe()",
            Some("`describe` reads `BASKET` through `__str__`"),
        ),
    ];
    let mut failures = Vec::new();
    for (name, call, expected) in cases {
        let source = format!("{declarations}\ndef observed() -> None:\n    {call}\n");
        let outcome = super::borrowed_plans::lowered(&source)
            .map(|_| ())
            .map_err(|error| error.to_string());
        eprintln!("static-method {name}: {outcome:?}");
        match (expected, &outcome) {
            (None, Ok(())) => {}
            (Some(reason), Err(error)) if error.contains(reason) && error.contains("in a method, use `self`") => {}
            _ => failures.push(format!("{name}: {outcome:?}")),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

/// In a unit build the checked statements of every other body are detached from the module before lowering, so a
/// loop cannot see what a callee does. A loop whose callee's statements are detached keeps its snapshot instead of
/// holding a guard the callee may change, and a static method whose body is detached is left to the runtime.
#[test]
fn detached_callee_bodies_keep_the_snapshot() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"static ROWS: list[str] = ["a", "bb"]

def change_rows() -> None:
    ROWS.append("changed")

def observed() -> int:
    mut total = 0
    for row in ROWS:
        change_rows()
        total += len(row)
    return total
"#;
    let mut module = super::borrowed_plans::body_ir_module(source)?;
    for body in module.bodies.iter_mut().filter(|body| body.name == "change_rows") {
        drop(incan_lowering::BodyExecution::detach(body));
    }
    let plan = super::borrowed_plans::lower_modules(source, std::slice::from_ref(&module))?;
    assert_eq!(super::static_reads::copies(&plan, "observed")?, 1);
    Ok(())
}
