//! List inputs that a frame hands on: to an operation that reads the list itself, or to one that reads its elements.

use super::{bir, shared_reads};
use incan_semantics_core::IncanInputAccess;

/// An input that reaches a callable value, a type variable's parameter or a search in a list of lists takes the
/// reference to its caller's list, also through another name, a closure or another callable. One that is only read by
/// its elements takes the slice. Each of them is lent.
#[test]
fn an_input_that_is_handed_on_whole_takes_the_list_itself() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
def called(items: list[str], measure: Callable[(list[str]) -> int]) -> int:
    return measure(items)

def renamed(items: list[str], measure: Callable[(list[str]) -> int]) -> int:
    again = items
    return measure(again) + len(items)

def captured(items: list[str], measure: Callable[(list[str]) -> int]) -> int:
    run = () => measure(items)
    return run() + run()

def twice(items: list[str], measure: Callable[(list[str]) -> int]) -> int:
    return thrice(items, 1, measure)

def thrice(items: list[str], depth: int, measure: Callable[(list[str]) -> int]) -> int:
    if depth == 0:
        return called(items, measure)
    return thrice(items, depth - 1, measure)

def seen[T](value: T) -> int:
    return 1

def shown(items: list[str]) -> int:
    return seen(items)

def found(row: list[str], rows: list[list[str]]) -> bool:
    return row in rows

def placed(row: list[str], rows: list[list[str]]) -> int:
    return rows.index(row) + rows.count(row)

def measured(items: list[str]) -> int:
    return len(items)

def walked(items: list[str], name: str) -> int:
    mut total = measured(items)
    for item in items:
        total += len(item)
    if name in items:
        total += 1
    return total
"#;
    let (_, _, mut module) = super::seed::checked_callable_seed(source)?;
    shared_reads::retain_modules(
        std::slice::from_mut(&mut module),
        crate::body_ir::ContextModules::default(),
    );
    let mut whole = Vec::new();
    for body in &module.bodies {
        let Some(input) = body.params.first() else { continue };
        assert_eq!(input.input_access, IncanInputAccess::InferredShared, "{}", body.name);
        if input.native_vector {
            whole.push(body.name.as_str());
        }
    }
    let expected = [
        "called", "renamed", "captured", "twice", "thrice", "shown", "found", "placed",
    ];
    assert_eq!(whole, expected);
    Ok(())
}

/// A callable value always receives a reference to a collection, so a call for the last time lends it as an earlier
/// call does, and the input stays with the caller. Text has a value of its own to give.
#[test]
fn a_collection_given_to_a_callable_value_is_lent() -> Result<(), Box<dyn std::error::Error>> {
    let source = r#"
def listed(items: list[str], measure: Callable[(list[str]) -> int]) -> int:
    return measure(items)

def keyed(table: dict[str, int], measure: Callable[(dict[str, int]) -> int]) -> int:
    return measure(table)

def noted(names: set[str], measure: Callable[(set[str]) -> int]) -> int:
    return measure(names)

def said(text: str, measure: Callable[(str) -> int]) -> int:
    return measure(text)
"#;
    let (_, _, mut module) = super::seed::checked_callable_seed(source)?;
    shared_reads::retain_modules(
        std::slice::from_mut(&mut module),
        crate::body_ir::ContextModules::default(),
    );
    for body in &module.bodies {
        let mut facts = Vec::new();
        shared_reads::walk(&body.block.stmts, &mut |statement| {
            if let bir::StatementKind::Call {
                callee: bir::Callee::Function(bir::CallableTarget::Local(_)),
                args,
                ..
            } = &statement.kind
            {
                facts.extend(args.iter().filter_map(|argument| match argument.as_one() {
                    Some(bir::Operand::Place(read)) => Some(read.fact),
                    _ => None,
                }));
            }
        });
        let expected = match body.name.as_str() {
            "said" => bir::OwnershipFact::Move,
            _ => bir::OwnershipFact::Borrow,
        };
        assert_eq!(facts, [expected], "{}", body.name);
    }
    Ok(())
}
