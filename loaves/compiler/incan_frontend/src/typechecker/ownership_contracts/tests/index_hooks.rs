//! An authored `__getitem__` selected for an index operator is an ordinary call in ownership analysis: the call
//! borrows its receiver, takes the index as its one argument, and returns a fresh value.

use super::{InputFlow, checked};

/// A local bound from an authored index operator is a fresh value the body may borrow (F57).
#[test]
fn a_local_bound_from_an_authored_index_operator_can_be_borrowed() -> Result<(), Box<dyn std::error::Error>> {
    let source = "class Shelf:\n    pub values: list[int]\n\n    def __getitem__(self, index: int) -> list[int]:\n        return [self.values[index]]\n\ndef spare(shelf: Shelf, index: int) -> int:\n    value = shelf[index]\n    view: Borrowed[list[int]] = value\n    return len(view) + len(value)\n";
    let checker = checked(source)?;
    assert!(checker.errors.is_empty(), "{source}\n{:?}", checker.errors);
    let flow = checker
        .type_info
        .protocols
        .explicit_input_flow
        .iter()
        .find(|(owner, _)| owner.declaration_name == "spare")
        .map(|(_, flow)| flow)
        .ok_or("missing index operator source flow")?;
    assert!(matches!(flow, InputFlow::Checked { .. }), "{flow:?}");
    Ok(())
}
