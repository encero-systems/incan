//! Every loop the checker accepts lowers: each loop form over each kind of source, whatever its element. A refusal in
//! lowering is never the answer to a checked program, so the table fails on any cell that lowering refuses.

/// The element types a source holds.
const ELEMENTS: [(&str, &str); 4] = [
    ("int", "int"),
    ("str", "str"),
    ("tuple", "tuple[str, str]"),
    ("model", "Key"),
];

/// The declarations every cell's program shares.
const PRELUDE: &str =
    "@derive(Eq, Hash, Clone)\nmodel Key:\n    pub name: str\n\ndef keep[V](value: V) -> None:\n    pass\n\n";

/// A source: its name, the parameter that holds it for element `T`, a statement that binds it, and its spelling in
/// a loop clause. `range` holds only integers.
const SOURCES: [(&str, &str, &str, &str); 11] = [
    ("list", "items: list[T]", "", "items"),
    ("set", "members: set[T]", "", "members"),
    ("frozen set", "members: FrozenSet[T]", "", "members"),
    ("dictionary", "table: dict[T, int]", "", "table"),
    ("keys", "table: dict[T, int]", "", "table.keys()"),
    ("values", "table: dict[str, T]", "", "table.values()"),
    ("items", "table: dict[str, T]", "", "table.items()"),
    ("lent values", "table: Borrowed[Dict[str, T]]", "", "table.values()"),
    (
        "set in a dictionary",
        "groups: dict[str, set[T]]",
        "    names = groups[\"a\"]\n",
        "names",
    ),
    (
        "dictionary in a dictionary",
        "groups: dict[str, dict[T, int]]",
        "    names = groups[\"a\"]\n",
        "names",
    ),
    ("range", "", "", "range(3)"),
];

/// A loop form: its name and its body for a source spelled `SRC`. Each form is plain, inside another loop, over
/// `enumerate`, `sorted`, `set` or `list` of the source, inside a `sorted`, `set` or `list` of its result, and in a
/// closure. The language has no set comprehension and no second `for` clause in a list or dictionary comprehension.
const FORMS: [(&str, &str); 24] = [
    (
        "for",
        "    mut found = 0\n    for x in SRC:\n        keep(x)\n        found += 1\n",
    ),
    (
        "for nested",
        "    for n in [1, 2]:\n        for x in SRC:\n            keep(x)\n",
    ),
    ("for enumerate", "    for i, x in enumerate(SRC):\n        keep(x)\n"),
    ("for sorted", "    for x in sorted(SRC):\n        keep(x)\n"),
    ("for set", "    for x in set(SRC):\n        keep(x)\n"),
    ("for list", "    for x in list(SRC):\n        keep(x)\n"),
    ("list", "    out = [x for x in SRC]\n    keep(out)\n"),
    (
        "list nested",
        "    for n in [1, 2]:\n        out = [x for x in SRC]\n        keep(out)\n",
    ),
    (
        "list enumerate",
        "    out = [x for i, x in enumerate(SRC)]\n    keep(out)\n",
    ),
    ("list in sorted", "    out = sorted([x for x in SRC])\n    keep(out)\n"),
    ("list in set", "    out = set([x for x in SRC])\n    keep(out)\n"),
    ("list in list", "    out = list([x for x in SRC])\n    keep(out)\n"),
    ("dict", "    out = {x: 1 for x in SRC}\n    keep(out)\n"),
    (
        "dict nested",
        "    for n in [1, 2]:\n        out = {x: n for x in SRC}\n        keep(out)\n",
    ),
    (
        "dict enumerate",
        "    out = {x: i for i, x in enumerate(SRC)}\n    keep(out)\n",
    ),
    ("generator", "    out = (x for x in SRC)\n    keep(out.collect())\n"),
    (
        "generator nested",
        "    for n in [1, 2]:\n        out = (x for x in SRC)\n        keep(out.collect())\n",
    ),
    (
        "generator clause",
        "    out = (x for n in [1, 2] for x in SRC)\n    keep(out.collect())\n",
    ),
    (
        "generator enumerate",
        "    out = (x for i, x in enumerate(SRC))\n    keep(out.collect())\n",
    ),
    ("generator in list", "    out = list((x for x in SRC))\n    keep(out)\n"),
    (
        "generator in sorted",
        "    out = sorted((x for x in SRC))\n    keep(out)\n",
    ),
    ("closure", "    read = () => len([x for x in SRC])\n    keep(read())\n"),
    ("for in closure", "    read = () => len(list(SRC))\n    keep(read())\n"),
    (
        "sorted in closure",
        "    read = () => sorted([x for x in SRC])\n    keep(read())\n",
    ),
];

/// One cell: a program with one function that runs `form` over `source` holding `element`.
fn cell(form: &str, parameter: &str, setup: &str, spelled: &str, element: &str) -> String {
    let parameter = parameter.replace('T', element);
    let body = form.replace("SRC", spelled);
    format!("{PRELUDE}def run({parameter}) -> None:\n{setup}{body}")
}

/// What became of one cell: lowered, refused by the checker, or refused by lowering.
enum Outcome {
    Lowered,
    Checker(String),
    Lowering(String),
}

/// Check, build and lower one cell's program, and refuse a plan the driver would refuse for a misplaced tuple.
fn outcome(source: &str) -> Outcome {
    let module = match super::borrowed_plans::body_ir_module(source) {
        Ok(module) => module,
        Err(error) => return Outcome::Checker(error.to_string()),
    };
    match super::borrowed_plans::lower_modules(source, std::slice::from_ref(&module)) {
        Ok(plan) => match misplaced_tuple(&plan) {
            Some(site) => Outcome::Lowering(format!("a tuple aggregate without a tuple destination: {site}")),
            None => Outcome::Lowered,
        },
        Err(error) => Outcome::Lowering(error.to_string()),
    }
}

/// The first statement that builds a tuple into a whole local that is not a tuple, which the driver refuses as an
/// invalid plan ("tuple aggregate requires a tuple destination"), with its frame and that local's type.
fn misplaced_tuple(plan: &incan_lowering::Plan) -> Option<String> {
    use incan_mir_plan_native::{PlanType, Projection, RvalueKind, StatementKind};
    plan.functions.iter().find_map(|frame| {
        frame
            .blocks
            .iter()
            .flat_map(|block| block.statements.iter())
            .find_map(|statement| match &statement.kind {
                StatementKind::Assign(place, value)
                    if matches!(value.kind, RvalueKind::Tuple(_)) && matches!(place.projection, Projection::Whole) =>
                {
                    let local = frame.locals.get(usize::try_from(place.local).ok()?)?;
                    (!matches!(local.ty, PlanType::Tuple(_) | PlanType::CallableArguments(_)))
                        .then(|| format!("{} local {} of {:?}", frame.name, place.local, local.ty))
                }
                _ => None,
            })
    })
}

/// The one message the checker refuses `sorted` with when the walked items are `Key`, which does not implement Ord.
const UNORDERED_KEY: &str = "sorted() needs list elements with a total order, and 'Key' does not implement Ord";

/// The forms that sort the items of their source.
const SORTING_FORMS: [&str; 4] = [
    "for sorted",
    "list in sorted",
    "generator in sorted",
    "sorted in closure",
];

/// The message a cell is expected to be refused with, if any: a form that sorts `Key` items, which have no order.
///
/// The `items` source is left out: `items()` is not yet a dictionary method, so the checker refuses those cells
/// before it reaches the sort.
fn expected_refusal(form: &str, source: &str, element: &str) -> Option<&'static str> {
    (element == "model" && source != "items" && SORTING_FORMS.contains(&form)).then_some(UNORDERED_KEY)
}

/// The messages of a refusal the checker reported, in order.
fn refusal_messages(error: &str) -> Vec<String> {
    error
        .split("message: \"")
        .skip(1)
        .filter_map(|rest| rest.split("\", span:").next())
        .map(str::to_string)
        .collect()
}

/// Every cell of the table that the checker accepts lowers, and every cell the checker refuses is refused for its
/// stated reason: a sort of items without an order, with its one exact message. The only other refusals are the
/// cells over `items()`, which is not yet a dictionary method; they are counted and printed.
#[test]
fn every_checked_loop_form_lowers() -> Result<(), Box<dyn std::error::Error>> {
    let mut refused = Vec::new();
    let mut expected = 0;
    let mut unexpected = Vec::new();
    let mut items = Vec::new();
    let mut cells = 0;
    for (source, parameter, setup, spelled) in SOURCES {
        for (element, spelling) in ELEMENTS {
            if source == "range" && element != "int" {
                continue;
            }
            for (form, body) in FORMS {
                cells += 1;
                let line = |error: String| format!("{form} over {source} of {element}: {error}");
                let reason = expected_refusal(form, source, element);
                match (outcome(&cell(body, parameter, setup, spelled, spelling)), reason) {
                    (Outcome::Lowered, None) => {}
                    (Outcome::Lowered, Some(message)) => {
                        unexpected.push(line(format!("accepted, not refused: {message}")))
                    }
                    (Outcome::Lowering(error), _) => refused.push(line(error)),
                    (Outcome::Checker(error), Some(message)) if refusal_messages(&error) == [message] => expected += 1,
                    (Outcome::Checker(error), None) if source == "items" => items.push(line(error)),
                    (Outcome::Checker(error), _) => unexpected.push(line(error)),
                }
            }
        }
    }
    eprintln!(
        "loop-form table: {cells} cells, {} refused by lowering, {expected} refused by the checker as expected, {} \
         refused by the checker over items(), {} refused by the checker without a stated reason",
        refused.len(),
        items.len(),
        unexpected.len()
    );
    for line in &items {
        eprintln!("checker over items(): {line}");
    }
    assert!(refused.is_empty(), "{}", refused.join("\n"));
    assert!(unexpected.is_empty(), "{}", unexpected.join("\n"));
    Ok(())
}
