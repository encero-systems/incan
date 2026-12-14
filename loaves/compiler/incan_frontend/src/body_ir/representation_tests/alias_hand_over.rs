//! RFC 129: a read-only local alias consumed at its last use hands its source over. Body IR moves the source at
//! that use, so a value with no shared form, a generator say, leaves its owner as the checker proved.

use super::{bir, checked_seed};

/// Returning or storing an alias, bare or annotated, at its last use moves the parameter it borrows, once and at that
/// use. These are the checker's own hand-over cells; a generator has no shared form a borrow could lower to.
#[test]
fn a_consumed_alias_moves_its_source() -> Result<(), Box<dyn std::error::Error>> {
    for source in [
        "def pass_on(source: Generator[int]) -> Generator[int]:\n    alias = source\n    return alias\n",
        "def pass_on(source: Generator[int]) -> Generator[int]:\n    alias: Generator[int] = source\n    return alias\n",
        "def pass_on(source: Generator[int]) -> list[Generator[int]]:\n    alias = source\n    held = [alias]\n    return held\n",
    ] {
        let (_, _, module) = checked_seed(source)?;
        let body = module
            .bodies
            .iter()
            .find(|body| body.name == "pass_on")
            .ok_or("missing hand-over body")?;
        let parameter = body.params.first().map(|param| param.local);
        let reads = body
            .block
            .stmts
            .iter()
            .flat_map(|statement| value_operands(&statement.kind))
            .filter_map(|operand| match operand {
                bir::Operand::Place(read) if read.place.local_id() == parameter => Some((read.fact, read.last_use)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(reads, [(bir::OwnershipFact::Move, true)], "{source}\n{body:#?}");
    }
    Ok(())
}

/// The values a statement returns, assigns or stores in an aggregate, the forms these cells consume an alias in.
fn value_operands(statement: &bir::StatementKind) -> Vec<&bir::Operand> {
    match statement {
        bir::StatementKind::Return { value: Some(value) }
        | bir::StatementKind::Assign {
            rvalue: bir::Rvalue::Use(value),
            ..
        } => vec![value],
        bir::StatementKind::Assign {
            rvalue: bir::Rvalue::Aggregate(_, elements),
            ..
        } => elements
            .iter()
            .filter_map(|element| match element {
                bir::ArgumentElement::One(value) => Some(value),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}
