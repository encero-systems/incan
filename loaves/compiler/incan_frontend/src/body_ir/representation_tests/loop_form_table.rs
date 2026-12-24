//! Every loop the checker accepts lowers: each loop form over each kind of source, whatever its element. A refusal in
//! lowering is never the answer to a checked program, so the table names each cell that lowering refuses for a reason
//! outside loops over sets and dictionaries, and fails on any other refusal.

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

/// Cells that lowering refuses for a reason that is not a loop over a set or a dictionary, by form, source and
/// element (`*` for any), with the reason each one is refused today.
const REFUSED_ELSEWHERE: [(&str, &str, &str, &str); 22] = [
    (
        "closure",
        "frozen set",
        "*",
        "a closure or generator expression cannot capture a frozen set",
    ),
    (
        "for in closure",
        "frozen set",
        "*",
        "a closure or generator expression cannot capture a frozen set",
    ),
    (
        "sorted in closure",
        "frozen set",
        "*",
        "a closure or generator expression cannot capture a frozen set",
    ),
    (
        "generator clause",
        "frozen set",
        "*",
        "a closure or generator expression cannot capture a frozen set",
    ),
    (
        "generator clause",
        "dictionary",
        "*",
        "a generator expression's own clause or source is not a list, a generator or a range",
    ),
    (
        "generator clause",
        "dictionary in a dictionary",
        "*",
        "a generator expression's own clause or source is not a list, a generator or a range",
    ),
    (
        "generator clause",
        "set in a dictionary",
        "*",
        "a generator expression's own clause or source is not a list, a generator or a range",
    ),
    (
        "generator clause",
        "values",
        "*",
        "a generator expression's own clause or source is not a list, a generator or a range",
    ),
    (
        "generator clause",
        "range",
        "int",
        "a generator expression over a range takes no later for clause",
    ),
    (
        "generator",
        "dictionary",
        "*",
        "a generator expression over a dictionary itself has no source",
    ),
    (
        "generator",
        "frozen set",
        "tuple",
        "a generator expression over a frozen set of tuples cannot bind its item",
    ),
    (
        "generator",
        "dictionary in a dictionary",
        "*",
        "a generator expression over a dictionary bound from a dictionary's entry reads a projection",
    ),
    (
        "generator",
        "set in a dictionary",
        "*",
        "a generator expression over a set bound from a dictionary's entry indexes the set",
    ),
    (
        "generator nested",
        "dictionary",
        "*",
        "a generator expression over a dictionary itself has no source",
    ),
    (
        "generator nested",
        "frozen set",
        "tuple",
        "a generator expression over a frozen set of tuples cannot bind its item",
    ),
    (
        "generator nested",
        "dictionary in a dictionary",
        "*",
        "a generator expression over a dictionary bound from a dictionary's entry reads a projection",
    ),
    (
        "generator nested",
        "set in a dictionary",
        "*",
        "a generator expression over a set bound from a dictionary's entry indexes the set",
    ),
    (
        "generator in list",
        "dictionary",
        "*",
        "a generator expression over a dictionary itself has no source",
    ),
    (
        "generator in list",
        "frozen set",
        "tuple",
        "a generator expression over a frozen set of tuples cannot bind its item",
    ),
    (
        "generator in list",
        "dictionary in a dictionary",
        "*",
        "a generator expression over a dictionary bound from a dictionary's entry reads a projection",
    ),
    (
        "generator in list",
        "set in a dictionary",
        "*",
        "a generator expression over a set bound from a dictionary's entry indexes the set",
    ),
    (
        "for set",
        "set in a dictionary",
        "*",
        "`set(...)` of a set bound from a dictionary's entry indexes the set",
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

/// Whether a listed cell names this form, source and element.
fn listed(form: &str, source: &str, element: &str) -> bool {
    REFUSED_ELSEWHERE
        .iter()
        .any(|(listed_form, listed_source, listed_element, _)| {
            *listed_form == form && *listed_source == source && (*listed_element == "*" || *listed_element == element)
        })
}

/// Every cell of the table that the checker accepts lowers, apart from the cells listed as refused elsewhere. The
/// checker's own refusals are printed, so the table's report names them.
#[test]
fn every_checked_loop_form_lowers() -> Result<(), Box<dyn std::error::Error>> {
    let mut refused = Vec::new();
    let mut elsewhere = Vec::new();
    let mut checked = Vec::new();
    let mut cells = 0;
    for (source, parameter, setup, spelled) in SOURCES {
        for (element, spelling) in ELEMENTS {
            if source == "range" && element != "int" {
                continue;
            }
            for (form, body) in FORMS {
                cells += 1;
                let line = |error: String| format!("{form} over {source} of {element}: {error}");
                match outcome(&cell(body, parameter, setup, spelled, spelling)) {
                    Outcome::Lowered => {}
                    Outcome::Lowering(error) if listed(form, source, element) => elsewhere.push(line(error)),
                    Outcome::Lowering(error) => refused.push(line(error)),
                    Outcome::Checker(error) => checked.push(line(error)),
                }
            }
        }
    }
    eprintln!(
        "loop-form table: {cells} cells, {} refused by lowering, {} refused elsewhere in lowering, {} refused by the checker",
        refused.len(),
        elsewhere.len(),
        checked.len()
    );
    for line in &elsewhere {
        eprintln!("elsewhere: {line}");
    }
    for line in &checked {
        eprintln!("checker: {line}");
    }
    assert!(refused.is_empty(), "{}", refused.join("\n"));
    Ok(())
}
