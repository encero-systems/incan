//! Checked input dependencies of callable results.

use serde::{Deserialize, Serialize};

use super::{Body, ReturnedView};

/// The input retained by a returned callable's environment, when the declaring checker can prove it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallableResultDependency {
    /// The result retains this zero-based parameter slot.
    Retains(usize),
    /// The callable result does not retain any of the declaration's inputs.
    Independent,
    /// The checker could not establish the result's dependencies.
    #[default]
    Unknown,
}

impl CallableResultDependency {
    /// Whether there is no checked dependency to persist in an optional metadata field.
    pub fn is_unknown(&self) -> bool {
        *self == Self::Unknown
    }

    /// The parameter slot captured by the result, if established by the declaring check.
    pub fn retained_slot(self) -> Option<usize> {
        match self {
            Self::Retains(slot) => Some(slot),
            Self::Independent | Self::Unknown => None,
        }
    }
}

impl Body {
    /// Read the declaring checker's callable result fact without reopening the executable statements.
    pub fn callable_result_dependency(&self) -> CallableResultDependency {
        self.callable_representation
            .as_ref()
            .map_or(CallableResultDependency::Unknown, |representation| {
                representation.callable_result_dependency
            })
    }

    /// Read the declaration's explicit ownership result dependency.
    pub fn explicit_result_dependency(&self) -> Option<&ReturnedView> {
        self.returned_view.as_ref()
    }
}
