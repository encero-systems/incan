//! Match-specific provenance checks for the whole-body shared-read proof, and payload bindings lent to their arm.

use std::sync::Arc;

use super::call_proofs::{Checks, Proof};
use super::read_rules::readonly_proof;
use super::{
    Candidate, CollectionTypeId, FieldTypes, HashSet, IncanPrimitiveType, IncanType, ReadContext, Signatures, bir,
    borrowed, retain_shared_temporaries, scalar_projection, uses, walk, walk_mut,
};
use crate::body_ir::SemanticSourceTargetKind;
use crate::body_ir::match_::visit_pattern_bindings;
use incan_semantics_core::SymbolOrigin;

/// A match borrows its scrutinee only when every binding also copies or borrows its selected payload. Move, clone,
/// exclusive and unknown bindings can escape or change storage and therefore retain the owned frame.
pub(super) fn pattern_is_read_only(pattern: &bir::Pattern) -> bool {
    match pattern {
        bir::Pattern::Var(binding) => matches!(binding.fact, bir::OwnershipFact::Copy | bir::OwnershipFact::Borrow),
        bir::Pattern::Tuple(fields) | bir::Pattern::Or(fields) => fields.iter().all(pattern_is_read_only),
        bir::Pattern::Struct { fields, .. } | bir::Pattern::Nominal { fields, .. } => {
            fields.iter().all(|(_, field)| pattern_is_read_only(field))
        }
        bir::Pattern::Result { fields, .. }
        | bir::Pattern::Enum { fields, .. }
        | bir::Pattern::UnionMember { fields, .. } => fields.iter().all(pattern_is_read_only),
        bir::Pattern::Wildcard | bir::Pattern::Literal(_) | bir::Pattern::FieldlessEnumVariant(_) => true,
    }
}

/// Require a carrier pattern whose lowering already dereferences shared enum storage. Structural string, tuple and
/// model matches do not yet accept a shared scrutinee, even when their patterns bind nothing.
pub(super) fn pattern_selects_shared_carrier(pattern: &bir::Pattern) -> bool {
    match pattern {
        bir::Pattern::Result { .. }
        | bir::Pattern::Enum { .. }
        | bir::Pattern::UnionMember { .. }
        | bir::Pattern::FieldlessEnumVariant(_) => true,
        bir::Pattern::Or(alternatives) => alternatives.iter().all(pattern_selects_shared_carrier),
        _ => false,
    }
}

/// Follow every borrowed payload binding through its arm. A binding may be observed, but returning, storing,
/// mutating or capturing it would transfer storage reached through the shared scrutinee.
pub(super) fn match_bindings_proof(arms: &[bir::MatchArm], context: &ReadContext<'_>, checks: Checks<'_>) -> Proof {
    Proof::all(arms.iter().map(|arm| {
        let mut bindings = Vec::new();
        borrowed_pattern_bindings(&arm.pattern, &mut bindings);
        Proof::all(bindings.into_iter().map(|local| {
            arm_proof(
                arm,
                &ReadContext {
                    local,
                    cursor: false,
                    ..*context
                },
                checks,
            )
        }))
    }))
}

/// Whether one arm's guard, body and result only read `context.local`.
fn arm_only_reads(arm: &bir::MatchArm, context: &ReadContext<'_>) -> bool {
    arm_proof(arm, context, Checks::current(context.candidates)).holds(context.candidates)
}

/// The guard and body can forward a payload only through their checked shared input slots.
fn arm_proof(arm: &bir::MatchArm, context: &ReadContext<'_>, checks: Checks<'_>) -> Proof {
    Proof::from(
        arm.guard
            .as_ref()
            .is_none_or(|guard| !uses(guard, context) || borrowed(guard, context) || scalar_projection(guard, context))
            && (!uses(&arm.result, context) || scalar_projection(&arm.result, context)),
    )
    .and(|| readonly_proof(&arm.guard_stmts, context, checks))
    .and(|| readonly_proof(&arm.body_stmts, context, checks))
}

/// Collect the locals whose pattern facts borrow payloads from the scrutinee. Copy bindings own independent scalar
/// values and need no follow-up ownership proof.
pub(super) fn borrowed_pattern_bindings(pattern: &bir::Pattern, bindings: &mut Vec<bir::LocalId>) {
    visit_pattern_bindings(pattern, &mut |binding| {
        if binding.fact == bir::OwnershipFact::Borrow {
            bindings.push(binding.local);
        }
    });
}

/// Lend a whole enum or a supported payload when its arm only reads the binding and the scrutinee. Nested payloads use
/// the same proof. The binding becomes a reference after callable signatures have settled.
pub(super) fn retain_borrowed_payload_bindings(
    body: &mut bir::Body,
    signatures: &Signatures,
    field_types: &FieldTypes,
    candidates: &HashSet<Candidate>,
) {
    // A loan must not be held across a suspension, and a lowering-derived instance has already settled its loans.
    let lend_payloads = body.nominal_instantiation.is_empty()
        && body.trait_default_instantiation.is_none()
        && !body.is_async
        && !body.is_generator();
    let mut lent = Vec::new();
    let mut snapshots = HashSet::new();
    walk(&body.block.stmts, &mut |statement| {
        let bir::StatementKind::Assign {
            rvalue: bir::Rvalue::Match { scrutinee, arms },
            ..
        } = &statement.kind
        else {
            return;
        };
        let Some(root) = scrutinee_root(scrutinee) else {
            return;
        };
        let context = |local| ReadContext {
            locals: &body.locals,
            signatures,
            field_types,
            candidates,
            local,
            cursor: false,
            derived: false,
        };
        if guard_changes_element(scrutinee, arms, &context(root)) {
            snapshots.insert(statement.span);
        }
        if !lend_payloads {
            return;
        }
        for arm in arms {
            if !(matches!(arm.pattern, bir::Pattern::Var(_)) || pattern_selects_shared_carrier(&arm.pattern))
                || !arm_only_reads(arm, &context(root))
            {
                continue;
            }
            let bindings = lendable_arm_bindings(&arm.pattern, &body.locals, &body.named_type_identities);
            for local in bindings {
                if !lent.contains(&local)
                    && arm_only_reads(arm, &context(local))
                    && !arm_formats_reference(arm, local, &body.locals)
                {
                    lent.push(local);
                }
            }
        }
    });
    if lent.is_empty() && snapshots.is_empty() {
        return;
    }
    lend_locals(body, &lent, signatures, field_types, candidates);
    let lent_set = lent.into_iter().collect();
    walk_mut(&mut Arc::make_mut(&mut body.block).stmts, &mut |statement| {
        if let bir::StatementKind::Assign {
            rvalue: bir::Rvalue::Match { scrutinee, arms },
            ..
        } = &mut statement.kind
        {
            if snapshots.contains(&statement.span)
                && let bir::Operand::Place(read) = scrutinee
            {
                read.fact = bir::OwnershipFact::Clone;
            }
            for arm in arms {
                lend_payload_bindings(&mut arm.pattern, &lent_set);
            }
        }
    });
}

/// A guard that changes an indexed subject's storage must leave the evaluated element available to later arms.
/// Check the guard's operations against the same source paths that determine whether its bindings can borrow.
fn guard_changes_element(scrutinee: &bir::Operand, arms: &[bir::MatchArm], context: &ReadContext<'_>) -> bool {
    let bir::Operand::Place(read) = scrutinee else {
        return false;
    };
    if !read
        .place
        .projection
        .iter()
        .any(|step| matches!(step, bir::PlaceElem::Index(_)))
    {
        return false;
    }
    let overlaps = |place: &bir::Place| context.field_types.places.overlaps(&read.place, place, context.locals);
    let mut changes = false;
    for arm in arms {
        walk(&arm.guard_stmts, &mut |statement| {
            statement.kind.visit_storage_accesses(|access| match access {
                bir::StorageAccess::Operand(bir::Operand::Place(value), bir::OperandAccess::Write) => {
                    changes |= overlaps(&value.place);
                }
                bir::StorageAccess::Operand(bir::Operand::Place(value), bir::OperandAccess::Move) => {
                    changes |= overlaps(&value.place) && guard_transfers(&statement.kind, value, context);
                }
                bir::StorageAccess::Destination(place) => {
                    changes |=
                        !context.field_types.places.writes_alias_binding(place, context.locals) && overlaps(place);
                }
                _ => {}
            });
        });
    }
    changes
}

/// A provisional move into a shared argument slot observes its owner. Other checked moves take the storage.
fn guard_transfers(kind: &bir::StatementKind, moved: &bir::PlaceOperand, context: &ReadContext<'_>) -> bool {
    let bir::StatementKind::Call { callee, args, .. } = kind else {
        return true;
    };
    args.iter().enumerate().any(|(index, argument)| {
        matches!(argument.as_one(), Some(bir::Operand::Place(read)) if std::ptr::eq(read, moved))
            && !super::call_parameter(callee, index, context.signatures, context.candidates)
                .is_some_and(|parameter| parameter.access(context.candidates).is_shared())
    })
}

/// The local a scrutinee reads through checked storage projections. A slice constructs a separate value.
fn scrutinee_root(scrutinee: &bir::Operand) -> Option<bir::LocalId> {
    let bir::Operand::Place(read) = scrutinee else {
        return None;
    };
    read.place
        .projection
        .iter()
        .all(|step| {
            matches!(
                step,
                bir::PlaceElem::Field { .. } | bir::PlaceElem::Index(_) | bir::PlaceElem::Deref
            )
        })
        .then(|| read.place.local_id())
        .flatten()
}

/// Collect a whole enum binding or nested payload bindings that have a shared lowering form.
fn lendable_arm_bindings(
    pattern: &bir::Pattern,
    locals: &[bir::LocalDecl],
    identities: &bir::SharedIdentities,
) -> Vec<bir::LocalId> {
    let whole_subject = matches!(pattern, bir::Pattern::Var(_));
    let mut bindings = Vec::new();
    visit_pattern_bindings(pattern, &mut |binding| {
        if matches!(binding.fact, bir::OwnershipFact::Clone | bir::OwnershipFact::Borrow)
            && locals.get(binding.local.index()).is_some_and(|local| {
                if whole_subject {
                    matches!(&local.ty, IncanType::Named(name) if identities.get(name).is_some_and(|identity| {
                        identity.kind == SemanticSourceTargetKind::Enum
                            && matches!(identity.origin, SymbolOrigin::Module(_) | SymbolOrigin::Package { .. })
                    }))
                } else {
                    lendable_payload(&local.ty, identities)
                }
            })
        {
            bindings.push(binding.local);
        }
    });
    bindings
}

/// Text, a list, or a model or enum: a payload lowering lends in place. A native item keeps its checked payload
/// transfer.
fn lendable_payload(ty: &IncanType, identities: &bir::SharedIdentities) -> bool {
    lendable_value(ty, identities) || ty.collection_arguments(CollectionTypeId::List).is_some()
}

/// Text, or a model or enum of this project or a library, selected by its retained identity rather than its spelling:
/// a value lowering lends as a shared reference to it. A plain type parameter can be lent too, and each instance lends
/// it where its argument is such a value (RFC 164).
pub(super) fn lendable_value(ty: &IncanType, identities: &bir::SharedIdentities) -> bool {
    match ty {
        IncanType::Primitive(IncanPrimitiveType::Str) | IncanType::TypeVar(_) => true,
        IncanType::Named(name) => identities.get(name).is_some_and(|identity| {
            matches!(
                identity.kind,
                SemanticSourceTargetKind::Model | SemanticSourceTargetKind::Enum
            ) && matches!(identity.origin, SymbolOrigin::Module(_) | SymbolOrigin::Package { .. })
        }),
        _ => false,
    }
}

/// Rewrite each proved arm-local binding as a borrow of its checked payload.
pub(in crate::body_ir) fn lend_payload_bindings(pattern: &mut bir::Pattern, lent: &HashSet<bir::LocalId>) {
    match pattern {
        bir::Pattern::Var(binding) if lent.contains(&binding.local) => {
            binding.fact = bir::OwnershipFact::Borrow;
            binding.last_use = false;
        }
        bir::Pattern::Tuple(fields)
        | bir::Pattern::Or(fields)
        | bir::Pattern::Enum { fields, .. }
        | bir::Pattern::Result { fields, .. }
        | bir::Pattern::UnionMember { fields, .. } => {
            for field in fields {
                lend_payload_bindings(field, lent);
            }
        }
        bir::Pattern::Struct { fields, .. } | bir::Pattern::Nominal { fields, .. } => {
            for (_, field) in fields {
                lend_payload_bindings(field, lent);
            }
        }
        _ => {}
    }
}

/// Record each lent local's loan as inferred and give the local a reference to its type. A plain type parameter keeps
/// its type, because only an instance knows whether its argument is lent. A text local's compiler temporaries become
/// loans of it first, as a lent text parameter's do, while its type still names the owner they would otherwise copy.
pub(super) fn lend_locals(
    body: &mut bir::Body,
    lent: &[bir::LocalId],
    signatures: &Signatures,
    field_types: &FieldTypes,
    candidates: &HashSet<Candidate>,
) {
    for &local in lent {
        retain_shared_temporaries(body, local, signatures, field_types, candidates);
    }
    for local in body.locals.iter_mut().filter(|local| lent.contains(&local.id)) {
        local.inferred_loan = true;
        if !matches!(local.ty, IncanType::TypeVar(_)) {
            local.ty = IncanType::Ref(Box::new(local.ty.clone()));
        }
    }
}

/// Whether an arm's guard or body formats `local` other than as whole text displayed.
fn arm_formats_reference(arm: &bir::MatchArm, local: bir::LocalId, locals: &[bir::LocalDecl]) -> bool {
    formats_reference(&arm.guard_stmts, local, locals) || formats_reference(&arm.body_stmts, local, locals)
}

/// Whether an interpolation reads `local` other than as whole text displayed. Lowering formats a reference local by
/// another route than an owned one, and that route admits no other style or projection yet, so such a local keeps
/// its owned copy.
pub(super) fn formats_reference(statements: &[bir::Statement], local: bir::LocalId, locals: &[bir::LocalDecl]) -> bool {
    let text = locals
        .get(local.index())
        .is_some_and(|declaration| declaration.ty == IncanType::Primitive(IncanPrimitiveType::Str));
    let mut found = false;
    walk(statements, &mut |statement| {
        if let bir::StatementKind::Assign {
            rvalue: bir::Rvalue::Format(parts),
            ..
        } = &statement.kind
        {
            found |= parts.iter().any(|part| {
                matches!(part, bir::FormatPart::Expr { operand, style } if matches!(operand.as_ref(), bir::Operand::Place(read) if read.place.root == bir::PlaceRoot::Local(local))
                    && !(text && *style == bir::FormatStyle::Display
                        && matches!(operand.as_ref(), bir::Operand::Place(read) if read.place.projection.is_empty())))
            });
        }
    });
    found
}
