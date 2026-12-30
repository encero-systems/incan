//! The sources and environments of a generator expression's later `for` clauses.
//!
//! A step's environment holds what its calls read. A reusable call receives its own copy of each owned capture, so a
//! list capture that the step reads only as a later clause's source is lent instead: the step borrows the environment's
//! list for the call, and the clause's cursor reads it in place. The environment lives in the outer chain's step
//! callable for the whole chain, and the clause's chain lives inside that same outer chain, so the list outlives its
//! cursor; the environment never changes it. What a step owns for its own call, its per-call captures, its item and
//! the locals it assigned, moves into the later clause's chain and environment rather than being copied again, because
//! the step returns that chain at once.

use incan_mir_plan_native::{Operand, OperandKind, Place, PlanType, SourceSpan, place as plan_place};
use incan_semantics_core::body_ir::{Block, Operand as SourceOperand, OwnershipFact, StorageAccess};

use crate::frame::{Builder, forget_owned, place_type, read_place, temporary};
use crate::generator_expressions::{source_generator, step_capture_type};
use crate::generators::generator_shape;
use crate::lists::{is_owned_list, list_shape};
use crate::plan_indices::table_position;

/// Which of a step's captures it lends to each call: a list capture that the step's block reads only as later clauses'
/// sources. Every other capture keeps its carrier.
pub(crate) fn step_loans(block: &Block, captures: &[PlanType], bindings: &[i64]) -> Vec<bool> {
    let clauses = crate::generator_clauses::later_clauses(block);
    captures
        .iter()
        .zip(bindings)
        .map(|(carrier, &binding)| {
            let sources = clauses
                .iter()
                .filter(|(_, source, _)| names_whole(source, binding))
                .count();
            sources > 0 && is_owned_list(carrier) && reads(block, binding) == sources
        })
        .collect()
}

/// Lend the enclosing frame's list to a generator whose later clause iterates it, as the first source is lent
/// (generators.md: a generator over a list place reads it in place, no whole-list snapshot): the capture holds the lent
/// list carrier (`lent_lists`), and the checker retains the list's dependency for as long as the generator is used. A
/// capture the frame moves at its last use keeps its owned storage, and any other capture keeps its carrier. A step
/// that reads the list in another way as well keeps a shared reference to it. Nothing is copied.
pub(crate) fn outer_list_loan(
    builder: &mut Builder,
    block: &Block,
    capture: &SourceOperand,
    binding: i64,
    span: &SourceSpan,
) -> Result<Option<(Operand, PlanType)>, String> {
    let SourceOperand::Place(read) = capture else {
        return Ok(None);
    };
    if read.fact == OwnershipFact::Move
        || !crate::generator_clauses::later_clauses(block)
            .iter()
            .any(|(_, source, _)| names_whole(source, binding))
    {
        return Ok(None);
    }
    let root = crate::checked_values::scalar_place(builder, &read.place, span)?;
    let Some((leaf, depth)) = list_shape(&place_type(&builder.locals, &root)) else {
        return Ok(None);
    };
    let reference = crate::list_values::list_borrow(builder, root, false, span)?;
    // A step that also reads the list another way needs the list itself, so it keeps the reference.
    let sources = crate::generator_clauses::later_clauses(block)
        .iter()
        .filter(|(_, source, _)| names_whole(source, binding))
        .count();
    if reads(block, binding) != sources {
        return Ok(Some((reference, PlanType::ListRef(leaf, depth))));
    }
    let pointer = crate::lent_lists::lend_list(builder, reference, &leaf, depth, span)?;
    let carrier = crate::lent_lists::lent_list_type(&crate::lists::list_element(&leaf, depth));
    Ok(Some((pointer, carrier)))
}

/// The input types of a step's captures: a shared list reference for a capture the step lends (`step_loans`), the
/// carrier for every other.
pub(crate) fn step_inputs(captures: &[PlanType], loans: &[bool]) -> Vec<PlanType> {
    captures
        .iter()
        .zip(loans)
        .map(|(carrier, &lent)| match carrier {
            PlanType::List(leaf, depth) if lent => PlanType::ListRef(leaf.clone(), *depth),
            _ => carrier.clone(),
        })
        .collect()
}

/// Whether a step's capture binding lends a list: a shared reference to its own environment's list, or the lent list
/// carrier of the enclosing frame's list. The environment outlives the clause's chain, and the checker keeps the
/// frame's list in place while the generator is used, so the clause can read the list in place.
fn lent_capture(builder: &Builder, slot: i64, ty: &PlanType) -> bool {
    (matches!(ty, PlanType::ListRef(..)) || crate::lent_lists::lent_list_element(ty).is_some())
        && builder.step_bindings.contains(&(slot - 1 - builder.local_offset))
}

/// Read a later clause's source: a lent environment list through a borrowed cursor, a dictionary, a frozen collection
/// or a lent set through an owned snapshot, and a list, set, zip or generator the call owns by moving it into the
/// clause's cursor.
pub(crate) fn clause_source(builder: &mut Builder, slot: i64, span: &SourceSpan) -> Result<Operand, String> {
    if let Some(cursor) = crate::range_values::clause_source(builder, slot, span)? {
        return Ok(cursor);
    }
    let place = plan_place(slot, span);
    let ty = builder.locals[table_position(slot)].ty.clone();
    if lent_capture(builder, slot, &ty)
        && let Some(element) = crate::lent_lists::lent_list_element(&ty).cloned()
    {
        let (leaf, depth) = list_shape(&crate::lists::list_type_for_element(&element)?)
            .ok_or("invalid Body IR lent generator clause list")?;
        let output = temporary(builder, PlanType::Generator(leaf, depth - 1), span);
        crate::lent_lists::lent_list_generator(builder, read_place(place, false, span), &element, &output, span)?;
        builder.owned.push(output.local);
        return Ok(read_place(output, true, span));
    }
    if lent_capture(builder, slot, &ty) {
        let (leaf, depth) = list_shape(&ty).ok_or("invalid Body IR lent generator clause list")?;
        let output = temporary(builder, PlanType::Generator(leaf.clone(), depth - 1), span);
        let reference = read_place(place, false, span);
        crate::list_methods::borrowed_list_generator_call(builder, reference, &leaf, depth, &output, span)?;
        builder.owned.push(output.local);
        return Ok(read_place(output, true, span));
    }
    if let Some((leaf, depth)) = generator_shape(&ty)
        && ty != PlanType::Generator(leaf, depth)
    {
        return Err("unsupported Body IR generator expression later for clause over a borrowed generator".into());
    }
    if let Some(snapshot) = owned_snapshot(builder, &place, &ty, span)? {
        forget_owned(builder, snapshot.local);
        return source_generator(builder, read_place(snapshot, true, span), span);
    }
    if !matches!(
        ty,
        PlanType::Set(_) | PlanType::ZipIterator(..) | PlanType::Generator(..)
    ) && !is_owned_list(&ty)
    {
        return Err(format!(
            "unsupported Body IR generator expression later for clause source outside lists and generators: {ty:?}"
        ));
    }
    forget_owned(builder, slot);
    source_generator(builder, read_place(place, true, span), span)
}

/// The owned list or set a later clause iterates for a source the call cannot move into its cursor: a dictionary's
/// keys, a frozen collection's items, and a copy of a set it reads through a reference.
fn owned_snapshot(
    builder: &mut Builder,
    place: &Place,
    ty: &PlanType,
    span: &SourceSpan,
) -> Result<Option<Place>, String> {
    if matches!(crate::collections::collection_owned(ty), PlanType::Dict(..)) {
        return crate::collections::dictionary_keys(builder, place, span).map(Some);
    }
    if let PlanType::FrozenCollection(..) = ty {
        let frozen = read_place(place.clone(), false, span);
        return crate::list_iteration::frozen_list_snapshot(builder, frozen, span).map(Some);
    }
    if let PlanType::SetRef(_) = ty {
        let copied = crate::hashed_collections::cloned_collection(builder, place.clone(), span)?;
        let OperandKind::Move(copy) = copied.kind else {
            return Err("invalid Body IR copied set clause source".into());
        };
        return Ok(Some(copy));
    }
    Ok(None)
}

/// Move a value the call owns into a later clause's environment; a scalar or a loan is copied.
pub(crate) fn environment_operand(
    builder: &mut Builder,
    slot: i64,
    span: &SourceSpan,
) -> Result<(Operand, PlanType), String> {
    let ty = builder.locals[table_position(slot)].ty.clone();
    if !step_capture_type(&ty) {
        return Err("unsupported Body IR generator expression clause environment without an owned snapshot".into());
    }
    let owned = matches!(ty, PlanType::ZipIterator(..)) || crate::closures::owned_capture(&ty);
    if owned {
        forget_owned(builder, slot);
    }
    Ok((read_place(plan_place(slot, span), owned, span), ty))
}

/// Whether a clause source names this whole Body IR local.
fn names_whole(source: &SourceOperand, binding: i64) -> bool {
    matches!(source, SourceOperand::Place(read) if read.place.projection.is_empty()
        && read.place.local_id().is_some_and(|local| i64::from(local.0) == binding))
}

/// How many operands of the block, its nested blocks included, read this Body IR local; a write to it, or an access
/// the block cannot state, counts as no bound.
fn reads(block: &Block, binding: i64) -> usize {
    let names = |place: &incan_semantics_core::body_ir::Place| {
        place.local_id().is_some_and(|local| i64::from(local.0) == binding)
    };
    let mut count = 0_usize;
    let _: Result<(), std::convert::Infallible> =
        crate::frame_storage_inputs::visit_frame_statements(&block.stmts, &mut |statement| {
            statement.kind.visit_storage_accesses(|access| match access {
                StorageAccess::Operand(SourceOperand::Place(read), _) if names(&read.place) => {
                    count = count.saturating_add(1)
                }
                StorageAccess::Destination(place) if names(place) => count = usize::MAX,
                StorageAccess::Unsupported => count = usize::MAX,
                _ => {}
            });
            Ok(())
        });
    count
}
