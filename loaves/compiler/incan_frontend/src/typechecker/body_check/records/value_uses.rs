//! Ownership graph facts recorded beside the graph: how each classified value uses its storage, which reads a
//! guarded `match` arm repeats, and which moves a live loan of a partial, closure or reader turns into copies. Each
//! names graph nodes or loans, so the graph's own row restores first.

use super::input_flow::{self, Reader};
use super::types::{read_type, type_fields};
use super::{BodyLocal, NodeBindingError, Positions, Rows, Span, span_of};
use crate::typechecker::ownership_contracts::InputFlow;
use crate::typechecker::ownership_contracts::flow::{
    Event, Graph, ResultMapErrUse, ValueUse, ValueUseAccess, ValueUseKind, ValueUseRole, restore_value_uses,
};
use std::collections::BTreeMap;

/// Write one graph's value classifications and pattern reads, leaving out a row that would be empty.
pub(super) fn project(positions: &Positions, graph: &Graph, fields: &mut Rows) -> Result<(), NodeBindingError> {
    let row = |selector: &str| -> Result<Vec<String>, NodeBindingError> {
        Ok(vec![
            "input-flow".into(),
            positions.nodes.anchor(span_of(&graph.owner))?.path,
            selector.into(),
            "1".into(),
        ])
    };
    if !graph.pattern_reads.is_empty() {
        let mut reads = row("pattern-reads")?;
        reads.push(graph.pattern_reads.len().to_string());
        for (node, span) in &graph.pattern_reads {
            reads.extend([node.to_string(), input_flow::anchor(positions, *span)?]);
        }
        fields.push(reads);
    }
    if !graph.copyable_moves.is_empty() {
        let mut moves = row("transfer-copies")?;
        moves.push(graph.copyable_moves.len().to_string());
        moves.extend(graph.copyable_moves.iter().map(usize::to_string));
        fields.push(moves);
    }
    if !graph.copy_holder_loans.is_empty() {
        let mut holders = row("transfer-holders")?;
        holders.push(graph.copy_holder_loans.len().to_string());
        holders.extend(graph.copy_holder_loans.iter().map(|loan| loan.0.to_string()));
        fields.push(holders);
    }
    if !graph.value_uses.is_empty() {
        let mut uses = row("value-uses")?;
        let mut entries = Vec::with_capacity(graph.value_uses.len());
        for (span, value_use) in &graph.value_uses {
            let mut entry = vec![input_flow::anchor(positions, *span)?];
            let key = input_flow::canonical_key(&entry);
            value_use_fields(positions, value_use, &mut entry)?;
            entries.push((key, entry));
        }
        input_flow::ordered_fields(entries, &mut uses)?;
        fields.push(uses);
    }
    Ok(())
}

/// One classified value: its type, its use, the graph nodes that carry it out and the `map_err` call that takes it.
fn value_use_fields(
    positions: &Positions,
    value_use: &ValueUse,
    fields: &mut Vec<String>,
) -> Result<(), NodeBindingError> {
    type_fields(&value_use.value_type, fields)?;
    fields.push(
        match value_use.kind {
            ValueUseKind::Read => "read",
            ValueUseKind::Move => "move",
            ValueUseKind::CallResult => "call-result",
        }
        .into(),
    );
    fields.push(value_use.accesses.len().to_string());
    for access in &value_use.accesses {
        fields.push(access.node.to_string());
        fields.push(
            match access.role {
                ValueUseRole::Stored => "stored",
                ValueUseRole::MatchSubject => "match-subject",
                ValueUseRole::MatchPayload => "match-payload",
            }
            .into(),
        );
        fields.push(input_flow::access_name(access.access).into());
    }
    match &value_use.result_map_err {
        Some(map_err) => fields.extend([
            "some".into(),
            input_flow::anchor(positions, map_err.invocation)?,
            input_flow::anchor(positions, map_err.callback)?,
        ]),
        None => fields.push("none".into()),
    }
    Ok(())
}

/// Select the graph already restored for the callable at `anchor`.
pub(super) fn graph(local: &mut BodyLocal, anchor: Span) -> Result<&mut Graph, NodeBindingError> {
    let mut flows = local.protocols.explicit_input_flow.iter_mut();
    match flows.find(|(owner, _)| span_of(owner) == anchor) {
        Some((_, InputFlow::Checked { graph, .. } | InputFlow::Invalid { graph, .. })) => Ok(graph),
        _ => Err(NodeBindingError::WrongOwner),
    }
}

/// Give the graph back the reads its guarded arms repeat, each an access node at its binding.
pub(super) fn restore_pattern_reads(reader: &mut Reader<'_>, graph: &mut Graph) -> Result<(), NodeBindingError> {
    for _ in 0..reader.count()? {
        let node = reader.number()?;
        let span = reader.semantic_span()?;
        let read = graph.nodes.get(node);
        if !read.is_some_and(|read| matches!(read.event, Event::Access { .. }))
            || graph.pattern_reads.insert(node, span).is_some()
        {
            return Err(NodeBindingError::MissingNode);
        }
    }
    Ok(())
}

/// Give the graph back the moves of plain values that a live loan of the value turns into copies, each a move
/// access node.
pub(super) fn restore_copyable_moves(reader: &mut Reader<'_>, graph: &mut Graph) -> Result<(), NodeBindingError> {
    for _ in 0..reader.count()? {
        let node = reader.number()?;
        let moved = graph.nodes.get(node);
        if !moved.is_some_and(|moved| {
            matches!(
                moved.event,
                Event::Access {
                    access: crate::typechecker::ownership_contracts::flow::Access::Move,
                    through: None,
                    ..
                }
            )
        }) || !graph.copyable_moves.insert(node)
        {
            return Err(NodeBindingError::MissingNode);
        }
    }
    Ok(())
}

/// Give the graph back the loans a partial, a closure or a lazy reader holds without a written contract.
pub(super) fn restore_copy_holder_loans(reader: &mut Reader<'_>, graph: &mut Graph) -> Result<(), NodeBindingError> {
    for _ in 0..reader.count()? {
        let loan = reader.number()?;
        if loan >= graph.loans.len()
            || !graph
                .copy_holder_loans
                .insert(crate::typechecker::ownership_contracts::flow::LoanId(loan))
        {
            return Err(NodeBindingError::MissingNode);
        }
    }
    Ok(())
}

/// Give the graph back its value classifications. Each access takes its place and loan from its node.
pub(super) fn restore(reader: &mut Reader<'_>, graph: &mut Graph) -> Result<(), NodeBindingError> {
    if !graph.value_uses.is_empty() {
        return Err(NodeBindingError::MissingNode);
    }
    let mut value_uses = BTreeMap::new();
    let mut previous = String::new();
    for _ in 0..reader.count()? {
        let before = reader.values.as_slice();
        let span = reader.semantic_span()?;
        input_flow::ordered_key(&mut previous, before, reader.values.len())?;
        let value_type = read_type(&mut reader.values)?;
        let kind = match reader.token()? {
            "read" => ValueUseKind::Read,
            "move" => ValueUseKind::Move,
            "call-result" => ValueUseKind::CallResult,
            _ => return Err(NodeBindingError::MissingNode),
        };
        let mut accesses = Vec::new();
        for _ in 0..reader.count()? {
            accesses.push(restore_access(reader, graph)?);
        }
        let result_map_err = reader.optional(|reader| {
            Ok(ResultMapErrUse {
                invocation: reader.semantic_span()?,
                receiver: span,
                callback: reader.semantic_span()?,
            })
        })?;
        value_uses.insert(
            span,
            ValueUse {
                value_type,
                kind,
                accesses,
                result_map_err,
            },
        );
    }
    restore_value_uses(graph, value_uses).map_err(|fault| NodeBindingError::InvalidField(fault.0.into()))
}

/// Read one access a classification owns.
fn restore_access(reader: &mut Reader<'_>, graph: &Graph) -> Result<ValueUseAccess, NodeBindingError> {
    let node = reader.number()?;
    let role = match reader.token()? {
        "stored" => ValueUseRole::Stored,
        "match-subject" => ValueUseRole::MatchSubject,
        "match-payload" => ValueUseRole::MatchPayload,
        _ => return Err(NodeBindingError::MissingNode),
    };
    let access = reader.access()?;
    match graph.nodes.get(node).map(|node| &node.event) {
        Some(Event::Access { place, through, .. }) => Ok(ValueUseAccess {
            node,
            place: place.clone(),
            access,
            through: *through,
            role,
        }),
        _ => Err(NodeBindingError::MissingNode),
    }
}
