//! Lazy generators of pairs: pair adapters, builtin `zip` over iterators, and loop iterators reading them.

use std::collections::BTreeSet;

use incan_lang::lang::surface::iterator_methods::IteratorMethodId;
use incan_mir_plan_native::{ListLeaf, PlanType};
use incan_semantics_core::IncanType;
use incan_semantics_core::body_ir::{
    ArgumentElement, Body, BuiltinFnId, CallableTarget, Callee, MethodTarget, Operand, Place, Rvalue, StatementKind,
};

/// Lay out a pair iterator slot as the generator of those pairs; any other layout keeps its own refusal.
pub fn pair_generator_type(ty: PlanType) -> PlanType {
    match ty {
        PlanType::ZipIterator(left, right) => {
            PlanType::Generator(ListLeaf::Tuple(vec![left.into_value(), right.into_value()]), 0)
        }
        _ => ty,
    }
}

/// Close the storage of a checked pair-producing slot using the frame's recorded classification.
pub(crate) fn selected_pair_storage(ty: PlanType, native_slot: i64, pairs: &BTreeSet<i64>) -> PlanType {
    if pairs.contains(&native_slot) {
        pair_generator_type(ty)
    } else {
        ty
    }
}

/// Record a pair-producing call's destination or its checked alias in the same frame.
///
/// The checker types a pair adapter and `zip` over lists as `Iterator[tuple[A, B]]`. The latter keeps its
/// list-snapshot layout. A pair adapter or a `zip` over two iterators draws its elements lazily.
pub(crate) fn observe_pair_slot(body: &Body, kind: &StatementKind, pairs: &mut BTreeSet<i64>) {
    match kind {
        StatementKind::Call {
            destination,
            callee,
            args,
            ..
        } => {
            if produces_pairs(body, callee, args)
                && let Some(place) = destination
            {
                add_slot(place, pairs);
            }
        }
        StatementKind::Assign { place, rvalue } => {
            if reads_pair_slot(rvalue, pairs) {
                add_slot(place, pairs);
            }
        }
        _ => {}
    }
}

/// Recognize a pair adapter by its builtin identity, or builtin `zip` by its two iterator operands.
fn produces_pairs(body: &Body, callee: &Callee, arguments: &[ArgumentElement]) -> bool {
    match callee {
        Callee::Method(target) => is_pair_adapter(target),
        Callee::Function(CallableTarget::Named(target)) => {
            target.builtin == Some(BuiltinFnId::Zip) && zips_iterators(body, arguments)
        }
        _ => false,
    }
}

/// Match checker-selected `enumerate` and `zip` operations on generators and iterator values.
fn is_pair_adapter(target: &MethodTarget) -> bool {
    if let Some(method) = target.builtin_iterator() {
        return matches!(method, IteratorMethodId::Enumerate | IteratorMethodId::Zip);
    }
    matches!(
        target.builtin_generator(),
        Some(IteratorMethodId::Enumerate | IteratorMethodId::Zip)
    )
}

/// Require exactly two whole-local operands whose checked types are iterators or generators.
fn zips_iterators(body: &Body, arguments: &[ArgumentElement]) -> bool {
    if arguments.len() != 2 {
        return false;
    }
    arguments.iter().all(|argument| match argument.as_one() {
        Some(Operand::Place(read)) => iterator_local(body, &read.place),
        _ => false,
    })
}

/// Read a whole local's checked type; a projection or a global is not an iterator slot.
fn iterator_local(body: &Body, place: &Place) -> bool {
    if !place.projection.is_empty() {
        return false;
    }
    match place.local_id() {
        Some(local) => is_iterator_type(&body.locals[local.index()].ty),
        None => false,
    }
}

/// Recognize a checked `Iterator[T]` or `Generator[T]` type.
fn is_iterator_type(ty: &IncanType) -> bool {
    matches!(ty, IncanType::Generic { base, .. } if base == "Iterator" || base == "Generator")
}

/// Recognize a loop iterator initialized from a whole pair slot.
fn reads_pair_slot(value: &Rvalue, pairs: &BTreeSet<i64>) -> bool {
    match value {
        Rvalue::Use(Operand::Place(read)) => {
            if !read.place.projection.is_empty() {
                return false;
            }
            match read.place.local_id() {
                Some(local) => pairs.contains(&(i64::from(local.0) + 1)),
                None => false,
            }
        }
        _ => false,
    }
}

/// Record a whole local's frame slot once.
fn add_slot(place: &Place, pairs: &mut BTreeSet<i64>) {
    if !place.projection.is_empty() {
        return;
    }
    if let Some(local) = place.local_id() {
        let slot = i64::from(local.0) + 1;
        pairs.insert(slot);
    }
}
