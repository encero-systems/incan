//! A program reads and changes a collection where it is stored: a list or a static that it only measures, searches or
//! changes, a value that a dictionary lookup finds, a list that a frame hands on, and a text of a tuple (RFC 164). Each
//! test counts the whole values that a frame's native plan asks for.

use incan_mir_plan_native::{CalleeKind, PlanType, TerminatorKind};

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
    verify_checked_program(ELEMENT_READS, "shared-list-elements")?;
    let directory = tempfile::tempdir()?;
    let plan = super::super::eager_fixture_plan(directory.path(), ELEMENT_READS, "program", &[])?;
    let whole = |name: &str| -> Result<usize, Box<dyn std::error::Error>> {
        let heading = format!("def {name}(");
        let line = ELEMENT_READS
            .lines()
            .position(|line| line.starts_with(&heading))
            .ok_or("missing frame")?;
        let line = i64::try_from(line + 1)?;
        let mut frames = plan.functions.iter().filter(|function| function.span.line == line);
        let frame = frames.next().ok_or("missing planned frame")?;
        let mut taken = 0;
        for block in &frame.blocks {
            let TerminatorKind::Call(callee, _, destination, ..) = &block.terminator.kind else {
                continue;
            };
            let answer = frame
                .locals
                .get(usize::try_from(destination.local)?)
                .ok_or("invalid call destination")?;
            taken += usize::from(matches!(answer.ty, PlanType::List(..) | PlanType::Model(..)));
            assert!(
                name == "kept" || !matches!(callee.kind, CalleeKind::StaticLoad(_)),
                "{name}"
            );
        }
        Ok(taken)
    };
    assert_eq!(whole("fixed")?, 0);
    assert_eq!(whole("element")?, 0);
    assert_eq!(whole("field")?, 1, "the row that holds the name");
    assert_eq!(whole("kept")?, 1, "the list that the frame keeps");
    Ok(())
}
