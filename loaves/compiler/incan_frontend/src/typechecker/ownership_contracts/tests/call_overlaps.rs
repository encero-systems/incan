//! Source-flow coverage for settled call argument overlaps.

use super::InputFlow;

/// Settled call checks retain the declaration of a live alias even when a plain parameter lends it.
#[test]
fn inferred_call_overlap_keeps_the_declared_alias() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
model Item:
    name: str

def record(item: Item, mut items: list[Item]) -> None:
    println(item.name)
    items.append(Item(name="next"))

def main() -> None:
    mut items = [Item(name="root")]
    let item: Borrowed[Item] = items[0]
    record(item, items)
"#;
    let checker = super::checked(source)?;
    if checker.type_info.call_overlap_checks().next().is_none() {
        let facts = &checker.type_info.protocols;
        let flow = facts
            .explicit_input_flow
            .iter()
            .map(|(owner, input)| {
                (
                    owner.declaration_name.as_str(),
                    match input {
                        InputFlow::Checked { graph, .. } => {
                            format!("loans: {:?}; calls: {:?}", graph.local_loans, graph.invocations,)
                        }
                        InputFlow::Unavailable(reason) => format!("{reason:?}"),
                        InputFlow::Invalid { fault, .. } => format!("{fault:?}"),
                    },
                )
            })
            .collect::<Vec<_>>();
        return Err(format!(
            "missing alias overlap: {flow:?}; modes: {:?}",
            facts.explicit_local_modes
        )
        .into());
    }
    Ok(())
}
