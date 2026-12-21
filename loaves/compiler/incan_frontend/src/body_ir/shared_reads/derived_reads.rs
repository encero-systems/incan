//! Provenance checks for values projected into compiler temporaries and for iterator items derived from them.

use std::sync::Arc;

use super::call_proofs::{Checks, Conjunction, Proof};
use super::place_reads::independent_value;
use super::read_rules::statement_proof;
use super::{
    Candidate, CollectionTypeId, FieldTypes, HashSet, IncanPrimitiveType, IncanType, ReadContext, Signatures,
    argument_uses, bir, borrowed_temporary, operand_type, place_type, place_uses, projection_uses, shared_statement,
    uses, walk, walk_calls_mut,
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
            temporaries.push(local);
        }
    });
    Proof::all(
        temporaries
            .into_iter()
            .map(|temporary| derived_temporary_proof(statements, temporary, context, checks)),
    )
}

/// Publish the reference carrier for compiler temporaries that observe a lent source: its whole text, or a text field
/// of the lent value. The source remains the owner named by its type, and nothing writes or transfers it while it is
/// lent. A temporary initialized by a checked borrow of the whole text is already a loan; every other one becomes a
/// loan only when its complete use is read-only, where reading a dictionary entry by that key observes it. The
/// remaining temporaries keep their owned value, which lowering copies from the lent text at that initialization.
pub(super) fn retain_shared_temporaries(
    body: &mut bir::Body,
    source: bir::LocalId,
    signatures: &Signatures,
    field_types: &FieldTypes,
    candidates: &HashSet<Candidate>,
) {
    let retained = observing_temporaries(
        &body.block.stmts,
        &body.locals,
        source,
        signatures,
        field_types,
        candidates,
    );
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
            && read
                .place
                .projection
                .iter()
                .all(|step| matches!(step, bir::PlaceElem::Field { .. }))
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
    retained.retain(|(local, loan)| {
        let context = ReadContext {
            locals,
            signatures,
            field_types,
            candidates,
            // Text is no closure's storage.
            closures: &HashSet::new(),
            local: *local,
            cursor: false,
            derived: true,
        };
        *loan || temporary_is_read_only(statements, &context, true)
    });
    retained.into_iter().map(|(local, _)| local).collect()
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
            declaration.ty = IncanType::Ref(Box::new(declaration.ty.clone()));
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
/// With `lookup_keys`, reading a dictionary entry by the whole temporary is such an operation too.
pub(super) fn temporary_is_read_only(
    statements: &[bir::Statement],
    context: &ReadContext<'_>,
    lookup_keys: bool,
) -> bool {
    let mut initializations = 0;
    let mut accepted = true;
    walk(statements, &mut |statement| match &statement.kind {
        bir::StatementKind::Assign {
            place,
            rvalue: bir::Rvalue::Use(bir::Operand::Place(_)),
        } if place.local_id() == Some(context.local) && place.projection.is_empty() => initializations += 1,
        bir::StatementKind::Assign { place, .. } if place.local_id() == Some(context.local) => accepted = false,
        bir::StatementKind::Drop { local } if *local == context.local => {}
        _ => accepted &= (lookup_keys && keyed_lookup(statement, context)) || shared_statement(statement, context),
    });
    accepted && initializations == 1
}

/// Admit a statement that reads the temporary only as the key of dictionary entry reads. A store's key, a slice bound
/// and every other operand position stay with the ordinary proof.
fn keyed_lookup(statement: &bir::Statement, context: &ReadContext<'_>) -> bool {
    let unrelated = |value: &bir::Operand| !uses(value, context) && !projection_uses(value, context);
    let observed = |value: &bir::Operand| unrelated(value) || lookup_read(value, context);
    let kept = |place: &bir::Place| !context.reaches(place) && !place_uses(place, context);
    match &statement.kind {
        bir::StatementKind::Return { value: Some(value) } | bir::StatementKind::Expr { value } => {
            lookup_read(value, context)
        }
        bir::StatementKind::Assign {
            place,
            rvalue: bir::Rvalue::Use(value),
        } => kept(place) && lookup_read(value, context),
        bir::StatementKind::Assign {
            place,
            rvalue: bir::Rvalue::Match { scrutinee, arms },
        } => {
            kept(place)
                && lookup_read(scrutinee, context)
                && arms
                    .iter()
                    .all(|arm| arm.guard.as_ref().is_none_or(unrelated) && unrelated(&arm.result))
        }
        bir::StatementKind::Call { destination, args, .. } => {
            destination.as_ref().is_none_or(kept)
                && args
                    .iter()
                    .any(|argument| argument.as_one().is_some_and(|value| lookup_read(value, context)))
                && args.iter().all(|argument| match argument {
                    bir::ArgumentElement::One(value) => observed(value),
                    _ => !argument_uses(argument, context),
                })
        }
        _ => false,
    }
}

/// A read rooted elsewhere whose every projection naming the temporary indexes a dictionary by the whole temporary.
fn lookup_read(value: &bir::Operand, context: &ReadContext<'_>) -> bool {
    let bir::Operand::Place(read) = value else {
        return false;
    };
    let unrelated = |value: &bir::Operand| !uses(value, context) && !projection_uses(value, context);
    !context.reaches(&read.place)
        && place_uses(&read.place, context)
        && read
            .place
            .projection
            .iter()
            .enumerate()
            .all(|(depth, step)| match step {
                bir::PlaceElem::Index(index) if uses(index, context) => {
                    matches!(index.as_ref(), bir::Operand::Place(key) if key.place.projection.is_empty())
                        && dictionary_prefix(&read.place, depth, context)
                }
                bir::PlaceElem::Index(index) => unrelated(index),
                bir::PlaceElem::Slice { start, end, step } => {
                    [start, end, step].into_iter().flatten().all(|bound| unrelated(bound))
                }
                _ => true,
            })
}

/// Whether the projection prefix before `depth` selects a dictionary.
fn dictionary_prefix(place: &bir::Place, depth: usize, context: &ReadContext<'_>) -> bool {
    let prefix = bir::Place {
        root: place.root.clone(),
        projection: place.projection[..depth].to_vec(),
    };
    let Some(mut ty) = place_type(&prefix, context.locals, context.field_types) else {
        return false;
    };
    while let IncanType::Ref(inner) | IncanType::RefMut(inner) = ty {
        ty = *inner;
    }
    matches!(
        ty.collection(),
        Some((CollectionTypeId::Dict | CollectionTypeId::FrozenDict, _))
    )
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
            _ => statement_proof(statement, &temporary_context, checks),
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
