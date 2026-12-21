//! Read-only captures lent to a closure its frame outlives: one handed at once to a non-escaping callback slot, where
//! lexical adjacency excludes intervening mutation or argument evaluation, or one its frame binds and only calls
//! ([`frame_closures`]), when the frame only reads the captured value. Every other closure can leave its frame and
//! retains its value-capture contract (RFC 164).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::call_proofs::{Checks, Proof};
use super::carrier_reads;
use super::read_rules;
use super::{
    Candidate, FieldTypes, IncanType, ReadContext, Signatures, argument_type, bir, call_input, call_parameter,
    derived_temporaries_are_read_only, lend_temporaries, observed_argument, observing_temporaries, read_only_callee,
    scalar_projection, uses, walk, walk_mut, walk_neighbors,
};

/// Every body's closures that never leave their frame ([`frame_closures`]), found once per settlement.
pub(super) struct FrameClosures {
    by_body: Vec<Vec<HashSet<bir::LocalId>>>,
    none: HashSet<bir::LocalId>,
}

impl FrameClosures {
    /// Read each body's statements before any loan is published; a loan changes no closure's uses.
    pub(super) fn collect(modules: &[bir::BodyIrModule], signatures: &Signatures) -> Self {
        Self {
            by_body: modules
                .iter()
                .map(|module| {
                    module
                        .bodies
                        .iter()
                        .map(|body| frame_closures(body, signatures))
                        .collect()
                })
                .collect(),
            none: HashSet::new(),
        }
    }

    /// The closures of one body, by its position in the settled modules.
    pub(super) fn of(&self, module: usize, body: usize) -> &HashSet<bir::LocalId> {
        self.by_body
            .get(module)
            .and_then(|bodies| bodies.get(body))
            .unwrap_or(&self.none)
    }
}

/// The closures of one frame that never leave it, each named by the temporary that creates it. Such a closure is
/// bound at most once, to a local of the scope that creates it, and the temporary and that local are only called,
/// handed to a callback slot that keeps nothing, and dropped. The scope ends the closure before any value it captures,
/// so a capture its frame only reads can be a loan. A suspended frame has none, because a loan must not be held across
/// a suspension.
pub(super) fn frame_closures(body: &bir::Body, signatures: &Signatures) -> HashSet<bir::LocalId> {
    if body.is_async || body.is_generator() {
        return HashSet::new();
    }
    let mut holders = HashMap::new();
    let mut refused = HashSet::new();
    walk(&body.block.stmts, &mut |statement| {
        if let bir::StatementKind::Assign {
            place,
            rvalue: bir::Rvalue::Closure { .. },
        } = &statement.kind
            && place.projection.is_empty()
            && let Some(local) = place.local_id()
        {
            let temporary = body
                .locals
                .get(local.index())
                .is_some_and(|local| local.origin == bir::LocalOrigin::Temporary);
            if holders.insert(local, local).is_some() || !temporary {
                refused.insert(local);
            }
        }
    });
    if holders.is_empty() {
        return HashSet::new();
    }
    let created = holders.keys().copied().collect::<HashSet<_>>();

    // ---- Follow the one binding of each closure ----
    walk(&body.block.stmts, &mut |statement| {
        if let Some((binding, closure)) = closure_binding(statement)
            && created.contains(&closure)
        {
            let scope = |local: bir::LocalId| body.locals.get(local.index()).map(|local| local.scope);
            if scope(binding) != scope(closure) {
                refused.insert(closure);
            }
            if let Some(replaced) = holders.insert(binding, closure) {
                refused.extend([replaced, closure]);
            }
        }
    });

    // ---- Refuse a closure with any other use ----
    walk(&body.block.stmts, &mut |statement| {
        let mut refuse = |operand: &bir::Operand| {
            if let bir::Operand::Place(read) = operand
                && let Some(closure) = read.place.local_id().and_then(|local| holders.get(&local))
            {
                refused.insert(*closure);
            }
        };
        match &statement.kind {
            bir::StatementKind::Call { callee, args, .. } => {
                for (index, argument) in args.iter().enumerate() {
                    match argument {
                        bir::ArgumentElement::One(_) if signatures.only_calls(callee, index) => {}
                        bir::ArgumentElement::One(operand) | bir::ArgumentElement::Named { operand, .. } => {
                            refuse(operand);
                        }
                        bir::ArgumentElement::Spread(spread) => refuse(&spread.source),
                    }
                }
            }
            _ if closure_binding(statement).is_some_and(|(_, closure)| created.contains(&closure)) => {}
            kind => {
                kind.visit_storage_accesses(|access| {
                    if let bir::StorageAccess::Operand(operand, _) = access {
                        refuse(operand);
                    }
                });
                if let bir::StatementKind::Assign {
                    rvalue: bir::Rvalue::Match { arms, .. },
                    ..
                } = kind
                {
                    arms.iter().for_each(|arm| refuse(&arm.result));
                }
            }
        }
    });
    created.difference(&refused).copied().collect()
}

/// The user binding a statement gives a whole closure temporary, and that temporary.
fn closure_binding(statement: &bir::Statement) -> Option<(bir::LocalId, bir::LocalId)> {
    let bir::StatementKind::Assign {
        place,
        rvalue: bir::Rvalue::Use(bir::Operand::Place(read)),
    } = &statement.kind
    else {
        return None;
    };
    (place.projection.is_empty() && read.place.projection.is_empty() && read.fact == bir::OwnershipFact::Move)
        .then_some((place.local_id()?, read.place.local_id()?))
}

/// Recognize an immediate callback through canonical built-in semantics or a checked concrete only-called input.
fn immediate_callback(destination: &bir::Place, next: Option<&bir::Statement>, context: &ReadContext<'_>) -> bool {
    immediate_proof(destination, next, context, Checks::current(context.candidates)).holds(context.candidates)
}

/// Check adjacency and a unique callback argument, then retain the checked callee condition when it can change.
fn immediate_proof(
    destination: &bir::Place,
    next: Option<&bir::Statement>,
    context: &ReadContext<'_>,
    checks: Checks<'_>,
) -> Proof {
    let Some(local) = destination.local_id() else {
        return false.into();
    };
    if !destination.projection.is_empty()
        || !context
            .locals
            .get(local.index())
            .is_some_and(|local| matches!(local.origin, bir::LocalOrigin::Temporary))
    {
        return false.into();
    }
    let Some(bir::Statement {
        kind: bir::StatementKind::Call { callee, args, .. },
        ..
    }) = next
    else {
        return false.into();
    };
    let mut matching = args.iter().enumerate().filter(
        |(_, argument)| matches!(argument.as_one(), Some(bir::Operand::Place(read)) if read.place == *destination),
    );
    let Some((index, _)) = matching.next() else {
        return false.into();
    };
    if matching.next().is_some() {
        return false.into();
    }
    if carrier_reads::takes_callback(callee) && args.len() == 2 && index == 1 {
        true.into()
    } else {
        checks.immediate(context.signatures, callee, index)
    }
}

/// Do not introduce a loan while another input can change or transfer the same storage. Exclusive arguments are
/// conservatively excluded even through different roots: this pass does not establish alias identities for them.
fn independent_capture(
    operand: &bir::Operand,
    destination: &bir::Place,
    next: Option<&bir::Statement>,
    context: &ReadContext<'_>,
) -> bool {
    independent_proof(operand, destination, next, context, Checks::current(context.candidates))
        .holds(context.candidates)
}

/// Retain the conditions that keep other arguments independent from the newly introduced capture loan.
fn independent_proof(
    operand: &bir::Operand,
    destination: &bir::Place,
    next: Option<&bir::Statement>,
    context: &ReadContext<'_>,
    checks: Checks<'_>,
) -> Proof {
    let bir::Operand::Place(capture) = operand else {
        return true.into();
    };
    let Some(bir::Statement {
        kind: bir::StatementKind::Call { callee, args, .. },
        ..
    }) = next
    else {
        return false.into();
    };
    Proof::all(args.iter().enumerate().map(|(index, argument)| {
        let Some(value) = argument.as_one() else {
            return false.into();
        };
        let bir::Operand::Place(read) = value else {
            return true.into();
        };
        if read.place == *destination {
            return true.into();
        }
        Proof::from(
            read.fact != bir::OwnershipFact::MutBorrow
                && !context
                    .field_types
                    .places
                    .overlaps(&capture.place, &read.place, context.locals),
        )
        .and(|| checks.nonexclusive(context.signatures, callee, index))
    }))
}

/// Prove a captured local's complete deferred body and result against the same shared-call hypothesis as its caller.
fn capture_is_read_only(body: &bir::ClosureBody, local: bir::LocalId, context: &ReadContext<'_>) -> bool {
    capture_proof(body, local, context, Checks::current(context.candidates)).holds(context.candidates)
}

/// Check a capture's frame once and keep any forwarding conditions in its complete read proof.
fn capture_proof(body: &bir::ClosureBody, local: bir::LocalId, context: &ReadContext<'_>, checks: Checks<'_>) -> Proof {
    let captured = ReadContext {
        local,
        cursor: false,
        derived: false,
        ..*context
    };
    Proof::from(
        !body.consumes_environment
            && body.native_storage.as_ref().is_none_or(|storage| !storage.move_capture)
            && (!uses(&body.result, &captured) || scalar_projection(&body.result, &captured)),
    )
    .and(|| read_rules::readonly_proof(&body.stmts, &captured, checks))
}

/// Let a parameter remain shared when its only capture is read during the immediately following callback call.
pub(super) fn shared_statement(
    statement: &bir::Statement,
    next: Option<&bir::Statement>,
    context: &ReadContext<'_>,
) -> bool {
    statement_proof(statement, next, context, Checks::current(context.candidates)).holds(context.candidates)
}

/// An immediate capture can be lent under its callback contract, and a capture of a closure that never leaves its frame
/// under that closure's own read. If neither holds, the ordinary capture rule determines whether the statement can
/// still read this owner.
pub(super) fn statement_proof(
    statement: &bir::Statement,
    next: Option<&bir::Statement>,
    context: &ReadContext<'_>,
    checks: Checks<'_>,
) -> Proof {
    let owned_capture = || read_rules::statement_proof(statement, context, checks);
    let bir::StatementKind::Assign {
        place,
        rvalue: bir::Rvalue::Closure {
            captured_operands,
            body,
            ..
        },
    } = &statement.kind
    else {
        return owned_capture();
    };
    if captured_operands.len() != body.capture_locals.len() {
        return owned_capture();
    }
    if place.local_id().is_some_and(|local| context.closures.contains(&local)) {
        return Proof::all(
            captured_operands
                .iter()
                .zip(&body.capture_locals)
                .filter_map(|(operand, local)| {
                    uses(operand, context).then(|| capture_proof(body, *local, context, checks))
                }),
        );
    }
    immediate_proof(place, next, context, checks).choose(
        || {
            Proof::all(
                captured_operands
                    .iter()
                    .zip(&body.capture_locals)
                    .filter_map(|(operand, local)| {
                        uses(operand, context).then(|| {
                            independent_proof(operand, place, next, context, checks)
                                .and(|| capture_proof(body, *local, context, checks))
                        })
                    }),
            )
        },
        owned_capture,
    )
}

/// Retain call-graph dependencies inside admitted immediate closures as well as the caller's lexical statements.
/// A callee losing shared access invalidates the enclosing parameter's proof through this same reverse graph.
pub(super) fn dependencies(statements: &[bir::Statement], context: &ReadContext<'_>) -> HashSet<Candidate> {
    frame_dependencies(statements, context, false)
}

/// A callback can pass a field through compiler temporaries before calling its reader. Track every candidate call
/// input inside that frame, not just operands still rooted at the capture. Extra edges only schedule a recheck;
/// omitting one could leave the enclosing parameter shared after its callback's callee becomes consuming.
fn frame_dependencies(statements: &[bir::Statement], context: &ReadContext<'_>, callback: bool) -> HashSet<Candidate> {
    let mut dependencies = HashSet::new();
    walk_neighbors(statements, &mut |statement, next| {
        if let bir::StatementKind::Call { callee, args, .. } = &statement.kind {
            for (index, argument) in args.iter().enumerate() {
                let Some(value) = argument.as_one() else { continue };
                if !callback && !uses(value, context) {
                    continue;
                }
                let argument = |index| argument_type(args, index, context.locals, context.field_types);
                if let Some(dependency) = call_input(callee, index, context.signatures, context.candidates)
                    .filter(|selected| {
                        callback
                            || selected
                                .shared_owner(context.candidates, || argument(0))
                                .is_some_and(|owner| argument(index).as_ref() == Some(owner.as_ref()))
                    })
                    .and_then(|selected| selected.parameter.candidate)
                    .filter(|dependency| context.candidates.contains(dependency))
                {
                    dependencies.insert(dependency);
                }
            }
        }
        if let bir::StatementKind::Assign {
            place,
            rvalue:
                bir::Rvalue::Closure {
                    captured_operands,
                    body,
                    ..
                },
        } = &statement.kind
            && immediate_callback(place, next, context)
        {
            for (operand, local) in captured_operands.iter().zip(&body.capture_locals) {
                if uses(operand, context) {
                    let captured = ReadContext {
                        local: *local,
                        cursor: false,
                        derived: false,
                        ..*context
                    };
                    dependencies.extend(frame_dependencies(&body.stmts, &captured, true));
                }
            }
        }
    });
    dependencies
}

/// Whether every read of `owner` in its frame leaves it in place, and nothing writes it once `closure` is built. The
/// closure can then borrow the value for as long as it lives, which its own scope bounds, so a write that comes earlier
/// in the same loop runs after it ended. A temporary in `lent` borrows the owner, whatever its provisional read says.
fn frame_only_reads(
    statements: &[bir::Statement],
    owner: &ReadContext<'_>,
    closure: bir::LocalId,
    lent: &HashSet<bir::LocalId>,
) -> bool {
    if !derived_temporaries_are_read_only(statements, owner) {
        return false;
    }
    let whole = bir::Place::from_local(owner.local);
    let mut accepted = true;
    let mut built = false;
    walk_neighbors(statements, &mut |statement, next| {
        let mut writes = false;
        statement.kind.visit_storage_accesses(|access| {
            if let bir::StorageAccess::Destination(place) = access {
                writes |= *place == whole;
                built |= place.local_id() == Some(closure);
            }
        });
        accepted &= if writes {
            !built
        } else {
            shared_statement(statement, next, owner) && keeps_owner(&statement.kind, owner, lent)
        };
    });
    accepted
}

/// Whether an operand's provisional read hands the owner over.
fn transfers(operand: &bir::Operand, owner: &ReadContext<'_>) -> bool {
    uses(operand, owner) && matches!(operand, bir::Operand::Place(read) if read.fact == bir::OwnershipFact::Move)
}

/// Whether a statement leaves the owner where it is, counting a call that only borrows its last read. A call that lends
/// or observes the argument keeps the owner, and so does a temporary in `lent`, whatever the provisional read says;
/// every other last read takes it.
pub(super) fn keeps_owner(kind: &bir::StatementKind, owner: &ReadContext<'_>, lent: &HashSet<bir::LocalId>) -> bool {
    let mut kept = true;
    match kind {
        bir::StatementKind::Assign {
            place,
            rvalue: bir::Rvalue::Use(_),
        } if place.projection.is_empty() && place.local_id().is_some_and(|local| lent.contains(&local)) => {}
        bir::StatementKind::Call { callee, args, .. } => {
            for (index, argument) in args.iter().enumerate() {
                let operand = match argument {
                    bir::ArgumentElement::One(operand) | bir::ArgumentElement::Named { operand, .. } => operand,
                    bir::ArgumentElement::Spread(spread) => &spread.source,
                };
                kept &= !transfers(operand, owner)
                    || read_only_callee(callee)
                    || observed_argument(callee, index)
                    || call_parameter(callee, index, owner.signatures, owner.candidates)
                        .is_some_and(|parameter| parameter.takes_loan(owner.candidates));
            }
        }
        _ => kind.visit_storage_accesses(|access| {
            if let bir::StorageAccess::Operand(operand, _) = access {
                kept &= !transfers(operand, owner);
            }
        }),
    }
    kept
}

/// Publish capture loans only after callable signatures settle, for a callback its callee cannot retain past the call
/// and for a closure its frame only calls. Each loan's deferred body has independently proved that it neither changes
/// nor transfers the captured owner. The text such a body reads from its captures is lent to it the same way.
pub(super) fn retain(
    body: &mut bir::Body,
    signatures: &Signatures,
    field_types: &FieldTypes,
    candidates: &HashSet<Candidate>,
    closures: &HashSet<bir::LocalId>,
) {
    ClosureLoans::proved(body, signatures, field_types, candidates, closures).publish(body);
}

/// The loans that the closures of one body were proved to take, before any of them changes the body.
#[derive(Default)]
struct ClosureLoans {
    /// Each lent capture, by the temporary that creates its closure and its position there.
    captures: HashSet<(bir::LocalId, usize)>,
    /// The callbacks that borrow the payload they are called with, each by the temporary that creates it.
    readers: HashSet<bir::LocalId>,
    /// The temporaries, of the body or of one of its closures, that borrow what they read.
    observed: HashSet<bir::LocalId>,
}

impl ClosureLoans {
    /// Prove each closure's loans against the final callable signatures.
    fn proved(
        body: &bir::Body,
        signatures: &Signatures,
        field_types: &FieldTypes,
        candidates: &HashSet<Candidate>,
        closures: &HashSet<bir::LocalId>,
    ) -> Self {
        let mut loans = Self::default();
        walk_neighbors(&body.block.stmts, &mut |statement, next| {
            let bir::StatementKind::Assign {
                place,
                rvalue:
                    bir::Rvalue::Closure {
                        params,
                        captured_operands,
                        body: closure,
                        ..
                    },
            } = &statement.kind
            else {
                return;
            };
            if captured_operands.len() != closure.capture_locals.len() {
                return;
            }
            let context = |local| ReadContext {
                locals: &body.locals,
                signatures,
                field_types,
                candidates,
                closures,
                local,
                cursor: false,
                derived: false,
            };
            let readers_of =
                |local| observing_temporaries(&closure.stmts, &body.locals, local, signatures, field_types, candidates);
            let Some(destination) = place.local_id() else { return };
            let kept = closures.contains(&destination);
            let immediate = immediate_callback(place, next, &context(destination));
            if immediate && let Some(input) = lent_payload(params, closure, next, &context(destination)) {
                loans.readers.insert(destination);
                loans.observed.extend(readers_of(input));
            }
            for (index, (operand, local)) in captured_operands.iter().zip(&closure.capture_locals).enumerate() {
                let context = context(*local);
                if !capture_is_read_only(closure, *local, &context) {
                    continue;
                }
                loans.observed.extend(readers_of(*local));
                let bir::Operand::Place(read) = operand else { continue };
                if !matches!(read.fact, bir::OwnershipFact::Clone | bir::OwnershipFact::Move) {
                    continue;
                }
                if immediate && independent_capture(operand, place, next, &context) {
                    loans.captures.insert((destination, index));
                } else if kept && let Some(readers) = captures_in_place(read, body, destination, &context) {
                    loans.captures.insert((destination, index));
                    loans.observed.extend(readers);
                }
            }
        });
        loans
    }

    /// Publish only the individually proved facts.
    fn publish(self, body: &mut bir::Body) {
        if self.captures.is_empty() && self.readers.is_empty() && self.observed.is_empty() {
            return;
        }
        let statements = &mut Arc::make_mut(&mut body.block).stmts;
        walk_mut(statements, &mut |statement| {
            if let bir::StatementKind::Assign {
                place,
                rvalue:
                    bir::Rvalue::Closure {
                        params,
                        captured_operands,
                        body: closure,
                        ..
                    },
            } = &mut statement.kind
                && let Some(destination) = place.local_id()
            {
                if self.readers.contains(&destination)
                    && let [input] = params.as_mut_slice()
                {
                    input.input_access = incan_semantics_core::IncanInputAccess::InferredShared;
                }
                // An environment holding a loan never promises an auto trait, so the checked storage has nothing to
                // add.
                if self.captures.iter().any(|(lent, _)| *lent == destination) {
                    closure.native_storage = None;
                }
                for (index, operand) in captured_operands.iter_mut().enumerate() {
                    if self.captures.contains(&(destination, index))
                        && let bir::Operand::Place(read) = operand
                    {
                        read.fact = bir::OwnershipFact::Borrow;
                        read.last_use = false;
                    }
                }
            }
        });
        if !self.observed.is_empty() {
            lend_temporaries(statements, &mut body.locals, &self.observed);
        }
        // The callable value names its evaluator's input, so both publish the loan.
        for closure in self.readers {
            if let Some(local) = body.locals.get_mut(closure.index())
                && let IncanType::Function { params, .. } = &mut local.ty
                && let [input] = params.as_mut_slice()
            {
                input.input_access = incan_semantics_core::IncanInputAccess::InferredShared;
            }
        }
    }
}

/// The input of a callback that only reads the payload a Result method calls it with, when that payload can be lent to
/// it. The method calls it at most once and keeps nothing, so the payload stays in its carrier for the whole call.
fn lent_payload(
    params: &[bir::CallableParam],
    closure: &bir::ClosureBody,
    next: Option<&bir::Statement>,
    context: &ReadContext<'_>,
) -> Option<bir::LocalId> {
    let bir::StatementKind::Call { callee, .. } = &next?.kind else {
        return None;
    };
    let [input] = params else { return None };
    (carrier_reads::takes_callback(callee)
        && input.input_access == incan_semantics_core::IncanInputAccess::Inferred
        && !input.mutable
        && input.ty.lends_in_place()
        && capture_is_read_only(closure, input.local, context))
    .then_some(input.local)
}

/// Whether a closure that never leaves its frame can borrow this capture: its owner is lent to the frame, which then
/// only reads it, or the frame owns it, keeps it past the closure and only reads it. Returns the frame's temporaries
/// that then borrow the owner too.
fn captures_in_place(
    read: &bir::PlaceOperand,
    body: &bir::Body,
    closure: bir::LocalId,
    context: &ReadContext<'_>,
) -> Option<HashSet<bir::LocalId>> {
    let owner = read.place.local_id()?;
    let lent = body.locals.get(owner.index()).is_some_and(|local| {
        local.inferred_loan || matches!(local.origin, bir::LocalOrigin::Receiver { mutable: false })
    }) || body
        .params
        .iter()
        .any(|parameter| parameter.local == owner && parameter.input_access.is_shared());
    if lent {
        return Some(HashSet::new());
    }
    if read.fact != bir::OwnershipFact::Clone {
        return None;
    }
    let statements = &body.block.stmts;
    let readers = observing_temporaries(
        statements,
        context.locals,
        owner,
        context.signatures,
        context.field_types,
        context.candidates,
    );
    let owner = ReadContext {
        local: owner,
        ..*context
    };
    frame_only_reads(statements, &owner, closure, &readers).then_some(readers)
}

/// Keep a named function's declared by-value callable shape by lowering its forwarding closure as an adapter when
/// the selected body acquired inferred shared access. Direct function-item lowering is valid only when both input
/// contracts agree; the adapter owns its callable argument and lends it only for the internal call. When a named
/// item has defaults, native lowering also retains the declaration that supplies them.
pub(super) fn retain_function_item_adapter(
    statement: &mut bir::Statement,
    locals: &[bir::LocalDecl],
    signatures: &Signatures,
    candidates: &HashSet<Candidate>,
) {
    let bir::StatementKind::Assign {
        place,
        rvalue: bir::Rvalue::Closure { params, body, .. },
    } = &mut statement.kind
    else {
        return;
    };
    if !body.function_item {
        return;
    }
    let [
        bir::Statement {
            kind: bir::StatementKind::Call { callee, args, .. },
            ..
        },
    ] = body.stmts.as_slice()
    else {
        return;
    };
    let keeps_defaults = params
        .iter()
        .any(|parameter| !matches!(parameter.default, bir::CallableParamDefault::Required));
    let explicit_inputs = place
        .local_id()
        .and_then(|local| locals.get(local.index()))
        .is_some_and(|local| {
            let IncanType::Function { params: inputs, .. } = &local.ty else {
                return false;
            };
            inputs.iter().any(|slot| {
                matches!(
                    slot.input_access,
                    incan_semantics_core::IncanInputAccess::Shared
                        | incan_semantics_core::IncanInputAccess::InferredShared
                        | incan_semantics_core::IncanInputAccess::Owned
                )
            })
        });
    if keeps_defaults || explicit_inputs {
        // The value retains the destination's contract. Authenticate the item against the settled declaration,
        // so native lowering only makes a forwarding frame when their representations differ.
        for (index, parameter) in params.iter_mut().enumerate() {
            if call_parameter(callee, index, signatures, candidates)
                .is_some_and(|slot| slot.access(candidates) == incan_semantics_core::IncanInputAccess::InferredShared)
            {
                parameter.input_access = incan_semantics_core::IncanInputAccess::InferredShared;
            }
        }
        return;
    }
    let adapts_inferred_shared = args.iter().enumerate().any(|(index, _)| {
        call_parameter(callee, index, signatures, candidates).is_some_and(|parameter| {
            let settled_access = parameter.access(candidates);
            settled_access == incan_semantics_core::IncanInputAccess::InferredShared
                && params
                    .get(index)
                    .is_some_and(|adapter| adapter.input_access != settled_access)
        })
    });
    if adapts_inferred_shared {
        body.function_item = false;
        // The adapter takes the whole callable signature and forwards every input, so no input is left to a default.
        for parameter in params.iter_mut() {
            parameter.default = bir::CallableParamDefault::Required;
        }
    }
}
