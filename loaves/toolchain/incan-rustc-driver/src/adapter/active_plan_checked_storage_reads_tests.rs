//! A program reads and changes a collection where it is stored: a list or a static that it only measures, searches or
//! changes, a value that a dictionary lookup finds, a list that a frame hands on, and a text of a tuple (RFC 164). Each
//! test counts the whole values that a frame's native plan asks for.

use incan_mir_plan_native::{CalleeKind, Plan, PlanType, TerminatorKind};

use super::super::program_tests::verify_checked_program;

/// Each read of one element of a constant or static list, with a control that reads the whole list.
const ELEMENT_READS: &str = r#"
model Row:
    pub name: str

model State:
    pub rows: list[Row]
    pub names: list[str]

const FIXED: FrozenList[str] = ["a", "bb", "ccc"]
static NAMES: list[str] = ["a", "bb", "ccc"]
static STATE: State = State(rows=[Row(name="r")], names=["n", "mm"])

def fixed(index: int) -> int:
    return len(FIXED[index]) + len(FIXED[-1])

def element(index: int) -> int:
    return len(NAMES[index]) + len(NAMES[-1])

def field(index: int) -> int:
    return len(STATE.names[index]) + len(STATE.rows[0].name)

def kept() -> int:
    held = NAMES.clone()
    return len(held) + len(NAMES[1])

def main() -> int:
    assert fixed(1) == 5
    assert element(1) == 5
    assert field(1) == 3
    assert kept() == 5
    return 0
"#;

/// Reading one element of a constant or static list copies no other element: no frame takes the whole list out of its
/// storage, except the control that keeps it.
#[test]
fn an_element_of_a_shared_list_is_read_alone() -> Result<(), Box<dyn std::error::Error>> {
    let plan = checked_plan(ELEMENT_READS, "shared-list-elements")?;
    let whole = |name| whole_values(&plan, ELEMENT_READS, name);
    assert_eq!(whole("fixed")?, 0);
    assert_eq!(whole("element")?, 0);
    assert_eq!(whole("field")?, 1, "the row that holds the name");
    assert_eq!(whole("kept")?, 1, "the list that the frame keeps");
    Ok(())
}

/// Every way to change a static collection, or a collection in a static model, and the operations that only read one.
const CHANGED_STATICS: &str = r#"
model State:
    pub names: list[str]
    pub table: dict[str, int]
    pub seen: set[str]

static ROWS: list[str] = ["a", "b"]
static GRID: list[list[str]] = [["a"], ["b"]]
static TABLE: dict[str, int] = {"k": 1}
static SEEN: set[str] = {"s"}
static STATE: State = State(names=["n", "m"], table={"k": 1}, seen={"s"})

def listed(name: str) -> str:
    ROWS.append(name)
    ROWS.swap(0, 1)
    ROWS.remove(0)
    ROWS.reserve(8)
    ROWS[0] = name
    GRID[1].append(name)
    GRID[1][0] = name
    return ROWS.pop()

def keyed(name: str) -> None:
    TABLE[name] = 2
    TABLE.insert("j", 3)
    SEEN.add(name)

def field(name: str) -> str:
    STATE.names.append(name)
    STATE.names[0] = name
    STATE.names.swap(0, 1)
    STATE.table[name] = 2
    STATE.table.insert("j", 3)
    STATE.seen.add(name)
    return STATE.names.pop()

def emptied() -> None:
    ROWS.clear()
    TABLE.clear()
    SEEN.clear()
    STATE.names.clear()
    STATE.table.clear()
    STATE.seen.clear()

def itself() -> None:
    ROWS.append(f"{len(ROWS)}")

def read(name: str) -> int:
    mut found = len(ROWS) + ROWS.count(name) + len(STATE.names) + len(GRID[0])
    if name in ROWS and name not in STATE.names and bool(ROWS):
        found += ROWS.index(name)
    return found

def kept(name: str) -> int:
    before = ROWS.clone()
    ROWS.append(name)
    return len(before)

def main() -> int:
    assert listed("c") == "c" and len(ROWS) == 1
    keyed("c")
    assert len(TABLE) == 3 and len(SEEN) == 2
    assert field("c") == "c"
    itself()
    assert ROWS[1] == "1"
    assert read("1") == 7
    assert kept("z") == 2
    emptied()
    assert len(ROWS) + len(TABLE) + len(SEEN) + len(STATE.names) == 0
    return 0
"#;

/// A static collection changes in its storage, and an operation that only reads one reads it there: no frame takes the
/// collection out or writes it back, except the control that keeps a copy.
#[test]
fn a_static_collection_changes_in_its_storage() -> Result<(), Box<dyn std::error::Error>> {
    let plan = checked_plan(CHANGED_STATICS, "changed-statics")?;
    for name in ["listed", "keyed", "field", "emptied", "itself", "read"] {
        assert_eq!(whole_values(&plan, CHANGED_STATICS, name)?, 0, "{name}");
    }
    assert_eq!(whole_values(&plan, CHANGED_STATICS, "kept")?, 1);
    Ok(())
}

/// Check, compile and run `source`, then plan it eagerly.
fn checked_plan(source: &str, name: &str) -> Result<Plan, Box<dyn std::error::Error>> {
    verify_checked_program(source, name)?;
    let directory = tempfile::tempdir()?;
    super::super::eager_fixture_plan(directory.path(), source, "program", &[])
}

/// Count the calls in the frame of `name` that answer with a whole collection or model, or that replace a static.
fn whole_values(plan: &Plan, source: &str, name: &str) -> Result<usize, Box<dyn std::error::Error>> {
    let heading = format!("def {name}(");
    let line = source
        .lines()
        .position(|line| line.starts_with(&heading))
        .ok_or("missing frame")?;
    let line = i64::try_from(line + 1)?;
    let frame = plan
        .functions
        .iter()
        .find(|function| function.span.line == line)
        .ok_or("missing planned frame")?;
    let mut taken = 0;
    for block in &frame.blocks {
        let TerminatorKind::Call(callee, _, destination, ..) = &block.terminator.kind else {
            continue;
        };
        let answer = frame
            .locals
            .get(usize::try_from(destination.local)?)
            .ok_or("invalid call destination")?;
        taken += usize::from(
            matches!(callee.kind, CalleeKind::StaticStore(_))
                || matches!(
                    answer.ty,
                    PlanType::List(..) | PlanType::Dict(..) | PlanType::Set(_) | PlanType::Model(..)
                ),
        );
    }
    Ok(taken)
}
