//! Read-only static observations retain their source storage until the immediate observer completes.

use incan_mir_plan_native::{CalleeKind, TerminatorKind};

/// Count copies inside a named source frame and the guarded accessors it calls.
pub(super) fn copies(plan: &incan_lowering::Plan, name: &str) -> Result<usize, String> {
    let function = plan
        .functions
        .iter()
        .find(|frame| frame.name == name)
        .ok_or("missing frame")?;
    let mut count = 0;
    for block in &function.blocks {
        let TerminatorKind::Call(callee, arguments, ..) = &block.terminator.kind else {
            continue;
        };
        match &callee.kind {
            CalleeKind::StaticLoad(_) => count += 1,
            CalleeKind::External(path) if path == "incan_native_runtime::read_static_text_in_unit" => count += 1,
            CalleeKind::StaticMethod(_, accessor) | CalleeKind::LinkedStaticMethod(_, accessor) => {
                count += copies(plan, accessor)?
            }
            CalleeKind::External(path)
                if path.starts_with("incan_native_runtime::clone_")
                    && arguments
                        .iter()
                        .any(|value| !matches!(value.kind, incan_mir_plan_native::OperandKind::Literal(_))) =>
            {
                count += 1
            }
            CalleeKind::Instantiated(path, _) if path == "core::clone::Clone::clone" => count += 1,
            _ => {}
        }
    }
    Ok(count)
}

/// Both static interpolations lend their text; an intervening mutation runs after the first loan ends.
#[test]
fn static_interpolations_observe_without_snapshotting() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"model Label:
    text: str

static LABEL: Label = Label(text="old")

def change() -> str:
    LABEL.text = "new"
    return "changed"

def read() -> str:
    return f"first={LABEL.text};second={LABEL.text}"

def ordered() -> str:
    return f"{LABEL.text}:{change()}:{LABEL.text}"

def stored() -> str:
    selected = LABEL.text
    change()
    return selected

def returned() -> str:
    return LABEL.text
"#;
    let plan = super::borrowed_plans::lowered(source)?;
    for (name, expected) in [("read", 0), ("ordered", 0), ("stored", 1), ("returned", 1)] {
        assert_eq!(copies(&plan, name)?, expected, "{name}");
    }
    let read = plan
        .functions
        .iter()
        .find(|frame| frame.name == "read")
        .ok_or("missing read")?;
    assert_eq!(
        read.blocks
            .iter()
            .filter(|block| {
                matches!(&block.terminator.kind, TerminatorKind::Call(callee, arguments, ..)
            if matches!(&callee.kind, CalleeKind::External(path) if path == "incan_native_runtime::clone_text_slice")
                && arguments.iter().all(|value| matches!(value.kind, incan_mir_plan_native::OperandKind::Literal(_))))
            })
            .count(),
        1,
        "the format must construct one result owner"
    );
    let (_, _, checked) = super::checked_seed(source)?;
    let ordered = checked
        .bodies
        .iter()
        .find(|body| body.name == "ordered")
        .ok_or("missing ordered")?;
    let rendered = ordered.render_snapshot();
    let first = rendered
        .find("fstring(")
        .ok_or_else(|| format!("missing format: {rendered}"))?;
    let change = rendered.find("change").ok_or("missing mutation")?;
    assert!(
        first < change,
        "the first loan must end before the mutation: {rendered}"
    );
    Ok(())
}
