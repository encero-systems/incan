//! How often a store through a writable alias copies (RFC 129, RFC 164, #4598): storage the body owns moves at the
//! place's last use and is copied only for a later read; a field read through an exclusive borrow is copied once.

use incan_mir_plan_native::{CalleeKind, TerminatorKind};

/// The copies a lowered frame makes: the native copies `static_reads` counts and each model copy.
fn copies(plan: &incan_lowering::Plan, name: &str) -> Result<usize, String> {
    let function = plan
        .functions
        .iter()
        .find(|frame| frame.name == name)
        .ok_or("missing frame")?;
    let models = function
        .blocks
        .iter()
        .filter(|block| {
            matches!(&block.terminator.kind, TerminatorKind::Call(callee, ..) if matches!(callee.kind, CalleeKind::CloneModel(..)))
        })
        .count();
    Ok(super::static_reads::copies(plan, name)? + models)
}

const SOURCE: &str = r#"
@derive(Clone)
model Selected:
    pub home: str


@derive(Clone)
model Capture:
    pub selected: Selected


model Pending:
    pub capture: Capture


@derive(Clone)
enum Output:
    Value(Selected)
    Missing


def output() -> Output:
    return Output.Value(Selected(home="h"))


def stored_at_last_use() -> list[Selected]:
    mut values: list[Selected] = []
    mut out = output()
    match out:
        Output.Value(mut value) =>
            value.home = "s"
            values.append(value)
        _ => pass
    return values


def read_again() -> list[Selected]:
    mut values: list[Selected] = []
    mut out = output()
    match out:
        Output.Value(mut value) =>
            value.home = "s"
            values.append(value)
        _ => pass
    match out:
        Output.Value(mut value) =>
            value.home = "t"
        _ => pass
    return values


def through_the_borrow(mut pending: BorrowedMut[Pending]) -> Option[Selected]:
    return Some(pending.capture.selected)
"#;

/// A matched payload of an owned local moves at its last use and is copied once when the subject is read again; a
/// field read through an exclusive borrow is copied once.
#[test]
fn a_writable_alias_copies_only_for_a_later_read() -> Result<(), Box<dyn std::error::Error>> {
    let plan = super::borrowed_plans::lowered(SOURCE)?;
    for (name, expected) in [("stored_at_last_use", 0), ("read_again", 1), ("through_the_borrow", 1)] {
        assert_eq!(copies(&plan, name)?, expected, "{name}");
    }
    Ok(())
}
