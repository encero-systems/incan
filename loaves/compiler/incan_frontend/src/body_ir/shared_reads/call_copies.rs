//! Materialize a call-scoped copy of a projection before an overlapping owner transfers.

use super::{
    Candidate, FieldTypes, HashMap, HashSet, Signatures, argument_type, bir, call_argument_slot, call_input,
    call_parameter, place_type,
};
use crate::typechecker::{CallInputOverlaps, OverlapRepair};
use incan_semantics_core::{HirSourceSpan, IncanInputAccess, IncanType};

/// One fresh owned value and its last-use point, both part of the call's existing execution scope.
pub(super) struct CallCopy {
    init: bir::Statement,
    /// Only a snapshot lent into the call continues to own the value afterward.
    drop_after_call: Option<bir::LocalId>,
}

/// Replace an argument's exact storage with its own call-scoped copy only when the selected call simultaneously
/// lends or keeps that argument while transferring or borrowing its owner exclusively. A retained result cannot
/// borrow the fresh temporary.
pub(super) fn prepare(
    statement: &mut bir::Statement,
    locals: &mut Vec<bir::LocalDecl>,
    signatures: &Signatures,
    field_types: &FieldTypes,
    candidates: &HashSet<Candidate>,
    inputs: &CallInputOverlaps,
) -> Vec<CallCopy> {
    let bir::StatementKind::Call { callee, args, .. } = &mut statement.kind else {
        return Vec::new();
    };
    let mut copies = Vec::new();
    for pair in &inputs.pairs {
        if pair.requires_refusal_check() {
            continue;
        }
        let index = |slot| {
            (0..args.len()).find(|&index| {
                call_argument_slot(callee, index)
                    .is_some_and(|(target, _, found)| target == &inputs.target && found == slot)
            })
        };
        let Some((projected, owner)) = index(pair.projected_slot).zip(index(pair.owner_slot)) else {
            continue;
        };
        if pair.repair == OverlapRepair::CopyOwner {
            if takes_argument(callee, owner, signatures, candidates)
                && let bir::ArgumentElement::One(bir::Operand::Place(read)) = &mut args[owner]
                && matches!(read.fact, bir::OwnershipFact::Move | bir::OwnershipFact::Clone)
            {
                read.fact = bir::OwnershipFact::Clone;
                read.last_use = false;
            }
            continue;
        }
        let Some(input) = call_input(callee, projected, signatures, candidates) else {
            continue;
        };
        let parameter = input.parameter;
        let shared = input.shared_owner(candidates, || argument_type(args, 0, locals, field_types));
        let lends = shared.is_some();
        if (lends && parameter.result_holds_loan)
            || (!lends && !takes_argument(callee, projected, signatures, candidates))
        {
            continue;
        }
        let (Some(bir::Operand::Place(view)), Some(bir::Operand::Place(taken))) =
            (args[projected].as_one(), args[owner].as_one())
        else {
            continue;
        };
        let exclusive = taken.fact == bir::OwnershipFact::MutBorrow;
        let moves = takes_argument(callee, owner, signatures, candidates)
            && (taken.fact == bir::OwnershipFact::Move || taken.fact == bir::OwnershipFact::Clone && taken.last_use);
        if !(exclusive || moves) || !field_types.places.overlaps(&view.place, &taken.place, locals) {
            continue;
        }
        let Some(ty) = projection_type(&view.place, locals, field_types) else {
            continue;
        };
        if shared.is_some_and(|referent| *referent != ty) {
            continue;
        }
        let Some(from) = view.place.local_id().and_then(|id| locals.get(id.index())) else {
            continue;
        };
        let Ok(next) = u32::try_from(locals.len()) else {
            continue;
        };
        let local = bir::LocalId(next);
        locals.push(bir::LocalDecl {
            id: local,
            name: None,
            identity: None,
            ty,
            inferred_loan: false,
            origin: bir::LocalOrigin::Temporary,
            scope: from.scope,
            span: pair.projected_span,
        });
        let place = bir::Place::from_local(local);
        let replaced = std::mem::replace(
            &mut args[projected],
            bir::ArgumentElement::One(bir::Operand::Place(bir::PlaceOperand {
                place: place.clone(),
                fact: if lends {
                    bir::OwnershipFact::Borrow
                } else {
                    bir::OwnershipFact::Move
                },
                last_use: !lends,
            })),
        );
        if let bir::ArgumentElement::One(bir::Operand::Place(mut copy)) = replaced {
            copy.fact = bir::OwnershipFact::Clone;
            copy.last_use = false;
            copies.push(CallCopy {
                init: bir::Statement {
                    kind: bir::StatementKind::Assign {
                        place,
                        rvalue: bir::Rvalue::Use(bir::Operand::Place(copy)),
                    },
                    span: pair.projected_span,
                },
                drop_after_call: lends.then_some(local),
            });
            if moves && let bir::ArgumentElement::One(bir::Operand::Place(taken)) = &mut args[owner] {
                taken.fact = bir::OwnershipFact::Move;
            }
        }
    }
    copies
}

/// Query the selected declaration's actual owning mode before replacing any existing place access.
pub(super) fn takes_argument(
    callee: &bir::Callee,
    argument: usize,
    signatures: &Signatures,
    candidates: &HashSet<Candidate>,
) -> bool {
    call_parameter(callee, argument, signatures, candidates).is_some_and(|parameter| {
        parameter.transfers
            && matches!(
                parameter.access(candidates),
                IncanInputAccess::Owned | IncanInputAccess::Inferred
            )
    })
}

/// Read a structural tuple field using the same closed layout that established its Body IR projection.
fn projection_type(place: &bir::Place, locals: &[bir::LocalDecl], fields: &FieldTypes) -> Option<IncanType> {
    let [
        bir::PlaceElem::Field {
            name, structural: true, ..
        },
    ] = place.projection.as_slice()
    else {
        return place_type(place, locals, fields);
    };
    let IncanType::Tuple(slots) = &locals.get(place.local_id()?.index())?.ty else {
        return None;
    };
    slots.get(name.parse::<usize>().ok()?).cloned()
}

/// Open each modified call's execution scope around its prepared copy, including in deferred call frames.
pub(super) fn insert(statements: &mut Vec<bir::Statement>, copies: &mut HashMap<HirSourceSpan, Vec<CallCopy>>) {
    let mut index = 0;
    while index < statements.len() && !copies.is_empty() {
        let span = statements[index].span;
        for (nested, _) in super::ended_loans::nested_lists(&mut statements[index].kind) {
            insert(nested, copies);
        }
        if matches!(statements[index].kind, bir::StatementKind::Call { .. })
            && let Some(prepared) = copies.remove(&span)
        {
            let mut drop_count = 0;
            for copy in prepared {
                statements.insert(index, copy.init);
                index += 1;
                if let Some(local) = copy.drop_after_call {
                    statements.insert(
                        index + 1 + drop_count,
                        bir::Statement {
                            kind: bir::StatementKind::Drop { local },
                            span,
                        },
                    );
                    drop_count += 1;
                }
            }
        }
        index += 1;
    }
}
