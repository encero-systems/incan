//! Stored views and owned values through matches and bindings.

use super::lent_reads::{body, settled};
use super::{bir, shared_reads};

/// A name that binds a stored view is that view, whatever the variant's other payloads are. A match through the name
/// then lends a single payload as it lends one of several, and a list input stored as a view arrives as the list.
#[test]
fn a_name_that_binds_a_stored_view_keeps_the_view() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
enum Shape:
    Leaf
    Group(list[Shape])
    Pair(str, list[Shape])

enum Visit:
    Node(Borrowed[Shape], bool)
    Only(Borrowed[Shape])
    Parts(Borrowed[list[Shape]])

def single(root: Borrowed[Shape]) -> int:
    mut visits: list[Visit] = []
    visits.append(Visit.Node(root, true))
    while len(visits) > 0:
        match visits.pop():
            Visit.Node(shape, mode) =>
                match shape:
                    Shape.Group(parts) => visits.append(Visit.Node(parts[0], mode))
                    _ => pass
            _ => pass
    return 1

def several(root: Borrowed[Shape]) -> int:
    mut visits: list[Visit] = []
    visits.append(Visit.Only(root))
    while len(visits) > 0:
        match visits.pop():
            Visit.Only(shape) =>
                match shape:
                    Shape.Pair(_, parts) => visits.append(Visit.Only(parts[0]))
                    _ => pass
            _ => pass
    return 1

def listed(parts: Borrowed[list[Shape]]) -> int:
    mut visits: list[Visit] = []
    visits.append(Visit.Parts(parts))
    return len(visits)
"#;
    let module = settled(source)?;
    for name in ["single", "several"] {
        let body = body(&module, name)?;
        let shown = body.render_snapshot();
        for binding in ["shape", "parts"] {
            let local = body.locals.iter().find(|local| local.name.as_deref() == Some(binding));
            assert!(
                local.is_some_and(|local| matches!(local.ty, super::IncanType::Ref(_))),
                "{name}: {binding}: {shown}"
            );
        }
        assert_eq!(copies(body), 0, "{name}: {shown}");
    }
    let listed = body(&module, "listed")?;
    assert!(
        listed.params.iter().all(|parameter| parameter.native_vector),
        "{}",
        listed.render_snapshot()
    );
    Ok(())
}

/// A frame that owns the value it matches still takes the payload out of it: lending it would copy nothing less and
/// keep the whole value until the frame ends.
#[test]
fn a_match_on_an_owned_value_still_takes_its_payload() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
model Slot:
    name: str

def built() -> Option[Slot]:
    return Some(Slot(name="a"))

def run() -> int:
    slot = built()
    match slot:
        Some(value) => return len(value.name)
        None => return 0
"#;
    let module = settled(source)?;
    let run = body(&module, "run")?;
    let mut facts = Vec::new();
    shared_reads::walk(&run.block.stmts, &mut |statement| {
        if let bir::StatementKind::Assign {
            rvalue: bir::Rvalue::Match { arms, .. },
            ..
        } = &statement.kind
        {
            for arm in arms {
                crate::body_ir::match_::visit_pattern_bindings(&arm.pattern, &mut |binding| facts.push(binding.fact));
            }
        }
    });
    assert_eq!(facts, [bir::OwnershipFact::Move], "{}", run.render_snapshot());
    Ok(())
}
