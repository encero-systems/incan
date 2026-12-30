//! A loop over a set or a dictionary visits each entry once: its native plan walks one iterator and never asks the
//! collection for the entry at a position, which would cost a step per earlier entry and a copy of each key.

/// Dictionaries and sets of text and of a model, looped over from every kind of frame that holds a loop.
const SOURCE: &str = r#"
@derive(Eq, Hash, Clone)
model Key:
    pub name: str

model Index:
    pub table: dict[Key, int]
    pub seen: int

    def tally(mut self) -> int:
        for key in self.table:
            self.seen += self.table[key]
        return self.seen

static TABLE: dict[str, int] = {}

def plain(table: dict[Key, int], names: set[str]) -> int:
    mut total = 0
    for key in table:
        total += table[key]
    for name in names:
        total += len(name)
    return total

def kept(table: dict[Key, int]) -> list[Key]:
    mut found: list[Key] = []
    for key in table:
        found.append(key)
    return found

def element(tables: list[dict[str, int]]) -> int:
    mut total = 0
    for key in tables[0]:
        total += len(key)
    return total

def statics() -> int:
    mut total = 0
    for key in TABLE:
        total += TABLE[key]
    return total

def generated(table: dict[Key, int]) -> Generator[int]:
    for key in table:
        yield len(key.name)

async def awaited(table: dict[Key, int], names: set[str]) -> int:
    mut total = 0
    for key in table:
        total += table[key]
    for name in names:
        total += len(name)
    return total
"#;

/// The runtime calls of the frames whose name contains `name`, by path.
fn calls(plan: &incan_lowering::Plan, name: &str) -> Vec<String> {
    use incan_mir_plan_native::{CalleeKind, TerminatorKind};
    plan.functions
        .iter()
        .filter(|frame| frame.name.contains(name))
        .flat_map(|frame| frame.blocks.iter())
        .filter_map(|block| match &block.terminator.kind {
            TerminatorKind::Call(callee, ..) => match &callee.kind {
                CalleeKind::Instantiated(path, _) | CalleeKind::External(path) => Some(path.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// Every loop over a set or a dictionary walks one native iterator, whatever else its body changes, in a method, a
/// generator, an async function, over an element of a list and over a static.
#[test]
fn a_hashed_loop_walks_each_entry_once() -> Result<(), Box<dyn std::error::Error>> {
    let plan = super::borrowed_plans::lowered(SOURCE)?;
    let mut failures = Vec::new();
    // A method's frame spells its name as the bytes of `tally`.
    for (name, loops) in [
        ("method_5_116_97_108_108_121", 1),
        ("plain", 2),
        ("kept", 1),
        ("element", 1),
        ("statics", 1),
        ("generated", 1),
        ("awaited", 2),
    ] {
        let calls = calls(&plan, name);
        let positional = calls
            .iter()
            .filter(|path| ["nth_dict", "nth_set"].iter().any(|entry| path.ends_with(entry)))
            .count();
        let walks = calls
            .iter()
            .filter(|path| *path == "core::iter::IntoIterator::into_iter")
            .count();
        if positional != 0 || walks != loops {
            failures.push(format!(
                "{name}: {positional} positional fetches, {walks} walks of {loops}: {calls:?}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

/// Loops that read or change the value of the entry they visit, from a function and a method.
const ENTRIES: &str = r#"
model Box:
    pub n: int

model Holder:
    pub table: dict[str, Box]
    pub base: int

    def fielded(mut self) -> int:
        for key in self.table:
            self.table[key].n = self.table[key].n + self.base
        return self.base

def summed(table: dict[str, Box]) -> int:
    mut total = 0
    for value in table.values():
        total += value.n
    return total

def looked(table: dict[str, int]) -> int:
    mut total = 0
    for key in table:
        total += table[key]
    return total

def bumped(mut table: dict[str, Box]) -> int:
    for value in table.values():
        value.n += 10
    return len(table)

def replaced(mut table: dict[str, int]) -> int:
    for key in table:
        table[key] = table[key] + 10
    return len(table)

def sized(mut table: dict[str, int]) -> int:
    for key in table:
        table[key] = len(key)
    return len(table)
"#;

/// A loop that reads the value of the entry it visits takes the value its walk lends, and a loop that changes it in
/// place, through `values()` or by its own key, walks the dictionary exclusively: none looks a key up or copies one.
#[test]
fn a_loop_reads_and_changes_each_entry_through_its_walk() -> Result<(), Box<dyn std::error::Error>> {
    let plan = super::borrowed_plans::lowered(ENTRIES)?;
    let shared = ["core::iter::IntoIterator::into_iter", "core::iter::Iterator::next"];
    let exclusive = [
        "incan_native_runtime::walk_dict_entries",
        "incan_native_runtime::next_dict_entry",
    ];
    let sizes = ["incan_native_runtime::length_dict", "incan_native_runtime::length_text"];
    let mut failures = Vec::new();
    // A method's frame spells its name as the bytes of `fielded`.
    for (name, walk) in [
        ("method_7_102_105_101_108_100_101_100", &exclusive),
        ("summed", &shared),
        ("looked", &shared),
        ("bumped", &exclusive),
        ("replaced", &exclusive),
        ("sized", &exclusive),
    ] {
        let calls = calls(&plan, name);
        let walked = walk
            .iter()
            .all(|step| calls.iter().filter(|path| path == step).count() == 1);
        let other = calls
            .iter()
            .filter(|path| !walk.contains(&path.as_str()) && !sizes.contains(&path.as_str()))
            .count();
        if !walked || other != 0 {
            failures.push(format!("{name}: {calls:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

/// Loops that change a dictionary's values in place, over a `mut` parameter and over a `mut` local.
const CHANGED_VALUES: &str = r#"
def widened(mut table: dict[str, list[int]]) -> int:
    for item in table.values():
        item.append(2)
    return len(table)

def local_grown() -> int:
    mut table: dict[str, list[int]] = {"x": [1]}
    for item in table.values():
        item.append(2)
    return len(table)

def replaced(mut table: dict[str, int]) -> int:
    for key in table:
        table[key] = table[key] + 1
    return len(table)

def lists_sorted() -> dict[str, list[int]]:
    mut table: dict[str, list[int]] = {"x": [2, 1]}
    for key in table:
        table[key] = sorted(table[key])
    return table

model Slots:
    pub values: dict[str, list[int]]
    pub total: int

def fields_sorted() -> Slots:
    mut slots = Slots(values={"x": [2, 1]}, total=0)
    for key in slots.values:
        slots.values[key] = sorted(slots.values[key])
        slots.total += 1
    return slots
"#;

/// An exclusive walk starts from a reborrow of its loop's exclusive reference, moved into the walk: an exclusive
/// reference cannot be copied, and the native plan refuses a copy of one.
#[test]
fn an_exclusive_walk_starts_from_a_moved_reborrow() -> Result<(), Box<dyn std::error::Error>> {
    use incan_mir_plan_native::{
        CalleeKind, OperandKind, PlanType, Projection, RvalueKind, StatementKind, TerminatorKind,
    };
    let plan = super::borrowed_plans::lowered(CHANGED_VALUES)?;
    let mut failures = Vec::new();
    // A shared read before replacement must reborrow the value, never copy its exclusive reference out of the poll.
    for frame in &plan.functions {
        for block in &frame.blocks {
            for statement in &block.statements {
                if let StatementKind::Assign(_, value) = &statement.kind
                    && let RvalueKind::Use(operand) = &value.kind
                    && let OperandKind::Copy(place) = &operand.kind
                    && let Projection::Fields(fields) = &place.projection
                    && fields
                        .last()
                        .is_some_and(|field| field.dereferences == 0 && matches!(field.ty, PlanType::ListMutRef(..)))
                {
                    failures.push(format!(
                        "{} copies the visited value's exclusive list reference",
                        frame.name
                    ));
                }
            }
        }
    }
    for name in ["widened", "local_grown", "replaced", "lists_sorted", "fields_sorted"] {
        let starts: Vec<_> = plan
            .functions
            .iter()
            .filter(|frame| frame.name.contains(name))
            .flat_map(|frame| frame.blocks.iter())
            .filter_map(|block| match &block.terminator.kind {
                TerminatorKind::Call(callee, arguments, ..) => match &callee.kind {
                    CalleeKind::Instantiated(path, _) | CalleeKind::External(path)
                        if path == "incan_native_runtime::walk_dict_entries" =>
                    {
                        Some(arguments.clone())
                    }
                    _ => None,
                },
                _ => None,
            })
            .collect();
        let moved = starts.len() == 1
            && starts.iter().all(
                |arguments| matches!(arguments.as_slice(), [argument] if matches!(argument.kind, OperandKind::Move(_))),
            );
        if !moved {
            failures.push(format!("{name}: {starts:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}
