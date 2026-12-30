//! Dependency checks for source calls with independent and generic borrowed results.

use super::{InputFlow, checked};
use crate::ownership_metadata::SourceSlot;

/// A helper can return independent storage after taking an owned caller's field as an ordinary input.
#[test]
fn a_closed_call_result_needs_no_retained_loan() -> Result<(), Box<dyn std::error::Error>> {
    let checker = checked(
        r#"model Inputs:
    values: list[str]

model Outcome:
    values: list[str]

def retain(values: list[str]) -> Outcome:
    return Outcome(values=values)

def resume(inputs: Owned[Inputs]) -> Outcome:
    return retain(inputs.values)
"#,
    )?;
    assert!(checker.errors.is_empty(), "{:?}", checker.errors);
    let (_, state) = checker
        .type_info
        .protocols
        .explicit_input_flow
        .iter()
        .find(|(owner, _)| owner.declaration_name == "resume")
        .ok_or("missing owned resume body")?;
    let InputFlow::Checked { graph, .. } = state else {
        return Err(format!("resume did not retain a usable call: {state:?}").into());
    };
    assert!(
        graph
            .invocations
            .values()
            .any(|call| call.callee.declaration_name == "retain")
    );
    assert!(graph.loans.is_empty());
    Ok(())
}

/// A new carrier uses the same source loan through its last method call, whether the producer is a method or a
/// generic function. Replacing the source before that call conflicts even though its result is a plain scalar.
#[test]
fn a_generic_call_result_keeps_its_inputs_stored_loan() -> Result<(), Box<dyn std::error::Error>> {
    tuple_call_results_keep_their_source_loans()?;
    let source = r#"class Plan:
    pub width: int

model Selected[P]:
    plan: P

    pub def walker(self) -> Walker[P]:
        return Walker(plan=self.plan)

class Walker[P]:
    pub plan: P

    pub def finish(self) -> int:
        return 1

def make_walker[P](selected: Borrowed[Selected[P]]) -> Walker[P]:
    return Walker(plan=selected.plan)

class Envelope:
    pub plan: Plan

    pub def select(self) -> Selected[Borrowed[Plan]] from self.plan:
        return Selected[Borrowed[Plan]](plan=self.plan)

def main() -> int:
    mut envelope = Envelope(plan=Plan(width=2))
    selected = envelope.select()
    walker = CALL
    return walker.finish()
"#;
    for (invocation, callee, slot) in [
        ("selected.walker()", "walker", SourceSlot::Receiver),
        ("make_walker(selected)", "make_walker", SourceSlot::Parameter(0)),
    ] {
        let accepted = source.replace("CALL", invocation);
        let checker = checked(&accepted)?;
        assert!(checker.errors.is_empty(), "{invocation}: {:?}", checker.errors);
        assert!(checker.type_info.protocols.explicit_input_calls.values().any(|call| {
            call.callee.declaration_name == callee && call.generic_result_source.as_ref() == Some(&slot)
        }));
        let refused = accepted.replace(
            "    return walker.finish()",
            "    envelope.plan = Plan(width=8)\n    return walker.finish()",
        );
        let checker = checked(&refused)?;
        assert!(
            checker
                .errors
                .iter()
                .any(|error| error.stable_code() == Some("INCAN-T0126")),
            "{invocation}: {:?}",
            checker.errors
        );
    }
    Ok(())
}

/// Unpacking a generic retained aggregate uses its call's loans and releases them at the selected value's last use.
fn tuple_call_results_keep_their_source_loans() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"model Entry:
    key: str

model Selection[R]:
    entry: R

def select(entry: Borrowed[Entry]) -> Selection[Borrowed[Entry]] from entry:
    return Selection[Borrowed[Entry]](entry=entry)

def pair(entry: Borrowed[Entry]) -> tuple[int, Selection[Borrowed[Entry]]] from entry:
    return (3, select(entry))

def consume(entry: Owned[Entry]) -> int:
    return len(entry.key)

def inspect() -> int:
    entry = Entry(key="read")
    count, selected = pair(entry)
    ORDER
"#;
    for (order, refused) in [
        (
            "seen = len(selected.entry.key)\n    return seen + count + consume(entry)",
            false,
        ),
        (
            "gone = consume(entry)\n    return gone + count + len(selected.entry.key)",
            true,
        ),
    ] {
        let checker = checked(&source.replace("ORDER", order))?;
        assert_eq!(!checker.errors.is_empty(), refused, "{order}: {:?}", checker.errors);
        assert!(
            checker
                .errors
                .iter()
                .all(|error| error.stable_code() == Some("INCAN-T0126")),
            "{order}: {:?}",
            checker.errors
        );
    }
    Ok(())
}
