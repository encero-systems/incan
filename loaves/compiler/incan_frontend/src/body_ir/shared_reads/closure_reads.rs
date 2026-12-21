//! Read-only captures lent to an immediately invoked, non-escaping callback slot. Stored and escaping closures
//! retain their value-capture contract; lexical adjacency excludes intervening mutation or argument evaluation.

use std::collections::HashSet;
use std::sync::Arc;

use super::call_proofs::{Checks, Proof};
use super::read_rules;
use super::{
    Candidate, FieldTypes, IncanType, ReadContext, Signatures, argument_type, bir, call_input, call_parameter,
    scalar_projection, uses, walk_mut, walk_neighbors,
};
use incan_lang::lang::surface::result_methods::ResultMethodId;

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
    let built_in = matches!(callee, bir::Callee::Method(target) if matches!(
        target.builtin_result(),
        Some(
            ResultMethodId::Map
                | ResultMethodId::MapErr
                | ResultMethodId::AndThen
                | ResultMethodId::OrElse
                | ResultMethodId::Inspect
                | ResultMethodId::InspectErr
        )
    ) && args.len() == 2 && index == 1);
    if built_in {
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

/// An immediate capture can be lent under its callback contract. If that contract stops matching, the ordinary
/// capture rule determines whether the statement can still read this owner.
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

/// Publish capture loans only after callable signatures settle. The callee cannot retain the callback past the call,
/// and each loan's deferred body has independently proved that it neither changes nor transfers the captured owner.
pub(super) fn retain(
    body: &mut bir::Body,
    signatures: &Signatures,
    field_types: &FieldTypes,
    candidates: &HashSet<Candidate>,
) {
    // ---- Prove capture loans against final callable signatures ----
    let mut loans = HashSet::new();
    walk_neighbors(&body.block.stmts, &mut |statement, next| {
        let bir::StatementKind::Assign {
            place,
            rvalue:
                bir::Rvalue::Closure {
                    captured_operands,
                    body: closure,
                    ..
                },
        } = &statement.kind
        else {
            return;
        };
        let context = ReadContext {
            locals: &body.locals,
            signatures,
            field_types,
            candidates,
            local: bir::LocalId(0),
            cursor: false,
            derived: false,
        };
        if !immediate_callback(place, next, &context) || captured_operands.len() != closure.capture_locals.len() {
            return;
        }
        let Some(destination) = place.local_id() else { return };
        for (index, (operand, local)) in captured_operands.iter().zip(&closure.capture_locals).enumerate() {
            let bir::Operand::Place(read) = operand else { continue };
            if !matches!(read.fact, bir::OwnershipFact::Clone | bir::OwnershipFact::Move) {
                continue;
            }
            let context = ReadContext {
                locals: &body.locals,
                signatures,
                field_types,
                candidates,
                local: *local,
                cursor: false,
                derived: false,
            };
            if independent_capture(operand, place, next, &context) && capture_is_read_only(closure, *local, &context) {
                loans.insert((destination, index));
            }
        }
    });

    // ---- Publish only the individually proved capture facts ----
    walk_mut(&mut Arc::make_mut(&mut body.block).stmts, &mut |statement| {
        if let bir::StatementKind::Assign {
            place,
            rvalue:
                bir::Rvalue::Closure {
                    captured_operands,
                    body: closure,
                    ..
                },
        } = &mut statement.kind
            && let Some(destination) = place.local_id()
        {
            // An environment holding a loan never promises an auto trait, so the checked storage has nothing to add.
            if loans.iter().any(|(lent, _)| *lent == destination) {
                closure.native_storage = None;
            }
            for (index, operand) in captured_operands.iter_mut().enumerate() {
                if loans.contains(&(destination, index))
                    && let bir::Operand::Place(read) = operand
                {
                    read.fact = bir::OwnershipFact::Borrow;
                    read.last_use = false;
                }
            }
        }
    });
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
