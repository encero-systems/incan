//! Immediate slice observers borrow storage, while value boundaries retain independently owned selections.

use incan_mir_plan_native::{CalleeKind, TerminatorKind};

/// Count selected-element copies, including those performed inside a static accessor.
fn slice_copies(plan: &incan_lowering::Plan, name: &str) -> Result<usize, String> {
    let frame = plan
        .functions
        .iter()
        .find(|frame| frame.name == name)
        .ok_or("missing frame")?;
    let mut count = 0;
    for block in &frame.blocks {
        let TerminatorKind::Call(callee, _, ..) = &block.terminator.kind else {
            continue;
        };
        match &callee.kind {
            CalleeKind::StaticMethod(_, accessor) => count += slice_copies(plan, accessor)?,
            CalleeKind::Instantiated(path, _) if path == "incan_native_runtime::slice_list_view" => count += 1,
            _ => {}
        }
    }
    Ok(count)
}

/// A length observes a borrowed selection, but naming, returning or changing a selection retains its owner.
#[test]
fn immediate_slice_lengths_borrow_and_escaping_slices_copy() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"static ROWS: list[str] = ["a", "bb", "ccc"]

def read(stop: int) -> int:
    return len(ROWS[0:stop])

def reversed() -> int:
    return len(ROWS[::-1])

def local(rows: list[str], stop: int) -> int:
    return len(rows[0:stop])

def stored(stop: int) -> int:
    selected = ROWS[0:stop]
    ROWS.append("later")
    return len(selected)

def returned(stop: int) -> list[str]:
    return ROWS[0:stop]

def mutated(stop: int) -> int:
    mut selected = ROWS[0:stop]
    selected.append("tail")
    return len(selected)
"#;
    let plan = super::borrowed_plans::lowered(source)?;
    for (name, expected) in [
        ("read", 0),
        ("reversed", 0),
        ("local", 0),
        ("stored", 1),
        ("returned", 1),
        ("mutated", 1),
    ] {
        assert_eq!(slice_copies(&plan, name)?, expected, "{name}");
    }
    Ok(())
}
