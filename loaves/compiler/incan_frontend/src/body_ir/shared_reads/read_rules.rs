//! Shared read rules for checked statements. Fresh settlement can retain their call-dependent conditions.

use incan_lang::lang::types::collections::CollectionTypeId;

use super::call_proofs::{Checks, Conjunction, Proof};
use super::match_reads::{match_bindings_proof, pattern_is_read_only, pattern_selects_shared_carrier};
use super::owned_inputs::holds_reference;
use super::place_reads::{entry_read, independent_access, independent_value, projection_takes};
use super::{
    IncanType, ReadContext, argument_type, argument_uses, bir, borrowed, borrowed_temporary, carrier_reads,
    closure_reads, collection_argument_requires_owned, derived_reads, observed_argument, operand_type, place_uses,
    read_only_callee, scalar_projection, through_payload, uses, walk_neighbors, whole_type,
};

/// Prove all uses in this frame against the current callable signatures.
pub(super) fn readonly(statements: &[bir::Statement], context: &ReadContext<'_>) -> bool {
    readonly_proof(statements, context, Checks::current(context.candidates)).holds(context.candidates)
}

/// Prove the frame and its derived reads, retaining only the call conditions allowed to change.
pub(super) fn readonly_proof(statements: &[bir::Statement], context: &ReadContext<'_>, checks: Checks<'_>) -> Proof {
    derived_reads::derived_temporaries_proof(statements, context, checks).and(|| {
        let mut conditions = Conjunction::default();
        walk_neighbors(statements, &mut |statement, next| {
            if !conditions.refused() {
                conditions.add(
                    carrier_reads::method_call_proof(statements, statement, context, checks)
                        .unwrap_or_else(|| closure_reads::statement_proof(statement, next, context, checks)),
                );
            }
        });
        conditions.finish()
    })
}

/// Admit observations, shared calls and local reference bindings; consuming, exclusive and escaping operations keep
/// owned storage. Work unrelated to this parameter never weakens its proof.
pub(super) fn statement_proof(statement: &bir::Statement, context: &ReadContext<'_>, checks: Checks<'_>) -> Proof {
    use bir::StatementKind as S;
    let local = match &statement.kind {
        S::Assign { place, rvalue } => {
            if context.writes(place) {
                return (context.cursor
                    && place.root == bir::PlaceRoot::Local(context.local)
                    && place.projection.is_empty()
                    && matches!(rvalue, bir::Rvalue::Use(_)))
                .into();
            }
            if place_uses(place, context) {
                return false.into();
            }
            if let bir::Rvalue::Use(value) = rvalue {
                if projection_takes(value, context) {
                    return false.into();
                }
                if !uses(value, context) {
                    return true.into();
                }
                let source = operand_type(value, context.locals, context.field_types);
                let destination = whole_type(place, context.locals);
                return (independent_value(value, context)
                    || entry_read(value, context)
                    || source.as_ref().is_some_and(|source| {
                        destination == Some(&IncanType::Ref(Box::new(source.clone())))
                            || borrowed_temporary(value, place, source, context.locals)
                    }))
                .into();
            }
            return rvalue_proof(rvalue, context, checks);
        }
        S::Call {
            destination,
            callee,
            args,
            ..
        } => {
            if destination.as_ref().is_some_and(|place| context.reaches(place)) {
                return false.into();
            }
            return Proof::all((0..args.len()).map(|index| argument_proof(args, callee, index, context, checks)));
        }
        S::If { .. } => true,
        S::Loop { .. } | S::UnsafeRegion { .. } | S::Drop { .. } | S::Continue => true,
        S::Return { value } | S::Break { value } => value
            .as_ref()
            .is_none_or(|value| !projection_takes(value, context) && independent_value(value, context)),
        S::Expr { value } => {
            !projection_takes(value, context)
                && (!uses(value, context)
                    || !matches!(value, bir::Operand::Place(read) if read.fact == bir::OwnershipFact::Move))
        }
        S::IterNext {
            destination, iterator, ..
        } => !context.reaches(destination) && !uses(iterator, context),
        S::Assert { kind, .. } => match kind {
            bir::AssertionKind::Pattern { scrutinee, pattern } if uses(scrutinee, context) => {
                borrowed(scrutinee, context) && pattern_selects_shared_carrier(pattern) && pattern_is_read_only(pattern)
            }
            bir::AssertionKind::Raises { call, .. } => !uses(call, context),
            _ => true,
        },
        S::TryPropagate {
            destination, operand, ..
        } => !context.reaches(destination) && !uses(operand, context),
        S::Await { destination, awaited } => {
            destination.as_ref().is_none_or(|place| !context.reaches(place)) && !uses(awaited, context)
        }
        S::Race { destination, .. } => destination.as_ref().is_none_or(|place| !context.reaches(place)),
        S::Yield { value } => !uses(value, context),
        S::Unsupported { .. } => false,
    };
    local.into()
}

/// Builtin reads and copies are independent of call settlement. A forwarding argument needs the checked slot.
fn argument_proof(
    arguments: &[bir::ArgumentElement],
    callee: &bir::Callee,
    index: usize,
    context: &ReadContext<'_>,
    checks: Checks<'_>,
) -> Proof {
    let argument = &arguments[index];
    if !argument_uses(argument, context) {
        return true.into();
    }
    let Some(value) = argument.as_one() else {
        return false.into();
    };
    if projection_takes(value, context) {
        return false.into();
    }
    if !uses(value, context) {
        return true.into();
    }
    if collection_argument_requires_owned(callee, index) {
        return independent_value(value, context).into();
    }
    if scalar_projection(value, context)
        || independent_value(value, context)
        || ((read_only_callee(callee) || observed_argument(callee, index) || standard_comparison(callee))
            && !through_payload(value))
        || builtin_collection_read(callee, value, context)
        || lent_to_callable(callee, index, value, context)
    {
        return true.into();
    }
    checks.forwards(context.signatures, callee, index, |index| {
        argument_type(arguments, index, context.locals, context.field_types)
    })
}

/// A type parameter's `==`, `!=`, `<`, `<=`, `>` or `>=` calls its bound's standard comparison slot, a declaration with
/// no body to settle here. Like a builtin comparison, the slot observes both operands and returns a `bool`, so neither
/// operand's loan reaches its result; each instance calls its argument's own comparison with the same operands.
fn standard_comparison(callee: &bir::Callee) -> bool {
    let bir::Callee::Method(target) = callee else {
        return false;
    };
    target.canonical.as_ref().is_some_and(|identity| {
        ["__eq__", "__ne__", "__lt__", "__le__", "__gt__", "__ge__"]
            .into_iter()
            .any(|slot| super::super::source_comparison::is_standard_slot(identity, slot))
    })
}

/// A callable held in a local reads an argument whose input its type lends, written as `Borrowed` or settled, as a
/// named callable does ([`Checks::forwards`]). Only a result type that names a reference can hold that loan beyond the
/// call.
fn lent_to_callable(callee: &bir::Callee, index: usize, value: &bir::Operand, context: &ReadContext<'_>) -> bool {
    let bir::Callee::Function(bir::CallableTarget::Local(target)) = callee else {
        return false;
    };
    let Some(IncanType::Function { params, return_type }) =
        whole_type(&target.operand.place, context.locals).map(IncanType::callable_view_signature)
    else {
        return false;
    };
    let slot = target.binding.slot_arguments().and_then(|slots| slots.get(index));
    let Some(input) = slot.and_then(|slot| params.get(slot.slot)) else {
        return false;
    };
    let lent = match &input.ty {
        IncanType::Ref(lent) => lent.as_ref(),
        ty if input.input_access.is_shared() => ty,
        _ => return false,
    };
    !holds_reference(return_type)
        && operand_type(value, context.locals, context.field_types)
            .is_some_and(|ty| ty == *lent || matches!(&ty, IncanType::Ref(owner) if owner.as_ref() == lent))
}

/// A builtin function observes a list, set or dictionary argument, or works on a copy it takes at that call, so the
/// transfer of a collection input at its last use into a builtin is still a read of that input: it neither stores nor
/// returns the caller's collection.
fn builtin_collection_read(callee: &bir::Callee, value: &bir::Operand, context: &ReadContext<'_>) -> bool {
    matches!(callee, bir::Callee::Function(bir::CallableTarget::Named(target)) if target.builtin.is_some())
        && !through_payload(value)
        && operand_type(value, context.locals, context.field_types).is_some_and(|ty| {
            matches!(
                ty.collection(),
                Some((
                    CollectionTypeId::List | CollectionTypeId::Set | CollectionTypeId::Dict,
                    _
                ))
            )
        })
}

/// Admit observations and independent copies of selected parts. Aggregate and capture operations that take the
/// whole parameter still need its owned storage.
fn rvalue_proof(value: &bir::Rvalue, context: &ReadContext<'_>, checks: Checks<'_>) -> Proof {
    let local = match value {
        bir::Rvalue::Use(value) | bir::Rvalue::UnaryOp(_, value) => {
            !uses(value, context) || scalar_projection(value, context)
        }
        bir::Rvalue::IsInstance(payload) => {
            !uses(&payload.value, context) || scalar_projection(&payload.value, context)
        }
        bir::Rvalue::BinaryOp(operator, left, right) => {
            let comparison = matches!(
                operator,
                bir::BinOp::Eq
                    | bir::BinOp::Ne
                    | bir::BinOp::Lt
                    | bir::BinOp::Le
                    | bir::BinOp::Gt
                    | bir::BinOp::Ge
                    | bir::BinOp::Is
                    | bir::BinOp::IsNot
            );
            (!uses(left, context) || comparison || scalar_projection(left, context))
                && (!uses(right, context) || comparison || scalar_projection(right, context))
        }
        bir::Rvalue::Format(parts) => parts.iter().all(|part| match part {
            bir::FormatPart::Literal(_) => true,
            bir::FormatPart::Expr { .. } => true,
        }),
        bir::Rvalue::Match { scrutinee, arms } => {
            let local = !projection_takes(scrutinee, context)
                && (!uses(scrutinee, context)
                    || ((borrowed(scrutinee, context) || context.derived)
                        && arms.iter().any(|arm| pattern_selects_shared_carrier(&arm.pattern))
                        && arms.iter().all(|arm| pattern_is_read_only(&arm.pattern))))
                && arms.iter().all(|arm| {
                    arm.guard
                        .as_ref()
                        .is_none_or(|guard| !uses(guard, context) || scalar_projection(guard, context))
                        && (!uses(&arm.result, context) || scalar_projection(&arm.result, context))
                });
            // Payload ownership constrains the matched owner. The lexical walk still checks unrelated inputs.
            return Proof::from(local).and(|| {
                if uses(scrutinee, context) {
                    match_bindings_proof(arms, context, checks)
                } else {
                    true.into()
                }
            });
        }
        bir::Rvalue::Aggregate(..)
        | bir::Rvalue::Dict(_)
        | bir::Rvalue::ResultVariant(_)
        | bir::Rvalue::Closure { .. }
        | bir::Rvalue::Generator { .. } => {
            let mut independent = true;
            value.visit_operands(&mut |operand, usage| {
                independent &= independent_access(operand, usage, context);
            });
            independent
        }
        bir::Rvalue::ValueEnumVariant(_) | bir::Rvalue::FieldlessEnumVariant(_) => true,
    };
    local.into()
}
