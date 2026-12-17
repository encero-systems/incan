//! Storage accesses of checked statements and values.

use super::{
    ArgumentElement, AssertionKind, DictEntry, FormatPart, Operand, OwnershipFact, Place, Rvalue, StatementKind,
};

/// What evaluating an operation does to the storage it reads.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum OperandAccess {
    /// Observe the existing value.
    Read,
    /// Read one projection into independent value storage.
    CopyPart,
    /// Transfer the value out of its initialized place.
    Move,
    /// Write or exclusively borrow the place.
    Write,
    /// Hand off a value across a storage or frame boundary.
    Escape,
}

/// Whether an operand stays in its current place or supplies a value at another storage boundary.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum OperandUse {
    /// Observe the operand where it lives.
    Observe,
    /// Initialize a value in this frame.
    Value,
    /// Supply returned, captured or aggregate storage.
    Escape,
}

impl Operand {
    /// Classify the selected access, using both the checked read fact and the operation that uses it.
    pub fn storage_access(&self, usage: OperandUse) -> OperandAccess {
        let Self::Place(read) = self else {
            return OperandAccess::Read;
        };
        match (read.fact, usage) {
            (OwnershipFact::MutBorrow, _) => OperandAccess::Write,
            (_, OperandUse::Observe) => OperandAccess::Read,
            (OwnershipFact::Move, _) => OperandAccess::Move,
            (OwnershipFact::Copy | OwnershipFact::Clone | OwnershipFact::Borrow, _)
                if !read.place.projection.is_empty() =>
            {
                OperandAccess::CopyPart
            }
            (OwnershipFact::Copy, _) => OperandAccess::Read,
            (_, OperandUse::Escape) => OperandAccess::Escape,
            (_, OperandUse::Value) => OperandAccess::Read,
        }
    }
}

/// One storage access performed directly by an operation. Branch and arm bodies have their own statements.
pub enum StorageAccess<'a> {
    /// A selected operand and its use of storage.
    Operand(&'a Operand, OperandAccess),
    /// A destination written by the operation.
    Destination(&'a Place),
    /// The operation cannot establish checked accesses.
    Unsupported,
}

impl StatementKind {
    /// Visit each statement's direct storage accesses. A branch, arm or loop body is visited by its frame walk.
    pub fn visit_storage_accesses<'a>(&'a self, mut visit: impl FnMut(StorageAccess<'a>)) {
        use OperandUse::{Escape, Observe, Value};
        let mut read =
            |operand: &'a Operand, usage| visit(StorageAccess::Operand(operand, operand.storage_access(usage)));
        match self {
            Self::Assign { place, rvalue } => {
                rvalue.visit_operands(&mut read);
                visit(StorageAccess::Destination(place));
            }
            Self::Call { destination, args, .. } => {
                read_arguments(args, Value, &mut read);
                if let Some(place) = destination {
                    visit(StorageAccess::Destination(place));
                }
            }
            Self::If { cond, .. } => read(cond, Observe),
            Self::Break { value } | Self::Return { value } => {
                if let Some(value) = value {
                    read(value, Escape);
                }
            }
            Self::Await { destination, awaited } => {
                read(awaited, Escape);
                if let Some(place) = destination {
                    visit(StorageAccess::Destination(place));
                }
            }
            Self::Race { destination, arms } => {
                for arm in arms {
                    read(&arm.awaitable, Escape);
                }
                if let Some(place) = destination {
                    visit(StorageAccess::Destination(place));
                }
            }
            Self::Yield { value } => read(value, Escape),
            Self::Expr { value } => read(value, Value),
            Self::Assert { kind, message, .. } => {
                match kind {
                    AssertionKind::Condition { cond } => read(cond, Observe),
                    AssertionKind::Pattern { scrutinee, .. } => read(scrutinee, Observe),
                    AssertionKind::Raises { call, .. } => read(call, Escape),
                }
                if let Some(value) = message {
                    read(value, Observe);
                }
            }
            Self::TryPropagate {
                destination, operand, ..
            } => {
                read(operand, Value);
                visit(StorageAccess::Destination(destination));
            }
            Self::IterNext {
                destination, iterator, ..
            } => {
                read(iterator, Value);
                visit(StorageAccess::Destination(destination));
            }
            Self::Drop { .. } | Self::Loop { .. } | Self::Continue | Self::UnsafeRegion { .. } => {}
            Self::Unsupported { .. } => visit(StorageAccess::Unsupported),
        }
    }
}

impl Rvalue {
    /// Visit the direct operands in their evaluation order. A match, closure and generator keep their nested execution
    /// separate.
    pub fn visit_operands<'a>(&'a self, read: &mut impl FnMut(&'a Operand, OperandUse)) {
        use OperandUse::{Escape, Observe, Value};
        match self {
            Self::Use(value) | Self::UnaryOp(_, value) => read(value, Value),
            Self::BinaryOp(_, left, right) => {
                read(left, Observe);
                read(right, Observe);
            }
            Self::IsInstance(test) => read(&test.value, Observe),
            Self::EraseTrait(erasure) => read(&erasure.value, Escape),
            Self::Aggregate(_, arguments) => read_arguments(arguments, Escape, read),
            Self::Dict(entries) => {
                for entry in entries {
                    match entry {
                        DictEntry::Pair(key, value) => {
                            read(key, Escape);
                            read(value, Escape);
                        }
                        DictEntry::Spread(spread) => read(&spread.source, Escape),
                    }
                }
            }
            Self::ResultVariant(variant) => read(&variant.payload, Escape),
            Self::Format(parts) => {
                for part in parts {
                    if let FormatPart::Expr { operand, .. } = part {
                        read(operand, Observe);
                    }
                }
            }
            Self::Closure { captured_operands, .. } => {
                for value in captured_operands {
                    read(value, Escape);
                }
            }
            Self::Generator {
                source,
                captured_operands,
                ..
            } => {
                read(source, Escape);
                for value in captured_operands {
                    read(value, Escape);
                }
            }
            Self::Match { scrutinee, .. } => read(scrutinee, Observe),
            Self::ValueEnumVariant(_) | Self::FieldlessEnumVariant(_) => {}
        }
    }
}

/// Visit the value supplying each argument slot, including a spread's selected source.
fn read_arguments<'a>(
    arguments: &'a [ArgumentElement],
    usage: OperandUse,
    read: &mut impl FnMut(&'a Operand, OperandUse),
) {
    for argument in arguments {
        let operand = match argument {
            ArgumentElement::One(operand) | ArgumentElement::Named { operand, .. } => operand,
            ArgumentElement::Spread(spread) => &spread.source,
        };
        read(operand, usage);
    }
}
