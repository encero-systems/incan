//! Checked input protocol adapters. Every serialized fact is restored from fields, with current handles used only for
//! rebinding.

use super::input_flow::{self, Reader};
use super::types::{parameter_fields, read_parameters, read_type, type_fields};
use super::{BodyLocal, Fields, NodeBindingError, Positions, Span, span_of};
use crate::ast::Receiver;
use crate::ownership_metadata::SourceSlot;
use crate::typechecker::ownership_contracts::place_bindings::{PendingAccess, PendingPlaceChecks, PendingSlot};
use crate::typechecker::ownership_contracts::{CallInputOverlap, CallInputOverlaps, OverlapRepair};
use crate::typechecker::ownership_contracts::{InputCall, InputCallKind, InputFlow, LocalMode, Unavailable, flow};
use incan_lang::lang::types::ownership;
use incan_semantics_core::CanonicalSymbolId;
use std::collections::HashMap;

#[cfg(test)]
#[path = "input_restore_tests.rs"]
mod tests;

/// Persist calls, local modes and whole control-flow graphs independently of declaration ownership metadata.
pub(super) fn project(positions: &Positions, local: &BodyLocal, fields: &mut Fields) -> Result<(), NodeBindingError> {
    if local.protocols.explicit_input_flow.values().any(|flow| {
        matches!(flow,
            InputFlow::Checked { graph, .. } | InputFlow::Invalid { graph, .. }
                if !graph.value_uses.is_empty())
    }) {
        return Err(NodeBindingError::Unsupported("current-source value classification"));
    }
    for (owner, decisions) in &local.protocols.explicit_input_copy {
        let mut row = vec![
            "input-copy".into(),
            positions.nodes.anchor(span_of(owner))?.path,
            "types".into(),
            "2".into(),
            positions.identity(owner)?,
        ];
        let mut entries = Vec::with_capacity(decisions.len());
        for (ty, supported) in decisions {
            let mut entry = Vec::new();
            type_fields(ty, &mut entry)?;
            let key = input_flow::canonical_key(&entry);
            entry.push(supported.to_string());
            entries.push((key, entry));
        }
        input_flow::ordered_fields(entries, &mut row)?;
        fields.push(row);
    }
    for (span, call) in &local.protocols.explicit_input_calls {
        if call.prospective_only {
            return Err(NodeBindingError::InvalidField(
                "prospective call escaped its owning graph".into(),
            ));
        }
        let mut row = vec![
            "input-call".into(),
            positions.nodes.anchor(*span)?.path,
            "contract".into(),
            if call.generic_result_source.is_some() { "2" } else { "1" }.into(),
        ];
        row.push(
            match call.kind {
                InputCallKind::Explicit => "explicit",
                InputCallKind::Ordinary => "ordinary",
                InputCallKind::Indirect => "indirect",
                // A native call is rebuilt from its checked native call on restore; its callee is no declaration.
                InputCallKind::Native => continue,
            }
            .into(),
        );
        match &call.owner {
            Some(owner) => row.extend(["some".into(), positions.identity(owner)?]),
            None => row.push("none".into()),
        }
        row.push(positions.identity(&call.callee)?);
        row.push(
            match call.receiver {
                None => "none",
                Some(Receiver::Immutable) => "shared",
                Some(Receiver::Mutable) => "exclusive",
            }
            .into(),
        );
        parameter_fields(&call.parameters, &mut row)?;
        match call.generic_result_source {
            Some(SourceSlot::Receiver) => row.push("receiver".into()),
            Some(SourceSlot::Parameter(slot)) => row.extend(["parameter".into(), slot.to_string()]),
            None => {}
        }
        fields.push(row);
    }
    for (binding, mode) in &local.protocols.explicit_local_modes {
        let mut row = vec![
            "input-local".into(),
            positions.nodes.anchor(span_of(binding))?.path,
            "mode".into(),
            "1".into(),
            positions.identity(binding)?,
            positions.identity(&mode.owner)?,
            mode.mode.as_str().into(),
            mode.writable.to_string(),
            positions.nodes.anchor(mode.annotation)?.path,
        ];
        type_fields(&mode.value_type, &mut row)?;
        fields.push(row);
    }
    for (span, overlaps) in &local.protocols.call_input_overlaps {
        fields.push(project_call_input_overlaps(positions, *span, overlaps)?);
    }
    for (owner, flow) in &local.protocols.explicit_input_flow {
        fields.push(project_input_flow(positions, owner, flow)?);
    }
    for pending in local.protocols.pending_place_checks.values() {
        fields.push(project_pending_place_checks(positions, pending)?);
    }
    Ok(())
}

/// Encode one callable's checked flow with its existing base layout and any inline capture destinations.
fn project_input_flow(
    positions: &Positions,
    owner: &CanonicalSymbolId,
    flow: &InputFlow,
) -> Result<Vec<String>, NodeBindingError> {
    let ordinary = matches!(flow, InputFlow::Checked { graph, .. } | InputFlow::Invalid { graph, .. }
        if graph.ordinary_place_aliases);
    let inline_captures = match flow {
        InputFlow::Checked { graph, .. } | InputFlow::Invalid { graph, .. } => has_inline_captures(graph),
        InputFlow::Unavailable(_) => false,
    };
    let mut row = vec![
        "input-flow".into(),
        positions.nodes.anchor(span_of(owner))?.path,
        "graph".into(),
    ];
    project_flow_schema(&mut row, if ordinary { "9" } else { "5" }, inline_captures);
    match flow {
        InputFlow::Checked { graph, analysis } => {
            if &graph.owner != owner || flow::analyze(graph).as_ref() != Ok(analysis) {
                return Err(NodeBindingError::InvalidField(
                    "ownership graph analysis mismatch".into(),
                ));
            }
            row.push("checked".into());
            input_flow::project(positions, graph, ordinary, inline_captures, &mut row)?;
            if ordinary {
                project_place_accesses(positions, &graph.pending_alias_accesses, &mut row)?;
            }
        }
        InputFlow::Unavailable(reason) => row.extend([
            "unavailable".into(),
            positions.identity(owner)?,
            positions.nodes.anchor(reason.span)?.path,
            reason.reason.clone(),
        ]),
        InputFlow::Invalid { graph, fault } => {
            if &graph.owner != owner || flow::analyze(graph).as_ref().err() != Some(fault) {
                return Err(NodeBindingError::InvalidField(
                    "ownership graph refusal mismatch".into(),
                ));
            }
            row.push("invalid".into());
            input_flow::project(positions, graph, ordinary, inline_captures, &mut row)?;
            if ordinary {
                project_place_accesses(positions, &graph.pending_alias_accesses, &mut row)?;
            }
            row.push(fault.0.into());
        }
    }
    Ok(row)
}

/// Whether any capture proof needs to encode a closure without a local destination.
fn has_inline_captures(graph: &flow::Graph) -> bool {
    graph.closures.values().any(|capture| capture.local.is_none())
}

/// Version 11 extends the selected input-flow layout with inline capture destinations. Preserve the existing
/// encoding for graphs whose captures all belong to local closures.
fn project_flow_schema(row: &mut Vec<String>, base: &str, inline_captures: bool) {
    if inline_captures {
        row.push("11".into());
    }
    row.push(base.into());
}

/// Persist only the exact unresolved slots for a checked place graph already in the same record.
fn project_place_accesses(
    positions: &Positions,
    accesses: &[PendingAccess],
    row: &mut Vec<String>,
) -> Result<(), NodeBindingError> {
    row.push(accesses.len().to_string());
    for access in accesses {
        row.push(positions.identity(&access.target)?);
        match access.slot {
            PendingSlot::Parameter(slot) => row.extend(["parameter".into(), slot.to_string()]),
            PendingSlot::Pattern(span) => row.extend(["pattern".into(), positions.nodes.anchor(span)?.path]),
        }
        row.push(access.event.to_string());
    }
    Ok(())
}

/// Persist source positions and checked copy availability without materializing another passing-mode summary.
fn project_call_input_overlaps(
    positions: &Positions,
    span: Span,
    overlaps: &CallInputOverlaps,
) -> Result<Vec<String>, NodeBindingError> {
    let mut row = vec![
        "input-call".into(),
        positions.nodes.anchor(span)?.path,
        "overlap".into(),
        if overlaps
            .pairs
            .iter()
            .any(|pair| matches!(pair.repair, OverlapRepair::Alias(_) | OverlapRepair::Exclusive))
        {
            "2"
        } else {
            "1"
        }
        .into(),
        positions.identity(&overlaps.target)?,
        overlaps.pairs.len().to_string(),
    ];
    for pair in &overlaps.pairs {
        row.extend([
            pair.projected_slot.to_string(),
            pair.owner_slot.to_string(),
            positions.nodes.anchor(pair.projected_span)?.path,
            positions.nodes.anchor(pair.owner_span)?.path,
        ]);
        match &pair.repair {
            OverlapRepair::Alias(alias) => row.extend(["alias".into(), positions.identity(alias)?]),
            OverlapRepair::Uncloneable(ty) => row.extend(["some".into(), ty.clone()]),
            OverlapRepair::Exclusive => row.push("exclusive".into()),
            OverlapRepair::Copy => row.push("none".into()),
        }
    }
    Ok(row)
}

/// Store the prospective graph independently of the executable input graph, with its exact unresolved slots.
fn project_pending_place_checks(
    positions: &Positions,
    pending: &PendingPlaceChecks,
) -> Result<Vec<String>, NodeBindingError> {
    let patterns = pending
        .accesses
        .iter()
        .any(|access| matches!(access.slot, PendingSlot::Pattern(_)));
    let mut row = vec![
        "input-flow".into(),
        positions.nodes.anchor(pending.owner)?.path,
        "graph".into(),
    ];
    let inline_captures = has_inline_captures(&pending.graph);
    project_flow_schema(&mut row, if patterns { "8" } else { "7" }, inline_captures);
    row.push("prospective".into());
    input_flow::project(positions, &pending.graph, true, inline_captures, &mut row)?;
    row.push(pending.first.to_string());
    row.push(pending.accesses.len().to_string());
    for access in &pending.accesses {
        row.push(positions.identity(&access.target)?);
        match access.slot {
            PendingSlot::Parameter(slot) => {
                if patterns {
                    row.push("parameter".into());
                }
                row.push(slot.to_string());
            }
            PendingSlot::Pattern(span) => row.extend(["pattern".into(), input_flow::anchor(positions, span)?]),
        }
        row.push(access.event.to_string());
    }
    row.push(pending.warning_spans.len().to_string());
    for &span in &pending.warning_spans {
        row.push(positions.nodes.anchor(span)?.path);
    }
    let indices = &pending.graph.place_binding_read_only_indices;
    row.push(indices.len().to_string());
    for (&span, access) in indices {
        row.push(input_flow::anchor(positions, span)?);
        match access {
            flow::ReadOnlyIndex::FrozenElement => row.push("frozen".into()),
            flow::ReadOnlyIndex::TupleSlot(ordinal) if *ordinal < 100_000 => {
                row.extend(["tuple-slot".into(), ordinal.to_string()]);
            }
            flow::ReadOnlyIndex::TupleSlot(_) => return Err(NodeBindingError::MissingNode),
        }
    }
    Ok(row)
}

/// Decode one complete ownership protocol row. Neither missing owners nor duplicate rows can introduce authority.
pub(super) fn restore(positions: &Positions, local: &mut BodyLocal, row: &[String]) -> Result<(), NodeBindingError> {
    let anchor = positions.span(&row[1])?;
    let mut reader = Reader::new(positions, &row[4..]);
    let version = row.get(3).map(String::as_str);
    let inline_captures = version == Some("11") && row[0] == "input-flow" && row[2] == "graph";
    let base = if inline_captures {
        Some(reader.token()?)
    } else {
        version
    };
    let schema = match base {
        Some("1") => 1,
        Some("2") => 2,
        Some("5") => 5,
        Some("6") => 6,
        Some("7") => 7,
        Some("8") if row[0] == "input-flow" && row[2] == "graph" => 8,
        Some("9") if row[0] == "input-flow" && row[2] == "graph" => 9,
        _ => return Err(NodeBindingError::Unsupported("input record schema")),
    };
    match (row[0].as_str(), row[2].as_str()) {
        ("input-copy", "types") => restore_input_copy(&mut reader, local, anchor, schema)?,
        ("input-call", "contract") => restore_input_call(&mut reader, local, anchor, schema)?,
        ("input-call", "overlap") if matches!(schema, 1 | 2) => {
            restore_call_input_overlaps(&mut reader, local, anchor, schema)?;
        }
        ("input-local", "mode") => restore_input_local(&mut reader, local, anchor, schema)?,
        ("input-flow", "graph") if matches!(schema, 7 | 8) => {
            restore_pending_place_checks(&mut reader, local, anchor, schema, inline_captures)?
        }
        ("input-flow", "graph") => restore_input_flow(&mut reader, local, anchor, schema, inline_captures)?,
        _ => return Err(NodeBindingError::MissingNode),
    }
    reader.finish()
}

/// Rebind each argument to the current source, keeping it inside the selected invocation's range.
fn restore_call_input_overlaps(
    reader: &mut Reader<'_>,
    local: &mut BodyLocal,
    anchor: Span,
    schema: usize,
) -> Result<(), NodeBindingError> {
    let target = reader.identity()?;
    let mut pairs = Vec::new();
    for _ in 0..reader.count()? {
        let projected_slot = reader.number()?;
        let owner_slot = reader.number()?;
        let projected_span = reader.semantic_span()?;
        let owner_span = reader.semantic_span()?;
        if projected_slot == owner_slot
            || [projected_span, owner_span]
                .iter()
                .any(|span| span.start < anchor.start || span.end > anchor.end)
        {
            return Err(NodeBindingError::MissingNode);
        }
        let repair = match reader.token()? {
            "some" => OverlapRepair::Uncloneable(reader.token()?.to_owned()),
            "none" => OverlapRepair::Copy,
            "alias" if schema == 2 => OverlapRepair::Alias(reader.identity()?),
            "exclusive" if schema == 2 => OverlapRepair::Exclusive,
            _ => return Err(NodeBindingError::MissingNode),
        };
        pairs.push(CallInputOverlap {
            projected_slot,
            owner_slot,
            projected_span,
            owner_span,
            repair,
        });
    }
    if pairs.is_empty()
        || local
            .protocols
            .call_input_overlaps
            .insert(anchor, CallInputOverlaps { target, pairs })
            .is_some()
    {
        return Err(NodeBindingError::MissingNode);
    }
    Ok(())
}

/// Rebind advisory events and frame slots to this revision. The executable proof never reads this record.
fn restore_pending_place_checks(
    reader: &mut Reader<'_>,
    local: &mut BodyLocal,
    owner: Span,
    schema: usize,
    inline_captures: bool,
) -> Result<(), NodeBindingError> {
    if reader.token()? != "prospective" {
        return Err(NodeBindingError::MissingNode);
    }
    let mut graph = reader.graph(schema, inline_captures)?;
    let first = reader.number()?;
    if span_of(&graph.owner) != owner || first >= graph.loans.len() {
        return Err(NodeBindingError::WrongOwner);
    }
    let mut accesses = Vec::new();
    for _ in 0..reader.count()? {
        let target = reader.identity()?;
        let slot = if schema == 7 {
            PendingSlot::Parameter(reader.number()?)
        } else {
            match reader.token()? {
                "parameter" => PendingSlot::Parameter(reader.number()?),
                "pattern" => PendingSlot::Pattern(reader.semantic_span()?),
                _ => return Err(NodeBindingError::MissingNode),
            }
        };
        let event = reader.number()?;
        let selected = match slot {
            PendingSlot::Parameter(slot) => graph.invocations.values().any(|invocation| {
                invocation.callee == target
                    && invocation.arguments.iter().any(|argument| {
                        argument.slot + usize::from(invocation.receiver_evaluation.is_some()) == slot
                            && argument.evaluation.source_node == Some(event)
                            && argument.access == incan_semantics_core::IncanInputAccess::Inferred
                    })
            }),
            PendingSlot::Pattern(binding) => {
                target == graph.owner
                    && graph.nodes.get(event).is_some_and(|node| node.span == binding)
                    && graph.permissions.keys().any(|root| {
                        matches!(root,
                    flow::Root::Binding(local) if local.kind == incan_semantics_core::SemanticSourceTargetKind::Local
                        && local.declaration_span == binding)
                    })
                    && graph.pattern_reads.insert(event, binding).is_none()
            }
        };
        if !selected {
            return Err(NodeBindingError::MissingNode);
        }
        accesses.push(PendingAccess { target, slot, event });
    }
    let mut warning_spans = std::collections::BTreeSet::new();
    for _ in 0..reader.count()? {
        let span = reader.positions.span(reader.token()?)?;
        if !warning_spans.insert(span) {
            return Err(NodeBindingError::MissingNode);
        }
    }
    for _ in 0..reader.count()? {
        let span = reader.semantic_span()?;
        let access = match reader.token()? {
            "frozen" => flow::ReadOnlyIndex::FrozenElement,
            "tuple-slot" => flow::ReadOnlyIndex::TupleSlot(reader.tuple_ordinal()?),
            _ => return Err(NodeBindingError::MissingNode),
        };
        if graph.place_binding_read_only_indices.insert(span, access).is_some() {
            return Err(NodeBindingError::MissingNode);
        }
    }
    let moves = accesses.iter().map(|access| access.event).collect();
    if accesses.is_empty()
        || warning_spans.is_empty()
        || flow::analyze_settled_place_bindings(&graph, first, &moves).is_err()
    {
        return Err(NodeBindingError::MissingNode);
    }
    let pending = PendingPlaceChecks {
        owner,
        graph,
        first,
        accesses,
        warning_spans,
    };
    if local
        .protocols
        .pending_place_checks
        .insert(owner, std::sync::Arc::new(pending))
        .is_some()
    {
        return Err(NodeBindingError::WrongOwner);
    }
    Ok(())
}

/// An explicit input Copy decision per checked type, in canonical type order.
fn restore_input_copy(
    reader: &mut Reader<'_>,
    local: &mut BodyLocal,
    anchor: Span,
    schema: usize,
) -> Result<(), NodeBindingError> {
    if schema != 2 {
        return Err(NodeBindingError::Unsupported("input-copy record schema"));
    }
    let owner = reader.identity()?;
    if span_of(&owner) != anchor || local.protocols.explicit_input_copy.contains_key(&owner) {
        return Err(NodeBindingError::WrongOwner);
    }
    let mut decisions = HashMap::new();
    let mut previous = String::new();
    for _ in 0..reader.count()? {
        let before = reader.values.as_slice();
        let ty = read_type(&mut reader.values)?;
        let mut canonical = Vec::new();
        type_fields(&ty, &mut canonical)?;
        let consumed = before.len() - reader.values.len();
        if canonical.as_slice() != &before[..consumed] {
            return Err(NodeBindingError::InvalidField("noncanonical checked Copy type".into()));
        }
        input_flow::ordered_key(&mut previous, before, reader.values.len())?;
        let supported = reader.boolean()?;
        if decisions.insert(ty, supported).is_some() {
            return Err(NodeBindingError::InvalidField("duplicate checked Copy type".into()));
        }
    }
    reader.finish()?;
    local.protocols.explicit_input_copy.insert(owner, decisions);
    Ok(())
}

/// An explicit input call contract at its site.
fn restore_input_call(
    reader: &mut Reader<'_>,
    local: &mut BodyLocal,
    anchor: Span,
    schema: usize,
) -> Result<(), NodeBindingError> {
    if !matches!(schema, 1 | 2) {
        return Err(NodeBindingError::Unsupported("input-call record schema"));
    }
    let kind = match reader.token()? {
        "explicit" => InputCallKind::Explicit,
        "ordinary" => InputCallKind::Ordinary,
        "indirect" => InputCallKind::Indirect,
        _ => return Err(NodeBindingError::MissingNode),
    };
    let owner = match reader.token()? {
        "none" => None,
        "some" => Some(reader.identity()?),
        _ => return Err(NodeBindingError::MissingNode),
    };
    let callee = reader.identity()?;
    let receiver = match reader.token()? {
        "none" => None,
        "shared" => Some(Receiver::Immutable),
        "exclusive" => Some(Receiver::Mutable),
        _ => return Err(NodeBindingError::MissingNode),
    };
    let parameters = read_parameters(&mut reader.values)?;
    let generic_result_source = if schema == 2 {
        match reader.token()? {
            "receiver" if receiver.is_some() => Some(SourceSlot::Receiver),
            "parameter" => {
                let slot = reader.number()?;
                if slot >= parameters.len() {
                    return Err(NodeBindingError::MissingNode);
                }
                Some(SourceSlot::Parameter(slot))
            }
            _ => return Err(NodeBindingError::MissingNode),
        }
    } else {
        None
    };
    if local
        .protocols
        .explicit_input_calls
        .insert(
            anchor,
            InputCall {
                prospective_only: false,
                site: anchor,
                kind,
                owner,
                callee,
                receiver,
                parameters,
                generic_result_source,
            },
        )
        .is_some()
    {
        return Err(NodeBindingError::MissingNode);
    }
    Ok(())
}

/// An explicit local ownership mode for its binding.
fn restore_input_local(
    reader: &mut Reader<'_>,
    local: &mut BodyLocal,
    anchor: Span,
    schema: usize,
) -> Result<(), NodeBindingError> {
    if schema != 1 {
        return Err(NodeBindingError::Unsupported("input-local record schema"));
    }
    let binding = reader.identity()?;
    if span_of(&binding) != anchor {
        return Err(NodeBindingError::WrongOwner);
    }
    let owner = reader.identity()?;
    let name = reader.token()?;
    let mode = ownership::from_str(name)
        .filter(|mode| mode.as_str() == name)
        .ok_or(NodeBindingError::MissingNode)?;
    let writable = reader.boolean()?;
    let annotation = reader.span()?;
    let value_type = read_type(&mut reader.values)?;
    if local
        .protocols
        .explicit_local_modes
        .insert(
            binding,
            LocalMode {
                owner,
                mode,
                value_type,
                writable,
                annotation,
            },
        )
        .is_some()
    {
        return Err(NodeBindingError::MissingNode);
    }
    Ok(())
}

/// An owner's input flow: checked or invalid with its graph, or unavailable with its reason.
fn restore_input_flow(
    reader: &mut Reader<'_>,
    local: &mut BodyLocal,
    anchor: Span,
    schema: usize,
    inline_captures: bool,
) -> Result<(), NodeBindingError> {
    if !matches!(schema, 5 | 6 | 9) {
        return Err(NodeBindingError::Unsupported("input-flow record schema"));
    }
    let (owner, flow) = match reader.token()? {
        "unavailable" if !inline_captures => {
            let owner = reader.identity()?;
            let span = reader.span()?;
            let reason = reader.token()?.to_owned();
            if reason.is_empty() {
                return Err(NodeBindingError::MissingNode);
            }
            (owner, InputFlow::Unavailable(Unavailable { span, reason }))
        }
        state @ ("checked" | "invalid") => {
            let checked = state == "checked";
            let mut graph = reader.graph(schema, inline_captures)?;
            if schema == 9 {
                restore_place_accesses(reader, &mut graph)?;
            }
            let owner = graph.owner.clone();
            let analysis = flow::analyze(&graph);
            let flow = if checked {
                InputFlow::Checked {
                    graph,
                    analysis: analysis.map_err(|fault| NodeBindingError::InvalidField(fault.0.into()))?,
                }
            } else {
                let fault = analysis.err().ok_or(NodeBindingError::MissingNode)?;
                if reader.token()? != fault.0 {
                    return Err(NodeBindingError::MissingNode);
                }
                InputFlow::Invalid { graph, fault }
            };
            (owner, flow)
        }
        _ => return Err(NodeBindingError::MissingNode),
    };
    if span_of(&owner) != anchor || local.protocols.explicit_input_flow.insert(owner, flow).is_some() {
        return Err(NodeBindingError::WrongOwner);
    }
    Ok(())
}

/// Rebind unresolved slots to actual selected calls and checked pattern reads in the restored place graph.
fn restore_place_accesses(reader: &mut Reader<'_>, graph: &mut flow::Graph) -> Result<(), NodeBindingError> {
    for _ in 0..reader.count()? {
        let target = reader.identity()?;
        let slot = match reader.token()? {
            "parameter" => PendingSlot::Parameter(reader.number()?),
            "pattern" => PendingSlot::Pattern(reader.semantic_span()?),
            _ => return Err(NodeBindingError::MissingNode),
        };
        let event = reader.number()?;
        let Some(node) = graph.nodes.get(event) else {
            return Err(NodeBindingError::MissingNode);
        };
        if !matches!(
            node.event,
            flow::Event::Access {
                access: flow::Access::Read,
                ..
            }
        ) {
            return Err(NodeBindingError::MissingNode);
        }
        let selected = match slot {
            PendingSlot::Parameter(slot) => graph.invocations.values().any(|invocation| {
                invocation.callee == target
                    && invocation.arguments.iter().any(|argument| {
                        argument.slot + usize::from(invocation.receiver_evaluation.is_some()) == slot
                            && argument.evaluation.source_node == Some(event)
                            && argument.access == incan_semantics_core::IncanInputAccess::Inferred
                    })
            }),
            PendingSlot::Pattern(binding) => target == graph.owner && node.span == binding,
        };
        if !selected {
            return Err(NodeBindingError::MissingNode);
        }
        graph.pending_alias_accesses.push(PendingAccess { target, slot, event });
    }
    Ok(())
}
