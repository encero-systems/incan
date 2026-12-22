//! Read and write questions about the selected storage in a lending proof.

use incan_lang::lang::types::collections::CollectionTypeId;

use super::{IncanType, ReadContext, bir, place_type};

/// Whether a call element reads this local. Named and spread elements stay distinct from a resolved fixed slot.
pub(super) fn argument_uses(argument: &bir::ArgumentElement, context: &ReadContext<'_>) -> bool {
    match argument {
        bir::ArgumentElement::One(operand) | bir::ArgumentElement::Named { operand, .. } => {
            uses(operand, context) || projection_uses(operand, context)
        }
        bir::ArgumentElement::Spread(spread) => {
            uses(&spread.source, context) || projection_uses(&spread.source, context)
        }
    }
}

/// Admit independent values and copies of a projection without requiring ownership of its source.
pub(super) fn independent_value(value: &bir::Operand, context: &ReadContext<'_>) -> bool {
    independent_access(value, bir::OperandUse::Escape, context)
}

/// A checked observation or an independent projection copy keeps the selected owner's storage initialized.
pub(super) fn independent_access(value: &bir::Operand, usage: bir::OperandUse, context: &ReadContext<'_>) -> bool {
    !uses(value, context) || value.storage_access(usage) == bir::OperandAccess::CopyPart
}

/// Test the already checked access of an operand reaching the subject's storage.
pub(super) fn borrowed(value: &bir::Operand, context: &ReadContext<'_>) -> bool {
    matches!(value, bir::Operand::Place(read)
        if read.fact == bir::OwnershipFact::Borrow && context.reaches(&read.place))
}

/// A checked Copy through a projection observes part of its owner.
pub(super) fn scalar_projection(value: &bir::Operand, context: &ReadContext<'_>) -> bool {
    matches!(value, bir::Operand::Place(read) if !read.place.projection.is_empty()
        && read.fact == bir::OwnershipFact::Copy && context.reaches(&read.place))
}

/// Test whether an operand overlaps the subject's checked storage.
pub(super) fn uses(value: &bir::Operand, context: &ReadContext<'_>) -> bool {
    matches!(value, bir::Operand::Place(read) if context.reaches(&read.place))
}

/// Count reads of the subject used to evaluate a storage path's indices or bounds.
pub(super) fn place_uses(place: &bir::Place, context: &ReadContext<'_>) -> bool {
    place.projection.iter().any(|projection| match projection {
        bir::PlaceElem::Index(index) => uses(index, context),
        bir::PlaceElem::Slice { start, end, step } => [start, end, step]
            .into_iter()
            .flatten()
            .any(|bound| uses(bound, context)),
        _ => false,
    })
}

/// An embedded read of an index or slice bound belongs to its own selected place.
pub(super) fn projection_uses(value: &bir::Operand, context: &ReadContext<'_>) -> bool {
    matches!(value, bir::Operand::Place(read) if place_uses(&read.place, context))
}

/// Whether evaluating this operand's storage path takes the subject. A dictionary lookup borrows its key, so an entry
/// read whose key is the subject or one of its fields only reads the subject.
pub(super) fn projection_takes(value: &bir::Operand, context: &ReadContext<'_>) -> bool {
    let bir::Operand::Place(read) = value else {
        return false;
    };
    let taken = |value: &bir::Operand| uses(value, context) || projection_uses(value, context);
    read.place
        .projection
        .iter()
        .enumerate()
        .any(|(depth, step)| match step {
            bir::PlaceElem::Index(index) => {
                taken(index)
                    && !(matches!(
                        indexed_collection(&read.place, depth, context),
                        Some(CollectionTypeId::Dict | CollectionTypeId::FrozenDict)
                    ) && matches!(index.as_ref(), bir::Operand::Place(key)
                            if key.place.projection.iter().all(|step| matches!(step, bir::PlaceElem::Field { .. }))))
            }
            bir::PlaceElem::Slice { start, end, step } => {
                [start, end, step].into_iter().flatten().any(|bound| taken(bound))
            }
            _ => false,
        })
}

/// Whether a place is its root or a part the root stores: a path of fields and of list, dictionary or tuple elements. A
/// slice and a narrowed payload make a value of their own.
pub(super) fn stored_part(place: &bir::Place, context: &ReadContext<'_>) -> bool {
    place.projection.iter().enumerate().all(|(depth, step)| match step {
        bir::PlaceElem::Field { .. } => true,
        bir::PlaceElem::Index(_) => match indexed_type(place, depth, context) {
            Some(IncanType::Tuple(_)) => true,
            ty => matches!(
                ty.and_then(|ty| ty.collection().map(|(id, _)| id)),
                Some(CollectionTypeId::List | CollectionTypeId::Dict)
            ),
        },
        _ => false,
    })
}

/// The collection whose stored element the index at `depth` of this path selects.
fn indexed_collection(place: &bir::Place, depth: usize, context: &ReadContext<'_>) -> Option<CollectionTypeId> {
    indexed_type(place, depth, context)?.collection().map(|(id, _)| id)
}

/// The type of the value that the index at `depth` of this path selects from, without its reference.
fn indexed_type(place: &bir::Place, depth: usize, context: &ReadContext<'_>) -> Option<IncanType> {
    let prefix = bir::Place {
        root: place.root.clone(),
        projection: place.projection[..depth].to_vec(),
    };
    let mut ty = place_type(&prefix, context.locals, context.field_types)?;
    while let IncanType::Ref(inner) | IncanType::RefMut(inner) = ty {
        ty = *inner;
    }
    Some(ty)
}

/// The read that binds the entry a loop over `values()` visits. Its local holds a loan or a copy of the entry, so the
/// dictionary keeps it.
pub(super) fn entry_read(value: &bir::Operand, context: &ReadContext<'_>) -> bool {
    borrowed(value, context)
        && matches!(value, bir::Operand::Place(read)
            if matches!(read.place.projection.last(), Some(bir::PlaceElem::Index(_))))
}

impl ReadContext<'_> {
    /// Check a use or write against the selected local's logical storage, including graph-retained aliases.
    pub(super) fn reaches(&self, place: &bir::Place) -> bool {
        self.field_types
            .places
            .overlaps(&bir::Place::from_local(self.local), place, self.locals)
    }

    /// Distinguish storing the reference itself from writing the place reached through it.
    pub(super) fn writes(&self, place: &bir::Place) -> bool {
        (place.root == bir::PlaceRoot::Local(self.local)
            || !self.field_types.places.writes_alias_binding(place, self.locals))
            && self.reaches(place)
    }
}
