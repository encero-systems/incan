//! Loans for the text and nominal arguments a caller prepares for a call that only reads them.

use std::sync::Arc;

use super::place_reads::stored_part;
use super::{
    Candidate, FieldTypes, HashMap, HashSet, IncanPrimitiveType, IncanType, ReadContext, Signatures, argument_type,
    argument_uses, bir, call_argument_slot, call_input, lend_temporaries, read_only_callee, temporary_is_read_only,
    walk,
};
use crate::typechecker::TypeCheckInfo;
use incan_lang::lang::builtins::BuiltinMethodId;
use incan_lang::lang::surface::dict_methods::DictMethodId;

/// Retain a compiler-created text or nominal argument as a reference when its source and complete use are
/// observations. This closes the representation gap between a callee that only reads its argument, an inferred-shared
/// one or a builtin text operation, and the expression temporary prepared by its caller, which otherwise copies a read
/// that is not the last, without granting user bindings implicit aliasing.
pub(super) fn retain_shared_call_temporaries(
    body: &mut bir::Body,
    signatures: &Signatures,
    field_types: &FieldTypes,
    candidates: &HashSet<Candidate>,
    facts: Option<&TypeCheckInfo>,
) {
    let shared_parameters = body
        .params
        .iter()
        .filter(|parameter| parameter.input_access.is_shared())
        .map(|parameter| parameter.local)
        .collect::<Vec<_>>();
    let mut retained = HashSet::new();
    for (local, call_count) in reading_call_counts(&body.block.stmts, &body.locals, signatures, field_types, candidates)
    {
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
            closures: &HashSet::new(),
            local,
            cursor: false,
            derived: true,
        };
        if temporary_is_read_only(&body.block.stmts, &context)
            && has_retainable_initializer(&body.block.stmts, &context, &shared_parameters, facts)
        {
            retained.insert(local);
        }
    }
    if !retained.is_empty() {
        lend_temporaries(&mut Arc::make_mut(&mut body.block).stmts, &mut body.locals, &retained);
    }
}

/// Text and named nominals have a reference carrier that lowering lends exactly to an inferred-shared input.
fn lendable_carrier(ty: &IncanType) -> bool {
    matches!(ty, IncanType::Primitive(IncanPrimitiveType::Str) | IncanType::Named(_))
}

/// Require the temporary's owned value to come from storage that lowering can lend directly: a field path, which can
/// pass through the stored elements of a list or a dictionary. Slice and narrowed-payload reads materialize values
/// rather than stable places, so their temporary must stay owned even when its only subsequent use is a shared call. A
/// nominal temporary is retained only from a copy of its source: one that took the source by a move owns it and must
/// still drop it. A move out of an inferred-shared parameter transfers nothing, so it does not end the loan. Later
/// argument evaluation may transfer the backing storage through an aggregate construction or an owning call, before the
/// call that consumes the temporary.
fn has_retainable_initializer(
    statements: &[bir::Statement],
    context: &ReadContext<'_>,
    shared_parameters: &[bir::LocalId],
    facts: Option<&TypeCheckInfo>,
) -> bool {
    let ReadContext { locals, local, .. } = *context;
    let mut initializers = 0;
    let mut retainable = true;
    let mut source = None;
    let mut live = false;
    let mut consumed = false;
    let text = locals
        .get(local.index())
        .is_some_and(|declaration| declaration.ty == IncanType::Primitive(IncanPrimitiveType::Str));
    walk(statements, &mut |statement| {
        if let bir::StatementKind::Assign {
            place,
            rvalue: bir::Rvalue::Use(bir::Operand::Place(read)),
        } = &statement.kind
            && place.local_id() == Some(local)
            && place.projection.is_empty()
        {
            initializers += 1;
            retainable &= (text || read.fact == bir::OwnershipFact::Clone) && stored_part(&read.place, context);
            source = Some(read.place.clone());
            live = true;
            return;
        }
        if !live || consumed {
            return;
        }
        if let bir::StatementKind::Call { callee, args, .. } = &statement.kind
            && args.iter().any(|argument| argument_uses(argument, context))
        {
            if let Some(inputs) = facts.and_then(|facts| facts.call_input_overlaps(statement.span))
                && let Some(source) = &source
            {
                retainable &= !args.iter().enumerate().any(|(index, argument)| {
                    let Some(bir::Operand::Place(read)) = argument.as_one() else {
                        return false;
                    };
                    read.fact == bir::OwnershipFact::Move
                        && context.field_types.places.overlaps(source, &read.place, locals)
                        && call_argument_slot(callee, index).is_some_and(|(target, _, slot)| {
                            target == &inputs.target && inputs.pairs.iter().any(|pair| pair.owner_slot == slot)
                        })
                        && super::call_copies::takes_argument(callee, index, context.signatures, context.candidates)
                });
            }
            consumed = true;
            return;
        }
        if let Some(source) = &source {
            retainable &= !changes_backing(&statement.kind, source, context, shared_parameters);
        }
    });
    let stable_source = source
        .as_ref()
        .and_then(bir::Place::local_id)
        .and_then(|source| locals.get(source.index()))
        .is_some_and(|source| !matches!(source.origin, bir::LocalOrigin::Temporary));
    retainable && consumed && initializers == 1 && stable_source
}

/// Detect a transfer or a write of the backing storage during evaluation of a later argument. A call transfers only
/// through a selected owning slot; an already shared parameter retains its referent even when the provisional operand
/// says Move.
fn changes_backing(
    kind: &bir::StatementKind,
    source: &bir::Place,
    context: &ReadContext<'_>,
    shared_parameters: &[bir::LocalId],
) -> bool {
    let transfers = |read: &bir::PlaceOperand| {
        read.fact == bir::OwnershipFact::Move
            && context.field_types.places.overlaps(source, &read.place, context.locals)
            && !read
                .place
                .local_id()
                .is_some_and(|moved| shared_parameters.contains(&moved))
    };
    let overlaps = |place: &bir::Place| context.field_types.places.overlaps(source, place, context.locals);
    let mut changed = false;
    kind.visit_storage_accesses(|access| match access {
        bir::StorageAccess::Operand(bir::Operand::Place(read), bir::OperandAccess::Write) => {
            changed |= overlaps(&read.place);
        }
        bir::StorageAccess::Destination(place) => changed |= overlaps(place),
        bir::StorageAccess::Operand(bir::Operand::Place(read), bir::OperandAccess::Move) => {
            changed |= !matches!(kind, bir::StatementKind::Call { .. }) && transfers(read);
        }
        _ => {}
    });
    if let bir::StatementKind::Call { callee, args, .. } = kind {
        changed |= args.iter().enumerate().any(|(index, argument)| {
            matches!(argument.as_one(), Some(bir::Operand::Place(read)) if transfers(read))
                && super::call_copies::takes_argument(callee, index, context.signatures, context.candidates)
        });
    }
    changed
}

/// Count the calls that only read each whole compiler temporary in one body walk, so bodies with many unrelated
/// temporaries do not turn the caller-retention pass into a locals-by-statements scan.
fn reading_call_counts(
    statements: &[bir::Statement],
    locals: &[bir::LocalDecl],
    signatures: &Signatures,
    field_types: &FieldTypes,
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
            let text = locals
                .get(local.index())
                .is_some_and(|declaration| declaration.ty == IncanType::Primitive(IncanPrimitiveType::Str));
            if text && (read_only_callee(callee) || probed_dictionary_key(callee, index))
                || call_input(callee, index, signatures, candidates)
                    .and_then(|input| input.shared_owner(candidates, || argument_type(args, 0, locals, field_types)))
                    .is_some_and(|owner| lendable_carrier(&owner))
            {
                *counts.entry(local).or_insert(0) += 1;
            }
        }
    });
    counts
}

/// The key of `setdefault`, which the call probes with and copies only when it inserts. A text key the caller reads
/// again is lent to the call rather than copied before it.
fn probed_dictionary_key(callee: &bir::Callee, index: usize) -> bool {
    index == 1
        && matches!(callee, bir::Callee::Method(target)
            if target.builtin_operation() == Some(BuiltinMethodId::Dict(DictMethodId::SetDefault)))
}
