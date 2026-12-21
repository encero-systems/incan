//! Read-only Result transformations keep the untouched component lent inside their local carrier.

use std::collections::HashMap;
use std::sync::Arc;

use incan_lang::lang::surface::result_methods::ResultMethodId;

use super::call_proofs::Checks;
use super::carrier_reads::result_proof;
use super::{Candidate, FieldTypes, HashSet, IncanType, ReadContext, Signatures, bir, walk, walk_calls_mut};

/// The component retained without calling the callback. Observing methods hand on the whole receiver instead.
fn untouched_component(callee: &bir::Callee) -> Option<usize> {
    let bir::Callee::Method(target) = callee else {
        return None;
    };
    match target.builtin_result()? {
        ResultMethodId::Map => Some(1),
        ResultMethodId::MapErr => Some(0),
        _ => None,
    }
}

/// Retain a mixed carrier only when its input is already a shared loan and the complete result stays read-only.
/// The result owns its callback component and borrows the untouched component. Whole-value renames preserve that
/// exact layout; other typed boundaries retain their ordinary materialization rules. Suspended frames keep owners.
pub(super) fn retain(
    body: &mut bir::Body,
    signatures: &Signatures,
    field_types: &FieldTypes,
    candidates: &HashSet<Candidate>,
) {
    if body.is_async || body.is_generator() {
        return;
    }
    let mut retained = HashMap::new();
    let context = ReadContext {
        locals: &body.locals,
        signatures,
        field_types,
        candidates,
        closures: &HashSet::new(),
        local: bir::LocalId(0),
        cursor: false,
        derived: true,
    };
    walk(&body.block.stmts, &mut |statement| {
        if let Some((local, mixed)) = mixed_result(statement, &body.block.stmts, &context) {
            retained.insert(local, mixed);
        }
    });
    if retained.is_empty() {
        return;
    }
    // Propagate layout through the existing whole-value aliases, including borrowed observer temporaries.
    walk(&body.block.stmts, &mut |statement| {
        if let bir::StatementKind::Assign {
            place,
            rvalue: bir::Rvalue::Use(bir::Operand::Place(read)),
        } = &statement.kind
            && read.place.projection.is_empty()
            && place.projection.is_empty()
            && let Some(source) = read.place.local_id().and_then(|local| retained.get(&local)).cloned()
            && let Some(local) = place.local_id()
        {
            let carrier = match source {
                IncanType::Ref(inner) => *inner,
                source => source,
            };
            let ty = match &body.locals[local.index()].ty {
                IncanType::Ref(_) => IncanType::Ref(Box::new(carrier)),
                _ => carrier,
            };
            retained.insert(local, ty);
        }
    });
    for (local, ty) in &retained {
        body.locals[local.index()].ty = ty.clone();
    }
    // Shared aliases copy the reference; owned mixed carriers still transfer their callback component.
    walk_calls_mut(&mut Arc::make_mut(&mut body.block).stmts, &mut |statement| {
        if let bir::StatementKind::Assign {
            place,
            rvalue: bir::Rvalue::Use(bir::Operand::Place(read)),
        } = &mut statement.kind
            && place
                .local_id()
                .and_then(|local| retained.get(&local))
                .is_some_and(|ty| matches!(ty, IncanType::Ref(_)))
        {
            read.fact = bir::OwnershipFact::Borrow;
            read.last_use = false;
        }
    });
}

/// Select a shared transformation whose complete result proof permits an untouched component loan.
fn mixed_result(
    statement: &bir::Statement,
    statements: &[bir::Statement],
    context: &ReadContext<'_>,
) -> Option<(bir::LocalId, IncanType)> {
    let bir::StatementKind::Call {
        destination: Some(place),
        callee,
        args,
        ..
    } = &statement.kind
    else {
        return None;
    };
    let Some(component) = untouched_component(callee) else {
        return None;
    };
    let Some(bir::Operand::Place(receiver)) = args.first().and_then(bir::ArgumentElement::as_one) else {
        return None;
    };
    let shared = receiver.place.projection.is_empty()
        && receiver
            .place
            .local_id()
            .and_then(|local| context.locals.get(local.index()))
            .is_some_and(|local| matches!(local.ty, IncanType::Ref(_)));
    let Some(local) = place.local_id().filter(|_| place.projection.is_empty()) else {
        return None;
    };
    let Some(declaration) = context.locals.get(local.index()) else {
        return None;
    };
    let IncanType::Generic { base, args } = &declaration.ty else {
        return None;
    };
    let Some(kept) = args.get(component) else { return None };
    if !shared || kept.abi_v0_facts().ownership.is_trivially_copy() || !kept.lends_in_place() {
        return None;
    }
    let result = ReadContext { local, ..*context };
    if !layout_stays_local(statements, local)
        || !result_proof(statements, &result, Checks::current(context.candidates)).holds(context.candidates)
    {
        return None;
    }
    let mut components = args.clone();
    components[component] = IncanType::Ref(Box::new(kept.clone()));
    let mixed = IncanType::Generic {
        base: base.clone(),
        args: components,
    };
    Some((local, mixed))
}

/// A mixed layout is private to this frame. Declared Callable inputs retain their original concrete ABI, so values
/// reaching one keep their original owned layout instead of copying a newly owned callback component to adapt it.
fn layout_stays_local(statements: &[bir::Statement], result: bir::LocalId) -> bool {
    let mut aliases = HashSet::from([result]);
    let mut local = true;
    walk(statements, &mut |statement| {
        if let bir::StatementKind::Assign {
            place,
            rvalue: bir::Rvalue::Use(bir::Operand::Place(read)),
        } = &statement.kind
            && read.place.local_id().is_some_and(|source| aliases.contains(&source))
            && let Some(destination) = place.local_id()
        {
            aliases.insert(destination);
        }
        if let bir::StatementKind::Call { callee, args, .. } = &statement.kind {
            let builtin = matches!(callee, bir::Callee::Method(target) if target.builtin_operation().is_some());
            if !builtin {
                for argument in args {
                    let operand = match argument {
                        bir::ArgumentElement::One(operand) | bir::ArgumentElement::Named { operand, .. } => operand,
                        bir::ArgumentElement::Spread(spread) => &spread.source,
                    };
                    if let bir::Operand::Place(read) = operand {
                        local &= !read.place.local_id().is_some_and(|source| aliases.contains(&source));
                    }
                }
            }
        }
    });
    local
}
