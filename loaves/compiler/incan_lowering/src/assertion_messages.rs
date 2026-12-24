//! Keep a deferred raises message's captures outside the asserted call's loan scope.

use incan_semantics_core::body_ir::{AssertionKind, Operand, Rvalue, Statement, StatementKind};

/// One statement, or a compiler-generated message frame paired with the raises assertion that consumes it.
#[derive(Clone, Copy)]
pub struct StatementGroup<'a> {
    /// The original assertion or unpaired statement at its original checked position.
    pub statement: &'a Statement,
    /// Only the synthetic producer immediately preceding its raises consumer.
    pub deferred_message: Option<&'a Statement>,
}

/// Borrow statements once, postponing only an adjacent synthetic message frame until its assertion has failed.
/// Source-authored closures and ordinary helper arguments retain their original evaluation order.
pub fn statement_groups(statements: &[Statement]) -> impl Iterator<Item = (usize, StatementGroup<'_>)> {
    let mut next = 0;
    std::iter::from_fn(move || {
        let first = statements.get(next)?;
        let index = next;
        next += 1;
        if let Some(second) = statements.get(next)
            && is_deferred_message(first, second)
        {
            next += 1;
            return Some((
                index + 1,
                StatementGroup {
                    statement: second,
                    deferred_message: Some(first),
                },
            ));
        }
        Some((
            index,
            StatementGroup {
                statement: first,
                deferred_message: None,
            },
        ))
    })
}

/// The frontend gives a synthetic expression frame a zero-width source address and a single immediate consumer.
fn is_deferred_message(first: &Statement, second: &Statement) -> bool {
    let StatementKind::Assign {
        place,
        rvalue: Rvalue::Closure { .. },
    } = &first.kind
    else {
        return false;
    };
    let StatementKind::Assert {
        kind: AssertionKind::Raises { .. },
        message: Some(Operand::Place(message)),
        ..
    } = &second.kind
    else {
        return false;
    };
    first.span.start == first.span.end && place == &message.place
}

/// The already supported Option[str] carrier makes a matched call distinct from an owned default failure.
pub(crate) fn failure_type() -> incan_semantics_core::IncanType {
    use incan_lang::lang::types::collections::{self, CollectionTypeId};
    use incan_semantics_core::{IncanPrimitiveType, IncanType, generic};
    generic(
        collections::as_str(CollectionTypeId::Option).into(),
        vec![IncanType::Primitive(IncanPrimitiveType::Str)],
    )
}
