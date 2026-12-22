//! Option and Result values a builtin method only reads. A carrier method takes its receiver through a compiler
//! temporary. When the method hands on a scalar, a new carrier, or a value that is itself only read, that temporary can
//! be a loan of the carrier, and the payload or default the method hands on can be a loan too (RFC 164).

use std::collections::HashMap;
use std::sync::Arc;

use incan_lang::lang::builtins::BuiltinMethodId;
use incan_lang::lang::surface::option_methods::OptionMethodId;
use incan_lang::lang::surface::result_methods::ResultMethodId;
use incan_lang::lang::types::collections::CollectionTypeId;

use super::call_proofs::{Checks, Conjunction, Proof};
use super::derived_reads::{
    derived_temporaries_proof, initialized_value_proof, lend_temporaries, observing_temporaries,
};
use super::{
    Candidate, FieldTypes, HashSet, IncanType, ReadContext, Signatures, argument_uses, bir, closure_reads, place_type,
    place_uses, projection_uses, uses, walk, walk_calls_mut, walk_neighbors,
};

/// What a carrier method hands on from its receiver.
#[derive(Clone, Copy, PartialEq)]
enum CarrierMethod {
    /// The payload itself, or the default in its place.
    Payload,
    /// A new carrier, which owns every value it keeps.
    Carrier,
}

/// Classify a builtin method that takes a whole Option or Result apart.
fn carrier_method(callee: &bir::Callee) -> Option<CarrierMethod> {
    let bir::Callee::Method(target) = callee else {
        return None;
    };
    match target.builtin_operation()? {
        BuiltinMethodId::Option(OptionMethodId::Unwrap | OptionMethodId::UnwrapOr)
        | BuiltinMethodId::Result(ResultMethodId::Unwrap | ResultMethodId::UnwrapOr) => Some(CarrierMethod::Payload),
        _ => takes_callback(callee).then_some(CarrierMethod::Carrier),
    }
}

/// Whether a builtin Result method calls its one callback at most once, on a payload, and keeps nothing of it.
pub(super) fn takes_callback(callee: &bir::Callee) -> bool {
    matches!(callee, bir::Callee::Method(target) if matches!(
        target.builtin_result(),
        Some(
            ResultMethodId::Map
                | ResultMethodId::MapErr
                | ResultMethodId::AndThen
                | ResultMethodId::OrElse
                | ResultMethodId::Inspect
                | ResultMethodId::InspectErr
        )
    ))
}

/// Whether this type is a carrier whose methods take their receiver whole.
pub(super) fn is_carrier(ty: &IncanType) -> bool {
    matches!(
        ty.collection(),
        Some((CollectionTypeId::Option | CollectionTypeId::Result, _))
    )
}

/// Whether a read takes a whole collection out of a compiler temporary, as a loop over a method's answer does. When the
/// loop only reads its items, its iterator can borrow the answer instead.
pub(super) fn takes_answer(read: &bir::PlaceOperand, ty: &IncanType, locals: &[bir::LocalDecl]) -> bool {
    read.place.projection.is_empty()
        && read
            .place
            .local_id()
            .and_then(|local| locals.get(local.index()))
            .is_some_and(|local| matches!(local.origin, bir::LocalOrigin::Temporary))
        && matches!(
            ty.collection(),
            Some((
                CollectionTypeId::List | CollectionTypeId::Set | CollectionTypeId::Dict,
                _
            ))
        )
}

/// The method a statement calls with the whole local of `context` as its receiver, or as the default it hands on in
/// the payload's place, and with no other use of that local. Returns the method and its destination.
fn method_call<'a>(
    statement: &'a bir::Statement,
    context: &ReadContext<'_>,
) -> Option<(CarrierMethod, Option<&'a bir::Place>)> {
    let bir::StatementKind::Call {
        destination,
        callee,
        args,
        ..
    } = &statement.kind
    else {
        return None;
    };
    let method = carrier_method(callee)?;
    let inputs = if method == CarrierMethod::Payload { 2 } else { 1 };
    let mut reads = args
        .iter()
        .enumerate()
        .filter(|(_, argument)| argument_uses(argument, context));
    let (input, argument) = reads.next()?;
    let whole = matches!(argument.as_one(), Some(bir::Operand::Place(read))
        if read.place == bir::Place::from_local(context.local));
    (whole && input < inputs && reads.next().is_none()).then_some((method, destination.as_ref()))
}

/// Admit a carrier method that takes the whole local of `context` when nothing keeps what the method hands on. Any
/// other statement is left to the ordinary rules.
pub(super) fn method_call_proof(
    statements: &[bir::Statement],
    statement: &bir::Statement,
    context: &ReadContext<'_>,
    checks: Checks<'_>,
) -> Option<Proof> {
    let (method, destination) = method_call(statement, context)?;
    let Some(place) = destination.filter(|_| method == CarrierMethod::Payload) else {
        return Some(true.into());
    };
    // A result this pass already lent was proved when it was.
    let copies = place
        .local_id()
        .and_then(|result| context.locals.get(result.index()))
        .is_some_and(|result| {
            matches!(result.ty, IncanType::Ref(_)) || result.ty.abi_v0_facts().ownership.is_trivially_copy()
        });
    if copies && place.projection.is_empty() {
        return Some(true.into());
    }
    Some(
        lendable_result(place, context)
            .map_or_else(|| false.into(), |result| result_proof(statements, &result, checks)),
    )
}

/// The closures a frame builds, each by the temporary that holds it, so that a method call can look its callback up.
#[derive(Default)]
pub(super) struct Callbacks<'a>(HashMap<bir::LocalId, (&'a [bir::CallableParam], &'a bir::ClosureBody)>);

impl<'a> Callbacks<'a> {
    /// Record the closure that a statement builds.
    pub(super) fn record(&mut self, statement: &'a bir::Statement) {
        if let bir::StatementKind::Assign {
            place,
            rvalue: bir::Rvalue::Closure { params, body, .. },
        } = &statement.kind
            && place.projection.is_empty()
            && let Some(local) = place.local_id()
        {
            self.0.insert(local, (params, body));
        }
    }

    /// Whether calling `callback` with the receiver's payload leaves that payload where it is.
    fn reads_payload(&self, callback: &bir::Operand, context: &ReadContext<'_>, checks: Checks<'_>) -> Proof {
        let bir::Operand::Place(read) = callback else {
            return false.into();
        };
        let Some(local) = read.place.local_id().filter(|_| read.place.projection.is_empty()) else {
            return false.into();
        };
        if let Some((params, closure)) = self.0.get(&local) {
            return closure_reads::payload_reads(params, closure, context, checks)
                .map_or_else(|| false.into(), |(_, reads)| reads);
        }
        let lent = context
            .locals
            .get(local.index())
            .is_some_and(|local| match local.ty.callable_view_signature() {
                IncanType::Function { params, .. } => params
                    .first()
                    .is_some_and(|input| input.input_access.is_shared() || matches!(input.ty, IncanType::Ref(_))),
                _ => false,
            });
        lent.into()
    }
}

/// Prove that a method which builds a new carrier leaves its whole receiver, the local of `context`, where it is. The
/// method hands on the payload its callback is not called with, and an `inspect` hands on both, so such a payload must
/// be Copy. The callback must only read the payload it receives. When either takes a value out, the receiver gives that
/// value up at its last use, and lending the receiver would copy it instead. Any other statement is no such call.
pub(super) fn handover_proof(
    statement: &bir::Statement,
    context: &ReadContext<'_>,
    callbacks: &Callbacks<'_>,
    checks: Checks<'_>,
) -> Option<Proof> {
    let (CarrierMethod::Carrier, destination) = method_call(statement, context)? else {
        return None;
    };
    let bir::StatementKind::Call {
        callee: bir::Callee::Method(target),
        args,
        ..
    } = &statement.kind
    else {
        return None;
    };
    let receiver = context.locals.get(context.local.index())?;
    let Some((CollectionTypeId::Result, [present, error])) = receiver.ty.collection() else {
        return None;
    };
    let copies = |ty: &IncanType| ty.abi_v0_facts().ownership.is_trivially_copy();
    let method = target.builtin_result()?;
    let (called, other) = match method {
        ResultMethodId::Map | ResultMethodId::AndThen | ResultMethodId::Inspect => (present, error),
        _ => (error, present),
    };
    let observes = matches!(method, ResultMethodId::Inspect | ResultMethodId::InspectErr);
    let handed_on = copies(other) && (copies(called) || !observes);
    if destination.is_some() && !handed_on {
        return Some(false.into());
    }
    if copies(called) {
        return Some(true.into());
    }
    let callback = args.get(1).and_then(bir::ArgumentElement::as_one)?;
    Some(callbacks.reads_payload(callback, context, checks))
}

/// The compiler temporary that receives a method's payload, when it can hold a loan of it.
fn lendable_result<'a>(place: &bir::Place, context: &ReadContext<'a>) -> Option<ReadContext<'a>> {
    let local = place.local_id().filter(|_| place.projection.is_empty())?;
    let result = context.locals.get(local.index())?;
    (matches!(result.origin, bir::LocalOrigin::Temporary)
        && (matches!(result.ty, IncanType::TypeVar(_)) || result.ty.lends_in_place()))
    .then_some(ReadContext {
        local,
        cursor: false,
        derived: true,
        ..*context
    })
}

/// Whether every loop over a method's answer leaves the items in it. A loop that keeps its items takes them out of an
/// answer it owns, where a borrowed one would have to copy each.
fn loops_keep_items(statements: &[bir::Statement], result: &ReadContext<'_>) -> bool {
    let mut iterators = HashSet::new();
    let mut items = HashSet::new();
    walk(statements, &mut |statement| match &statement.kind {
        bir::StatementKind::Assign {
            place,
            rvalue: bir::Rvalue::Use(source),
        } if uses(source, result) => iterators.extend(place.local_id()),
        bir::StatementKind::IterNext {
            destination,
            iterator: bir::Operand::Place(cursor),
            ..
        } if cursor.place.local_id().is_some_and(|local| iterators.contains(&local)) => {
            items.extend(destination.local_id());
        }
        _ => {}
    });
    items.into_iter().all(|local| {
        let item = ReadContext { local, ..*result };
        let lent = observing_temporaries(
            statements,
            item.locals,
            local,
            item.signatures,
            item.field_types,
            item.candidates,
        );
        let mut kept = true;
        walk(statements, &mut |statement| {
            kept &= closure_reads::keeps_owner(&statement.kind, &item, &lent);
        });
        kept
    })
}

/// The user binding initialized by a whole-value rename of a method's answer, without changing its payload type.
fn named_payload(statement: &bir::Statement, result: &ReadContext<'_>) -> Option<bir::LocalId> {
    let bir::StatementKind::Assign {
        place,
        rvalue: bir::Rvalue::Use(bir::Operand::Place(read)),
    } = &statement.kind
    else {
        return None;
    };
    if read.place != bir::Place::from_local(result.local) || !place.projection.is_empty() {
        return None;
    }
    let local = place.local_id()?;
    let declaration = result.locals.get(local.index())?;
    (matches!(declaration.origin, bir::LocalOrigin::UserBinding)
        && result
            .locals
            .get(result.local.index())
            .is_some_and(|source| source.ty == declaration.ty))
    .then_some(local)
}

/// Prove that a method's result is only read, following its checked rename into a named payload and exempting the one
/// call that produces it and its own drop.
pub(super) fn result_proof(statements: &[bir::Statement], result: &ReadContext<'_>, checks: Checks<'_>) -> Proof {
    if !loops_keep_items(statements, result) {
        return false.into();
    }
    derived_temporaries_proof(statements, result, checks).and(|| {
        let whole = bir::Place::from_local(result.local);
        let mut conditions = Conjunction::default();
        let mut calls = 0;
        walk_neighbors(statements, &mut |statement, next| {
            if conditions.refused() {
                return;
            }
            conditions.add(match &statement.kind {
                bir::StatementKind::Call {
                    destination: Some(place),
                    args,
                    ..
                } if *place == whole => {
                    calls += 1;
                    (calls == 1 && !args.iter().any(|argument| argument_uses(argument, result))).into()
                }
                bir::StatementKind::Drop { local } if *local == result.local => true.into(),
                _ => named_payload(statement, result).map_or_else(
                    || closure_reads::statement_proof(statement, next, result, checks),
                    |local| initialized_value_proof(statements, &ReadContext { local, ..*result }, checks),
                ),
            });
        });
        conditions.finish()
    })
}

/// Prove that a temporary, initialized once from the value it reads, is only the receiver of carrier methods whose
/// results nothing keeps.
pub(super) fn receiver_proof(statements: &[bir::Statement], receiver: &ReadContext<'_>, checks: Checks<'_>) -> Proof {
    let whole = bir::Place::from_local(receiver.local);
    let mut initializations = 0;
    let mut conditions = Conjunction::default();
    walk(statements, &mut |statement| {
        if conditions.refused() {
            return;
        }
        if let Some(proof) = method_call_proof(statements, statement, receiver, checks) {
            conditions.add(proof);
            return;
        }
        if let bir::StatementKind::Assign {
            place,
            rvalue: bir::Rvalue::Use(value),
        } = &statement.kind
            && *place == whole
        {
            initializations += 1;
            conditions.add((initializations == 1 && !uses(value, receiver)).into());
            return;
        }
        let mut reached = false;
        statement.kind.visit_storage_accesses(|access| {
            reached |= match access {
                bir::StorageAccess::Operand(operand, _) => {
                    uses(operand, receiver) || projection_uses(operand, receiver)
                }
                bir::StorageAccess::Destination(place) => receiver.reaches(place) || place_uses(place, receiver),
                bir::StorageAccess::Unsupported => true,
            };
        });
        conditions.add((!reached).into());
    });
    conditions.finish()
}

/// The temporaries that take a carrier out of the lent `source` only to call its methods. Each becomes a loan of what
/// it now copies; [`lend_results`] lends what those methods hand on.
pub(super) fn observing_carriers(statements: &[bir::Statement], source: &ReadContext<'_>) -> HashSet<bir::LocalId> {
    let mut receivers = Vec::new();
    walk(statements, &mut |statement| {
        if let bir::StatementKind::Assign {
            place,
            rvalue: bir::Rvalue::Use(bir::Operand::Place(read)),
        } = &statement.kind
            && read.place.local_id() == Some(source.local)
            && read
                .place
                .projection
                .iter()
                .all(|step| matches!(step, bir::PlaceElem::Field { .. }))
            && place.projection.is_empty()
            && let Some(local) = place.local_id()
            && let Some(declaration) = source.locals.get(local.index())
            && matches!(declaration.origin, bir::LocalOrigin::Temporary)
            && is_carrier(&declaration.ty)
            && place_type(&read.place, source.locals, source.field_types).as_ref() == Some(&declaration.ty)
        {
            receivers.push(ReadContext {
                local,
                cursor: false,
                derived: true,
                ..*source
            });
        }
    });
    receivers.retain(|receiver| {
        receiver_proof(statements, receiver, Checks::current(source.candidates)).holds(source.candidates)
    });
    receivers.into_iter().map(|receiver| receiver.local).collect()
}

/// Lend the payload or the default that each method hands on when nothing keeps it, with the text it is read through. A
/// receiver the frame owns stays in its temporary until the frame drops it. A frame that can suspend holds no such
/// loan.
pub(super) fn lend_results(
    body: &mut bir::Body,
    signatures: &Signatures,
    field_types: &FieldTypes,
    candidates: &HashSet<Candidate>,
) {
    if body.is_async || body.is_generator() {
        return;
    }
    let mut lent = HashSet::new();
    let mut frames = vec![body.block.stmts.as_slice()];
    while let Some(statements) = frames.pop() {
        walk_neighbors(statements, &mut |statement, _next| match &statement.kind {
            bir::StatementKind::Assign {
                rvalue: bir::Rvalue::Closure { body: closure, .. },
                ..
            } => frames.push(&closure.stmts),
            bir::StatementKind::Call {
                destination: Some(place),
                callee,
                args,
                ..
            } if carrier_method(callee) == Some(CarrierMethod::Payload) => {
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
                if let Some(result) = lendable_result(place, &context)
                    && result_proof(statements, &result, Checks::current(candidates)).holds(candidates)
                {
                    let mut named = HashSet::new();
                    walk(statements, &mut |statement| {
                        named.extend(named_payload(statement, &result))
                    });
                    // A named answer outlives the receiver/default temporaries. Each must already borrow stable
                    // storage.
                    if !named.is_empty() && !payload_inputs_are_lent(args, &body.locals) {
                        return;
                    }
                    lent.insert(result.local);
                    lent.extend(observing_temporaries(
                        statements,
                        &body.locals,
                        result.local,
                        signatures,
                        field_types,
                        candidates,
                    ));
                    for local in named {
                        lent.insert(local);
                        lent.extend(observing_temporaries(
                            statements,
                            &body.locals,
                            local,
                            signatures,
                            field_types,
                            candidates,
                        ));
                    }
                }
            }
            _ => {}
        });
    }
    if lent.is_empty() {
        return;
    }
    let statements = &mut Arc::make_mut(&mut body.block).stmts;
    lend_temporaries(statements, &mut body.locals, &lent);
    walk_calls_mut(statements, &mut |statement| {
        if let bir::StatementKind::Assign {
            place,
            rvalue: bir::Rvalue::Use(bir::Operand::Place(read)),
        } = &mut statement.kind
            && read.place.projection.is_empty()
            && read.place.local_id().is_some_and(|local| lent.contains(&local))
        {
            read.fact = if place.projection.is_empty() && place.local_id().is_some_and(|local| lent.contains(&local)) {
                bir::OwnershipFact::Copy
            } else if read.fact == bir::OwnershipFact::Move {
                bir::OwnershipFact::Borrow
            } else {
                read.fact
            };
            read.last_use = false;
        }
    });
}

/// A named selection can retain a payload only from stable shared inputs. An owned temporary or mutable input needs
/// its own snapshot because its storage can end or change before the selected binding's last use.
fn payload_inputs_are_lent(args: &[bir::ArgumentElement], locals: &[bir::LocalDecl]) -> bool {
    args.iter().take(2).all(|argument| {
        let Some(bir::Operand::Place(read)) = argument.as_one() else {
            return false;
        };
        read.place.projection.is_empty()
            && read
                .place
                .local_id()
                .and_then(|local| locals.get(local.index()))
                .is_some_and(|local| matches!(local.ty, IncanType::Ref(_)) || local.inferred_loan)
    })
}
