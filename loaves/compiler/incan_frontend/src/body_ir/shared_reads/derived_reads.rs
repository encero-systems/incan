//! Provenance checks for values projected into compiler temporaries and for iterator items derived from them.

use std::sync::Arc;

use super::call_proofs::{Checks, Conjunction, Proof};
use super::carrier_reads;
use super::place_reads::{independent_value, stored_part};
use super::read_rules::statement_proof;
use super::{
    Candidate, FieldTypes, HashSet, IncanPrimitiveType, IncanType, ReadContext, Signatures, bir, borrowed_temporary,
    operand_type, place_type, uses, walk, walk_calls_mut, walk_frames,
};

/// Check derived temporaries against a settled call hypothesis before retaining loop item loans.
pub(super) fn derived_temporaries_are_read_only(statements: &[bir::Statement], context: &ReadContext<'_>) -> bool {
    derived_temporaries_proof(statements, context, Checks::current(context.candidates)).holds(context.candidates)
}

/// Follow each compiler temporary initialized from the candidate and every builtin iteration item it yields. Returning,
/// storing, mutating or capturing a derived value refuses the owner before its initial read is rewritten as a loan. A
/// temporary that copies a text field out owns that text, so its later uses say nothing about the candidate.
pub(super) fn derived_temporaries_proof(
    statements: &[bir::Statement],
    context: &ReadContext<'_>,
    checks: Checks<'_>,
) -> Proof {
    let mut temporaries = Vec::new();
    let mut receivers = Vec::new();
    walk(statements, &mut |statement| {
        let bir::StatementKind::Assign {
            place,
            rvalue: bir::Rvalue::Use(source),
        } = &statement.kind
        else {
            return;
        };
        if uses(source, context)
            && let Some(source_type) = operand_type(source, context.locals, context.field_types)
            && !(source_type == IncanType::Primitive(IncanPrimitiveType::Str) && independent_value(source, context))
            && borrowed_temporary(source, place, &source_type, context.locals)
            && let Some(local) = place.local_id()
        {
            // A carrier handed over whole stays in place only as the receiver of its own methods.
            let handed_over = matches!(source, bir::Operand::Place(read) if read.fact == bir::OwnershipFact::Move);
            if handed_over && carrier_reads::is_carrier(&source_type) {
                receivers.push(local);
            } else {
                temporaries.push(local);
            }
        }
    });
    Proof::all(
        temporaries
            .into_iter()
            .map(|temporary| derived_temporary_proof(statements, temporary, context, checks)),
    )
    .and(|| {
        Proof::all(receivers.into_iter().map(|local| {
            let receiver = ReadContext {
                local,
                cursor: false,
                derived: true,
                ..*context
            };
            carrier_reads::receiver_proof(statements, &receiver, checks)
        }))
    })
}

/// Publish the reference carrier for compiler temporaries that observe a lent source: its whole text, or a text the
/// lent value stores in a field or an element. The source remains the owner named by its type, and nothing writes or
/// transfers it while it is lent. A temporary initialized by a checked borrow of the whole text is already a loan;
/// every other one becomes a loan only when its complete use is read-only. The remaining temporaries keep their owned
/// value, which lowering copies from the lent text at that initialization.
pub(super) fn retain_shared_temporaries(
    body: &mut bir::Body,
    source: bir::LocalId,
    signatures: &Signatures,
    field_types: &FieldTypes,
    candidates: &HashSet<Candidate>,
) {
    let mut retained = HashSet::new();
    walk_frames(&body.block.stmts, &mut |frame| {
        retained.extend(observing_temporaries(
            frame,
            &body.locals,
            source,
            signatures,
            field_types,
            candidates,
        ));
    });
    if !retained.is_empty() {
        lend_temporaries(&mut Arc::make_mut(&mut body.block).stmts, &mut body.locals, &retained);
    }
}

/// Select the text temporaries of `source` that [`retain_shared_temporaries`] lends in one executable frame: a body, or
/// a closure whose captures live in the enclosing body's local table.
pub(super) fn observing_temporaries(
    statements: &[bir::Statement],
    locals: &[bir::LocalDecl],
    source: bir::LocalId,
    signatures: &Signatures,
    field_types: &FieldTypes,
    candidates: &HashSet<Candidate>,
) -> HashSet<bir::LocalId> {
    // Text is no closure's storage.
    let none = HashSet::new();
    let observed = |local| ReadContext {
        locals,
        signatures,
        field_types,
        candidates,
        closures: &none,
        local,
        cursor: false,
        derived: true,
    };
    let mut retained = Vec::new();
    walk(statements, &mut |statement| {
        let bir::StatementKind::Assign {
            place,
            rvalue: bir::Rvalue::Use(bir::Operand::Place(read)),
        } = &statement.kind
        else {
            return;
        };
        if read.place.local_id() != Some(source) {
            return;
        }
        let Some(local) = place.local_id() else { return };
        let Some(declaration) = locals.get(local.index()) else {
            return;
        };
        if declaration.ty == IncanType::Primitive(IncanPrimitiveType::Str)
            && place.projection.is_empty()
            && stored_part(&read.place, &observed(source))
            && matches!(declaration.origin, bir::LocalOrigin::Temporary)
            && place_type(&read.place, locals, field_types).as_ref() == Some(&declaration.ty)
            && matches!(
                read.fact,
                bir::OwnershipFact::Borrow | bir::OwnershipFact::Clone | bir::OwnershipFact::Move
            )
        {
            let loan = read.fact == bir::OwnershipFact::Borrow && read.place.projection.is_empty();
            retained.push((local, loan));
        }
    });
    retained.retain(|(local, loan)| *loan || temporary_is_read_only(statements, &observed(*local)));
    let mut lent = retained.into_iter().map(|(local, _)| local).collect::<HashSet<_>>();
    lent.extend(carrier_reads::observing_carriers(
        statements,
        &ReadContext {
            derived: false,
            ..observed(source)
        },
    ));
    lent
}

/// Give each selected temporary, one of a closure's frame included, a reference to its type and make its one
/// initialization a loan.
pub(super) fn lend_temporaries(
    statements: &mut [bir::Statement],
    locals: &mut [bir::LocalDecl],
    retained: &HashSet<bir::LocalId>,
) {
    for local in retained {
        if let Some(declaration) = locals.get_mut(local.index()) {
            if matches!(declaration.ty, IncanType::TypeVar(_)) {
                // Only an instance knows whether its argument is lent.
                declaration.inferred_loan = true;
            } else {
                declaration.ty = IncanType::Ref(Box::new(declaration.ty.clone()));
            }
        }
    }
    walk_calls_mut(statements, &mut |statement| {
        if let bir::StatementKind::Assign {
            place,
            rvalue: bir::Rvalue::Use(bir::Operand::Place(read)),
        } = &mut statement.kind
            && place.local_id().is_some_and(|local| retained.contains(&local))
        {
            read.fact = bir::OwnershipFact::Borrow;
            read.last_use = false;
        }
    });
}

/// Prove a compiler temporary's complete use while exempting its one checked initialization. A caller may retain
/// that temporary as a reference only when every subsequent operation is already valid for a shared parameter.
pub(super) fn temporary_is_read_only(statements: &[bir::Statement], context: &ReadContext<'_>) -> bool {
    initialized_value_proof(statements, context, Checks::current(context.candidates)).holds(context.candidates)
}

/// Prove the uses of a value with one checked place initialization. Keep conditional call dependencies in the proof so
/// a named carrier payload and a compiler temporary follow the same fixed-point read policy.
pub(super) fn initialized_value_proof(
    statements: &[bir::Statement],
    context: &ReadContext<'_>,
    checks: Checks<'_>,
) -> Proof {
    let mut initializations = 0;
    let mut accepted = Conjunction::default();
    walk(statements, &mut |statement| match &statement.kind {
        bir::StatementKind::Assign {
            place,
            rvalue: bir::Rvalue::Use(bir::Operand::Place(_)),
        } if place.local_id() == Some(context.local) && place.projection.is_empty() => {
            initializations += 1;
        }
        bir::StatementKind::Assign { place, .. } if place.local_id() == Some(context.local) => {
            accepted.add(false.into());
        }
        bir::StatementKind::Drop { local } if *local == context.local => {}
        _ => {
            accepted.add(
                carrier_reads::method_call_proof(statements, statement, context, checks)
                    .unwrap_or_else(|| statement_proof(statement, context, checks)),
            );
        }
    });
    accepted.add((initializations == 1).into());
    accepted.finish()
}

/// Prove one derived temporary and every item it yields without counting the temporary initialization or item
/// production as uses of those derived locals themselves.
fn derived_temporary_proof(
    statements: &[bir::Statement],
    temporary: bir::LocalId,
    context: &ReadContext<'_>,
    checks: Checks<'_>,
) -> Proof {
    let temporary_context = ReadContext {
        locals: context.locals,
        signatures: context.signatures,
        field_types: context.field_types,
        candidates: context.candidates,
        closures: context.closures,
        local: temporary,
        cursor: false,
        derived: true,
    };
    let mut conditions = Conjunction::default();
    walk(statements, &mut |statement| {
        if conditions.refused() {
            return;
        }
        let proof = match &statement.kind {
            bir::StatementKind::Assign {
                place,
                rvalue: bir::Rvalue::Use(source),
            } if place.local_id() == Some(temporary) && uses(source, context) => true.into(),
            bir::StatementKind::Assign { place, .. } if place.local_id() == Some(temporary) => false.into(),
            bir::StatementKind::IterNext {
                destination,
                iterator: source,
                ..
            } if uses(source, &temporary_context) => {
                iteration_item_proof(statements, destination.local_id(), context, checks)
            }
            bir::StatementKind::Drop { local } if *local == temporary => true.into(),
            _ => carrier_reads::method_call_proof(statements, statement, &temporary_context, checks)
                .unwrap_or_else(|| statement_proof(statement, &temporary_context, checks)),
        };
        conditions.add(proof);
    });
    conditions.finish()
}

/// Prove uses of one builtin loop item while exempting the `IterNext` statement that initializes it.
fn iteration_item_proof(
    statements: &[bir::Statement],
    item: Option<bir::LocalId>,
    context: &ReadContext<'_>,
    checks: Checks<'_>,
) -> Proof {
    let Some(item) = item else { return false.into() };
    let item_context = ReadContext {
        locals: context.locals,
        signatures: context.signatures,
        field_types: context.field_types,
        candidates: context.candidates,
        closures: context.closures,
        local: item,
        cursor: false,
        derived: true,
    };
    let mut conditions = Conjunction::default();
    walk(statements, &mut |statement| {
        if conditions.refused() {
            return;
        }
        let proof = match &statement.kind {
            bir::StatementKind::IterNext { destination, .. } if destination.local_id() == Some(item) => true.into(),
            _ => statement_proof(statement, &item_context, checks),
        };
        conditions.add(proof);
    });
    conditions.finish()
}
