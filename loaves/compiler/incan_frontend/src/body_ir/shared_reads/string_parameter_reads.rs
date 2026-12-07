use super::{
    Candidate, FieldTypes, HashMap, HashSet, IncanPrimitiveType, IncanType, ReadContext, Signatures, argument_uses,
    bir, call_parameter, overlapping, temporary_is_read_only, walk, walk_mut,
};
use crate::body_ir::liveness::own_operands;

/// Retain a compiler-created text or nominal argument as a reference when its source and complete use are
/// observations. This closes the representation gap between an inferred-shared callee and the expression temporary
/// prepared by its caller, which otherwise copies a read that is not the last, without granting user bindings implicit
/// aliasing.
pub(super) fn retain_shared_call_temporaries(
    body: &mut bir::Body,
    signatures: &Signatures,
    field_types: &FieldTypes,
    candidates: &HashSet<Candidate>,
) {
    let shared_parameters = body
        .params
        .iter()
        .filter(|parameter| parameter.input_access.is_shared())
        .map(|parameter| parameter.local)
        .collect::<Vec<_>>();
    let mut retained = Vec::new();
    for (local, call_count) in shared_call_counts(&body.block.stmts, signatures, candidates) {
        if call_count != 1 {
            continue;
        }
        let Some(declaration) = body.locals.get(local.index()) else {
            continue;
        };
        if !lendable_carrier(&declaration.ty) || !matches!(declaration.origin, bir::LocalOrigin::Temporary) {
            continue;
        }
        let context = ReadContext {
            locals: &body.locals,
            signatures,
            field_types,
            candidates,
            local,
            cursor: false,
            derived: true,
        };
        if temporary_is_read_only(&body.block.stmts, &context, false)
            && has_retainable_initializer(&mut body.block.stmts, &context, &shared_parameters)
        {
            retained.push(local);
        }
    }
    for local in &retained {
        if let Some(declaration) = body.locals.get_mut(local.index()) {
            declaration.ty = IncanType::Ref(Box::new(declaration.ty.clone()));
        }
    }
    walk_mut(&mut body.block.stmts, &mut |statement| {
        let bir::StatementKind::Assign {
            place,
            rvalue: bir::Rvalue::Use(bir::Operand::Place(read)),
        } = &mut statement.kind
        else {
            return;
        };
        if place.local_id().is_some_and(|local| retained.contains(&local)) {
            read.fact = bir::OwnershipFact::Borrow;
            read.last_use = false;
        }
    });
}

/// Text and named nominals have a reference carrier that lowering lends exactly to an inferred-shared input.
fn lendable_carrier(ty: &IncanType) -> bool {
    matches!(ty, IncanType::Primitive(IncanPrimitiveType::Str) | IncanType::Named(_))
}

/// Require the temporary's owned value to come from storage that lowering can lend directly. Index, slice and
/// narrowed-payload reads materialize values rather than stable places, so their temporary must stay owned even when
/// its only subsequent use is a shared call. A nominal temporary is retained only from a copy of its source: one that
/// took the source by a move owns it and must still drop it. A move out of an inferred-shared parameter transfers
/// nothing, so it does not end the loan. An owned aggregate built during the remaining argument evaluations can
/// transfer the source just as a plain assignment can.
fn has_retainable_initializer(
    statements: &mut [bir::Statement],
    context: &ReadContext<'_>,
    shared_parameters: &[bir::LocalId],
) -> bool {
    let ReadContext {
        locals,
        signatures,
        candidates,
        local,
        ..
    } = *context;
    let mut initializers = 0;
    let mut retainable = true;
    let mut source = None;
    let mut live = false;
    let mut consumed = false;
    let text = locals
        .get(local.index())
        .is_some_and(|declaration| declaration.ty == IncanType::Primitive(IncanPrimitiveType::Str));
    walk_mut(statements, &mut |statement| {
        if let bir::StatementKind::Assign {
            place,
            rvalue: bir::Rvalue::Use(bir::Operand::Place(read)),
        } = &statement.kind
            && place.local_id() == Some(local)
            && place.projection.is_empty()
        {
            initializers += 1;
            retainable &= (text || read.fact == bir::OwnershipFact::Clone)
                && read
                    .place
                    .projection
                    .iter()
                    .all(|step| matches!(step, bir::PlaceElem::Field { .. }));
            source = Some(read.place.clone());
            live = true;
            return;
        }
        if !live || consumed {
            return;
        }
        if let Some(source) = &source {
            retainable &= !transfers_source(statement, source, shared_parameters, signatures, candidates);
        }
        if matches!(&statement.kind, bir::StatementKind::Call { args, .. }
            if args.iter().any(|argument| argument_uses(argument, local)))
        {
            consumed = true;
            return;
        }
    });
    let stable_source = source
        .as_ref()
        .and_then(bir::Place::local_id)
        .and_then(|source| locals.get(source.index()))
        .is_some_and(|source| !matches!(source.origin, bir::LocalOrigin::Temporary));
    retainable && consumed && initializers == 1 && stable_source
}

/// Find an overlapping move in an evaluated assignment or a call's authored owned slots. An inferred call slot
/// and a move out of an already shared parameter are insufficient evidence of a source transfer.
fn transfers_source(
    statement: &mut bir::Statement,
    source: &bir::Place,
    shared_parameters: &[bir::LocalId],
    signatures: &Signatures,
    candidates: &HashSet<Candidate>,
) -> bool {
    let moves_source = |operand: &bir::Operand| {
        matches!(operand, bir::Operand::Place(read)
            if read.fact == bir::OwnershipFact::Move
                && overlapping(source, &read.place)
                && !read.place.local_id().is_some_and(|moved| shared_parameters.contains(&moved)))
    };
    match &statement.kind {
        bir::StatementKind::Call { callee, args, .. } => args.iter().enumerate().any(|(index, argument)| {
            matches!(argument, bir::ArgumentElement::One(operand) if moves_source(operand))
                && call_parameter(callee, index, signatures, candidates)
                    .is_some_and(|parameter| parameter.access == incan_semantics_core::IncanInputAccess::Owned)
        }),
        bir::StatementKind::Assign { .. } => {
            let mut operands = Vec::new();
            own_operands(&mut statement.kind, &mut operands);
            operands.into_iter().any(|operand| moves_source(operand))
        }
        _ => false,
    }
}

/// Count selected shared-input calls by whole compiler temporary in one body walk, so bodies with many unrelated
/// temporaries do not turn the caller-retention pass into a locals-by-statements scan.
fn shared_call_counts(
    statements: &[bir::Statement],
    signatures: &Signatures,
    candidates: &HashSet<Candidate>,
) -> HashMap<bir::LocalId, usize> {
    let mut counts = HashMap::new();
    walk(statements, &mut |statement| {
        let bir::StatementKind::Call { callee, args, .. } = &statement.kind else {
            return;
        };
        for (index, argument) in args.iter().enumerate() {
            let bir::ArgumentElement::One(bir::Operand::Place(read)) = argument else {
                continue;
            };
            let Some(local) = read.place.local_id().filter(|_| read.place.projection.is_empty()) else {
                continue;
            };
            if call_parameter(callee, index, signatures, candidates)
                .and_then(|parameter| parameter.shared_owner(candidates))
                .is_some_and(lendable_carrier)
            {
                *counts.entry(local).or_insert(0) += 1;
            }
        }
    });
    counts
}
