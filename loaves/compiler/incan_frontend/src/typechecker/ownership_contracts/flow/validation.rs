//! What a graph must state before it is analyzed: every place, loan, edge and invocation link it names exists.

use std::collections::BTreeSet;

use incan_semantics_core::{HirSourceSpan, IncanInputAccess};

use super::closure_captures::validate_closures;
use super::{
    Access, Event, Graph, InvalidGraph, Invocation, LoanId, LoanKind, Root, Validated, ValueUseKind, ValueUseRole,
    operations,
};

/// Require every referenced place, loan and edge to be declared, with one creation point per loan and acyclic
/// reborrow ancestry. A caller cannot turn missing provenance into successful analysis.
pub(super) fn validate(graph: &Graph) -> Result<Validated, InvalidGraph> {
    validate_invocations(graph)?;
    validate_owned_initializations(graph)?;
    validate_value_uses(graph)?;
    operations::validate_operations(graph)?;
    validate_closures(graph)?;
    validate_local_destinations(graph)?;
    validate_events(graph)
}

/// Validate alias and stored dependency destinations independently of the callable ABI.
pub(super) fn validate_local_destinations(graph: &Graph) -> Result<(), InvalidGraph> {
    let mut destinations = BTreeSet::new();
    for (local, loan) in &graph.local_loans {
        if local.kind != incan_semantics_core::SemanticSourceTargetKind::Local {
            return Err(InvalidGraph("loan destination is not a local declaration"));
        }
        if !destinations.insert(*loan) {
            return Err(InvalidGraph("loan has multiple local destinations"));
        }
        // A local alias is only the borrow and cannot also declare an independent owner.
        if graph.permissions.contains_key(&Root::Binding(local.clone())) {
            return Err(InvalidGraph("local alias also declares an owned storage root"));
        }
        let source = graph
            .loans
            .get(loan.0)
            .ok_or(InvalidGraph("local destination refers to an unknown loan"))?;
        if matches!(&source.source.root, Root::Binding(root) if root == local) {
            return Err(InvalidGraph("local loan refers to its own destination"));
        }
    }
    for (local, loans) in &graph.dependent_locals {
        if local.kind != incan_semantics_core::SemanticSourceTargetKind::Local
            || !graph.permissions.contains_key(&Root::Binding(local.clone()))
            || loans.is_empty()
        {
            return Err(InvalidGraph("dependent value has no owned local destination"));
        }
        for loan in loans {
            if !destinations.insert(*loan) || graph.loans.get(loan.0).is_none() {
                return Err(InvalidGraph("dependent value has an unknown or reused loan"));
            }
        }
    }
    if graph.dependent_values.len() > graph.dependent_locals.len() {
        return Err(InvalidGraph("dependent aggregate has no local destination"));
    }
    Ok(())
}

/// Validate the event and provenance invariants shared by both access views of the graph.
pub(super) fn validate_events(graph: &Graph) -> Result<Validated, InvalidGraph> {
    for (node, store) in &graph.held {
        if *node >= graph.nodes.len()
            || !graph.permissions.contains_key(&Root::Binding(store.local.clone()))
            || store.loans.iter().any(|loan| loan.0 >= graph.loans.len())
            || store
                .from
                .iter()
                .any(|source| !graph.permissions.contains_key(&Root::Binding(source.clone())))
        {
            return Err(InvalidGraph("held value has no checked store or source"));
        }
    }
    if graph.entry >= graph.nodes.len() {
        return Err(InvalidGraph("missing entry node"));
    }
    let mut origins = vec![None; graph.loans.len()];
    // ---- Referenced edges and storage identities ----
    for (index, node) in graph.nodes.iter().enumerate() {
        if node.successors.iter().any(|successor| *successor >= graph.nodes.len()) {
            return Err(InvalidGraph("successor outside callable"));
        }
        match &node.event {
            Event::Borrow(loan) => {
                let origin = origins.get_mut(loan.0).ok_or(InvalidGraph("unknown loan"))?;
                if origin.replace(index).is_some() {
                    return Err(InvalidGraph("loan has multiple creation points"));
                }
            }
            Event::Access { place, through, .. } => {
                if !graph.permissions.contains_key(&place.root) {
                    return Err(InvalidGraph("unknown place root"));
                }
                if let Some(id) = through {
                    let loan = graph.loans.get(id.0).ok_or(InvalidGraph("unknown loan"))?;
                    if !loan.source.contains(place) {
                        return Err(InvalidGraph("loan does not reach accessed place"));
                    }
                }
            }
            Event::Nothing => {}
        }
    }
    let mut parents = Vec::new();

    // ---- Reborrow ancestry and source containment ----
    for (index, loan) in graph.loans.iter().enumerate() {
        if !graph.permissions.contains_key(&loan.source.root) {
            return Err(InvalidGraph("unknown loan source root"));
        }
        if loan.kind == LoanKind::Shared && loan.writable {
            return Err(InvalidGraph("shared loan grants writes"));
        }
        let mut ancestry = BTreeSet::new();
        let mut parent = loan.parent;
        while let Some(id) = parent {
            if id.0 == index || !ancestry.insert(id) {
                return Err(InvalidGraph("cyclic reborrow ancestry"));
            }
            let source = graph.loans.get(id.0).ok_or(InvalidGraph("unknown parent loan"))?;
            if !source.source.contains(&loan.source) {
                return Err(InvalidGraph("parent loan does not reach reborrowed place"));
            }
            parent = source.parent;
        }
        parents.push(ancestry);
    }
    let origins = origins
        .into_iter()
        .map(|origin| origin.ok_or(InvalidGraph("loan has no creation point")))
        .collect::<Result<_, _>>()?;

    // ---- Reachable control flow ----
    let mut reachable = BTreeSet::new();
    let mut pending = vec![graph.entry];
    while let Some(node) = pending.pop() {
        if reachable.insert(node) {
            pending.extend(&graph.nodes[node].successors);
        }
    }
    Ok(Validated {
        reachable,
        parents,
        origins,
    })
}

/// Invocation bindings retain a complete slot map and actual source loans through the call boundary.
fn validate_invocations(graph: &Graph) -> Result<(), InvalidGraph> {
    for (span, invocation) in &graph.invocations {
        let evaluations = invocation
            .receiver_evaluation
            .iter()
            .chain(invocation.arguments.iter().map(|argument| &argument.evaluation));
        if std::iter::once(invocation.completion_node)
            .chain(invocation.final_accesses.iter().copied())
            .chain(evaluations.flat_map(|evaluation| {
                [evaluation.start_node, evaluation.end_node]
                    .into_iter()
                    .chain(evaluation.source_node)
            }))
            .any(|index| index >= graph.nodes.len())
        {
            return Err(InvalidGraph("invocation event link is outside callable"));
        }
        let mut slots = BTreeSet::new();
        let mut written_positions = BTreeSet::new();
        for argument in &invocation.arguments {
            if argument.slot >= invocation.arguments.len() || !slots.insert(argument.slot) {
                return Err(InvalidGraph("invocation has an incomplete or duplicate parameter slot"));
            }
            if argument.written_position >= invocation.arguments.len()
                || !written_positions.insert(argument.written_position)
            {
                return Err(InvalidGraph(
                    "invocation has an incomplete or duplicate written argument position",
                ));
            }
            for &dependency in &argument.dependencies {
                validate_invocation_loan(graph, *span, dependency)?;
            }
            match (argument.access, argument.loan) {
                (
                    IncanInputAccess::Shared | IncanInputAccess::InferredShared | IncanInputAccess::Exclusive,
                    Some(id),
                ) => {
                    let loan = graph
                        .loans
                        .get(id.0)
                        .ok_or(InvalidGraph("argument has an unknown loan"))?;
                    let expected = if argument.access.is_shared() {
                        LoanKind::Shared
                    } else {
                        LoanKind::Exclusive
                    };
                    if loan.kind != expected || loan.span != argument.span {
                        return Err(InvalidGraph("argument loan differs from its source access"));
                    }
                    if argument.source.as_ref() != Some(&loan.source) {
                        return Err(InvalidGraph("argument source differs from its selected loan"));
                    }
                    if let Root::Temporary {
                        owner,
                        expression,
                        invocation,
                    } = &loan.source.root
                        && (owner != &graph.owner
                            || !((*expression == argument.span && invocation == span)
                                || (loan.parent.is_some()
                                    && argument.span.start <= invocation.start
                                    && invocation.end <= argument.span.end)))
                    {
                        return Err(InvalidGraph("argument temporary belongs to another invocation"));
                    }
                    validate_invocation_loan(graph, *span, id)?;
                }
                (IncanInputAccess::Inferred | IncanInputAccess::Owned, None) => {
                    if let Some(source) = &argument.source
                        && !graph.permissions.contains_key(&source.root)
                    {
                        return Err(InvalidGraph("argument names an unknown source owner"));
                    }
                }
                _ => return Err(InvalidGraph("argument access and source loan disagree")),
            }
        }
        validate_invocation_receiver(graph, *span, invocation)?;
    }
    Ok(())
}

/// Validate the receiver's owned or borrowed representation and every carried dependency loan.
fn validate_invocation_receiver(
    graph: &Graph,
    span: HirSourceSpan,
    invocation: &Invocation,
) -> Result<(), InvalidGraph> {
    if invocation.receiver_owned {
        if invocation.receiver.is_some() || invocation.receiver_evaluation.is_none() {
            return Err(InvalidGraph("owned receiver has a borrow loan or no evaluation"));
        }
        if let Some(source) = &invocation.receiver_source
            && !graph.permissions.contains_key(&source.root)
        {
            return Err(InvalidGraph("owned receiver names an unknown source owner"));
        }
        if invocation
            .receiver_dependencies
            .iter()
            .any(|dependency| graph.loans.get(dependency.0).is_none())
        {
            return Err(InvalidGraph("owned receiver has an unknown dependency loan"));
        }
    } else if invocation.receiver_source.is_some() {
        return Err(InvalidGraph("borrowed receiver retains separate owned state"));
    } else if invocation
        .receiver_dependencies
        .iter()
        .any(|dependency| graph.loans.get(dependency.0).is_none())
    {
        return Err(InvalidGraph("borrowed receiver has an unknown carried dependency loan"));
    }
    if let Some(receiver) = invocation.receiver {
        let loan = graph
            .loans
            .get(receiver.0)
            .ok_or(InvalidGraph("invocation has an unknown receiver loan"))?;
        if !invocation.receiver_dependencies.is_empty()
            && !matches!(
                &loan.source.root,
                Root::Temporary {
                    owner,
                    expression,
                    invocation,
                } if owner == &graph.owner && expression == &loan.span && invocation == &span
            )
        {
            return Err(InvalidGraph(
                "carried receiver dependencies do not belong to its temporary",
            ));
        }
        validate_invocation_loan(graph, span, receiver)?;
    }
    for dependency in &invocation.receiver_dependencies {
        validate_invocation_loan(graph, span, *dependency)?;
    }
    Ok(())
}

/// A retained argument or receiver loan must participate in the graph's actual invocation operation.
fn validate_invocation_loan(graph: &Graph, span: HirSourceSpan, id: LoanId) -> Result<(), InvalidGraph> {
    let loan = graph
        .loans
        .get(id.0)
        .ok_or(InvalidGraph("invocation has an unknown loan"))?;
    if !graph.nodes.iter().any(|node| {
        node.span == span
            && matches!(&node.event,
        Event::Access { place, access: Access::Read, through: Some(actual) } if *actual == id && place == &loan.source)
    }) {
        return Err(InvalidGraph("invocation does not retain its argument or receiver loan"));
    }
    Ok(())
}

/// Current-source value classifications must name exact compatible events and cannot share one event.
pub(super) fn validate_value_uses(graph: &Graph) -> Result<(), InvalidGraph> {
    let mut retained = BTreeSet::new();
    let mut map_err_invocations = BTreeSet::new();
    let mut map_err_callbacks = BTreeSet::new();
    for (span, value_use) in &graph.value_uses {
        if value_use.kind == ValueUseKind::CallResult && !value_use.accesses.is_empty() {
            return Err(InvalidGraph("independent call result retains stored access"));
        }
        if value_use.kind != ValueUseKind::CallResult && value_use.accesses.is_empty() {
            return Err(InvalidGraph("stored value use has no retained access"));
        }
        let roles = value_use.accesses.iter().map(|access| access.role).collect::<Vec<_>>();
        if value_use.kind != ValueUseKind::CallResult && value_use.result_map_err.is_some() {
            return Err(InvalidGraph("stored value use retains a callback"));
        }
        if let Some(map_err) = value_use.result_map_err {
            graph
                .invocations
                .get(span)
                .ok_or(InvalidGraph("map_err value use has no exact receiver invocation"))?;
            let invocation = graph
                .invocations
                .get(&map_err.invocation)
                .ok_or(InvalidGraph("map_err value use has no exact invocation"))?;
            let [argument] = invocation.arguments.as_slice() else {
                return Err(InvalidGraph("map_err invocation has no exact callback argument"));
            };
            if map_err.receiver != *span
                || !map_err_invocations.insert(map_err.invocation)
                || !map_err_callbacks.insert(map_err.callback)
                || argument.span != map_err.callback
                || argument.slot != 0
                || argument.written_position != 0
                || argument.access != incan_semantics_core::IncanInputAccess::Inferred
                || argument.loan.is_some()
                || argument.source.is_some()
            {
                return Err(InvalidGraph("map_err value use differs from its invocation tuple"));
            }
        }
        if !matches!(
            roles.as_slice(),
            [ValueUseRole::Stored] | [ValueUseRole::MatchSubject, ValueUseRole::MatchPayload]
        ) && value_use.kind != ValueUseKind::CallResult
        {
            return Err(InvalidGraph(
                "value-use access roles differ from their source classification",
            ));
        }
        for classified in &value_use.accesses {
            if !retained.insert(classified.node) {
                return Err(InvalidGraph("value-use access is retained more than once"));
            }
            let node = graph
                .nodes
                .get(classified.node)
                .ok_or(InvalidGraph("value-use access is outside callable"))?;
            let expected = match value_use.kind {
                ValueUseKind::Read => Access::Read,
                ValueUseKind::Move => Access::Move,
                ValueUseKind::CallResult => {
                    return Err(InvalidGraph("call result retains stored access"));
                }
            };
            if node.span.expansion != span.expansion
                || node.span.start < span.start
                || node.span.end > span.end
                || !matches!(&node.event,
                    Event::Access { place, access, through }
                        if place == &classified.place
                            && *access == expected
                            && *access == classified.access
                            && *through == classified.through)
            {
                return Err(InvalidGraph("value-use access differs from its source classification"));
            }
        }
    }
    Ok(())
}

/// Stored initializer events belong to one explicit destination and must read/move its exact source within the
/// initializer's expansion-bearing range. This validates retained links; it never discovers them by searching spans.
fn validate_owned_initializations(graph: &Graph) -> Result<(), InvalidGraph> {
    let mut sources = BTreeSet::new();
    for (destination, initializer) in &graph.owned_locals {
        if destination.kind != incan_semantics_core::SemanticSourceTargetKind::Local
            || graph.local_loans.contains_key(destination)
            || graph
                .permissions
                .get(&Root::Binding(destination.clone()))
                .is_none_or(|permission| !permission.transferable)
        {
            return Err(InvalidGraph("owned initializer has no independent local owner"));
        }
        match (&initializer.source, initializer.access_node) {
            (None, None) => {}
            (Some(source), Some(index)) => {
                if matches!(&source.root, Root::Binding(root) if root == destination)
                    || !graph.permissions.contains_key(&source.root)
                    || !sources.insert(index)
                {
                    return Err(InvalidGraph("owned initializer has an invalid or reused source access"));
                }
                let node = graph
                    .nodes
                    .get(index)
                    .ok_or(InvalidGraph("owned initializer access is outside callable"))?;
                if node.span.expansion != initializer.initializer.expansion
                    || node.span.start < initializer.initializer.start
                    || node.span.end > initializer.initializer.end
                    || !matches!(&node.event, Event::Access { place, access: Access::Read | Access::Move, .. } if place == source)
                {
                    return Err(InvalidGraph(
                        "owned initializer access differs from its retained source",
                    ));
                }
            }
            _ => {
                return Err(InvalidGraph(
                    "owned initializer source and access must be retained together",
                ));
            }
        }
    }
    Ok(())
}
