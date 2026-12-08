//! Read and write questions about the selected storage in a lending proof.

use super::{ReadContext, bir};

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
