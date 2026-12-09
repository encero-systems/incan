//! Checked reads and reborrows that initialize a closure environment.

use super::{Access, BTreeSet, CanonicalSymbolId, Event, Graph, InvalidGraph, LoanId, LoanKind, Root};

/// The reads and loans retained when a closure is built. A captured alias reborrows its existing loan, which the
/// closure's invocation uses whether the closure is passed directly or bound to a local first.
#[derive(Debug, Clone)]
pub(in crate::typechecker) struct ClosureCaptures {
    /// The binding when a closure is declared as a local. Inline closures have no destination binding.
    pub local: Option<CanonicalSymbolId>,
    /// The captured declarations, in the checker's capture order.
    pub captures: Vec<CanonicalSymbolId>,
    /// The declaration and loan for each borrowed capture.
    pub loans: Vec<(CanonicalSymbolId, LoanId)>,
    /// The declaration and read event for each captured Copy value.
    pub reads: Vec<(CanonicalSymbolId, usize)>,
}

/// Each capture is either a retained loan or one read at the closure itself. The retained links are
/// validated here; they are never recovered from spans.
pub(super) fn validate_closures(graph: &Graph) -> Result<(), InvalidGraph> {
    for (span, closure) in &graph.closures {
        if let Some(local) = &closure.local {
            if local.kind != incan_semantics_core::SemanticSourceTargetKind::Local {
                return Err(InvalidGraph("closure is not bound to a local"));
            }
            if graph.local_loans.contains_key(local) {
                return Err(InvalidGraph("closure local holds a loan its closure does not record"));
            }
        }
        let mut covered = BTreeSet::new();
        for (capture, id) in &closure.loans {
            let loan = graph.loans.get(id.0).ok_or(InvalidGraph("closure loan is unknown"))?;
            let Root::Binding(root) = &loan.source.root else {
                return Err(InvalidGraph("closure loan borrows a bounded temporary"));
            };
            // A captured alias is reborrowed through its own loan; a direct capture is borrowed whole.
            let source_matches = match loan.parent {
                Some(parent) => {
                    graph.local_loans.get(capture) == Some(&parent)
                        || graph
                            .dependent_locals
                            .get(capture)
                            .is_some_and(|dependencies| dependencies.contains(&parent))
                }
                None => loan.source.projection.is_empty() && capture == root,
            };
            if !closure.captures.contains(capture) || !source_matches {
                return Err(InvalidGraph("closure loan borrows no captured place"));
            }
            let valid_access = match loan.kind {
                LoanKind::Shared => !loan.writable,
                LoanKind::Exclusive => {
                    loan.writable
                        && loan.parent.is_some_and(|parent| {
                            graph.local_loans.get(capture) == Some(&parent)
                                && graph.loans.get(parent.0).is_some_and(|parent| {
                                    parent.kind == LoanKind::Exclusive
                                        && parent.writable
                                        && parent.source == loan.source
                                })
                        })
                }
            };
            if loan.span != *span || !valid_access {
                return Err(InvalidGraph("closure loan differs from its captured borrow"));
            }
            covered.insert(capture.clone());
        }
        for (capture, index) in &closure.reads {
            let node = graph
                .nodes
                .get(*index)
                .ok_or(InvalidGraph("closure capture read is outside callable"))?;
            let Event::Access {
                place,
                access: Access::Read | Access::Move,
                through,
            } = &node.event
            else {
                return Err(InvalidGraph("closure capture is not a read"));
            };
            let Root::Binding(source) = &place.root else {
                return Err(InvalidGraph("closure capture reads a bounded temporary"));
            };
            let source_matches = match through {
                Some(parent) => {
                    graph.local_loans.get(capture) == Some(parent)
                        && graph.loans.get(parent.0).is_some_and(|loan| loan.source == *place)
                }
                None => place.projection.is_empty() && capture == source,
            };
            if node.span != *span
                || !source_matches
                || !closure.captures.contains(capture)
                || !covered.insert(capture.clone())
            {
                return Err(InvalidGraph("closure capture read differs from its capture"));
            }
        }
        if covered.len() != closure.captures.len() {
            return Err(InvalidGraph("closure capture has neither a read nor a loan"));
        }
    }
    Ok(())
}
