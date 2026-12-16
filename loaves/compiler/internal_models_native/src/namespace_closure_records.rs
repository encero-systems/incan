//! Checked source sites and capture storage for lifted callables.

use incan_semantics_core::body_ir::OwnershipFact;
use incan_semantics_core::{CanonicalSymbolId, IncanType};

use super::{FrameFieldRead, FrameFormatFacts};

/// A named function read whose checked destination can require an input forwarder.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CallableItemFacts {
    /// Checked declaration selected by the original named read.
    pub target: CanonicalSymbolId,
    /// The initializer's authenticated reference to the original decorated callable.
    pub original: bool,
    /// Ordered generic arguments already resolved by the checker.
    pub arguments: Vec<IncanType>,
    /// Checked slot whose contextual callable type selects the forwarder's inputs.
    pub destination: usize,
    /// Checked lexical statement containing the original named read.
    pub statement: usize,
    /// Regions enclosing that statement, from the callable root.
    pub branches: Vec<ClosureBranch>,
    /// Byte offset of the named read within its source.
    pub start: usize,
}

/// One checked outer statement and the region containing the closure site.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ClosureBranch {
    /// Position of the outer statement in its checked block.
    pub statement: usize,
    /// Region selected by that statement.
    pub region: ClosureRegion,
}

/// A checked path segment inside an enclosing statement.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub enum ClosureRegion {
    /// Then arm of a conditional.
    Then,
    /// Else arm of a conditional.
    Else,
    /// Body of a loop or an authorized unsafe region.
    Block,
    /// One match arm's guard or body, visited in that order.
    Match {
        /// Arm position in the original checked match.
        arm: usize,
        /// Whether the site is in the arm body and follows its guard.
        body: bool,
    },
}

/// The checked source supplying one capture's storage.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ClosureCaptureSource {
    /// Capture position in the evaluator's argument list.
    pub position: usize,
    /// Original slot being captured before the closure binds its own local.
    pub source: usize,
    /// Checked ownership of the captured operand.
    pub access: ClosureCaptureAccess,
    /// Whether the checked expression explicitly reads the root's referent.
    pub dereference: bool,
    /// Fields selected from the checked root in evaluation order.
    pub fields: Vec<FrameFieldRead>,
}

impl ClosureCaptureSource {
    /// Whether this capture is a selected loan of a referent or field.
    pub fn is_projected(&self) -> bool {
        self.dereference || !self.fields.is_empty()
    }
}

/// The checked ownership operations that can supply a capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ClosureCaptureAccess {
    /// Copy an immediate value or a shared reference.
    Copy,
    /// Take an owned value.
    Move,
    /// Acquire an independent copy of the value.
    Clone,
    /// Retain the checked shared loan.
    Shared,
    /// Retain the checked exclusive loan.
    Exclusive,
}

impl ClosureCaptureAccess {
    /// Keep a checked selection, leaving unproven ownership to the ordinary refusal.
    pub fn from_ownership(fact: OwnershipFact) -> Option<Self> {
        match fact {
            OwnershipFact::Copy => Some(Self::Copy),
            OwnershipFact::Move => Some(Self::Move),
            OwnershipFact::Clone => Some(Self::Clone),
            OwnershipFact::Borrow => Some(Self::Shared),
            OwnershipFact::MutBorrow => Some(Self::Exclusive),
            OwnershipFact::Unknown => None,
        }
    }

    /// The original request that selects native capture storage.
    pub fn ownership(self) -> OwnershipFact {
        match self {
            Self::Copy => OwnershipFact::Copy,
            Self::Move => OwnershipFact::Move,
            Self::Clone => OwnershipFact::Clone,
            Self::Shared => OwnershipFact::Borrow,
            Self::Exclusive => OwnershipFact::MutBorrow,
        }
    }
}

/// A checked closure's source site and storage roles, independent of the executable it shares with its owner.
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ClosureFrameFacts {
    /// Checked regions enclosing the site, in order from the callable root.
    pub branches: Vec<ClosureBranch>,
    /// Statement position within the final block.
    pub statement: usize,
    /// Byte offset of the checked source location.
    pub start: usize,
    /// Local that receives the closure value.
    pub destination: usize,
    /// Checked capture-binding locals in the same order as their supplied values.
    pub captures: Vec<usize>,
    /// Capture ordinals whose older records retain a checked owned-string loan.
    pub shared_text: Vec<usize>,
    /// Wider capture selections whose source and ownership determine the evaluator's physical storage.
    pub capture_sources: Vec<ClosureCaptureSource>,
    /// A supplied flag precedes the value of each partially bound parameter marked here.
    pub defaults: Vec<bool>,
    /// Whether the callback takes its captured values by ownership.
    pub consumes: bool,
    /// The environment is checked to be safe to send to another thread.
    pub send: bool,
    /// The environment is checked to be safe to share across threads.
    pub sync: bool,
    /// Operations whose exact native formatting helpers belong to the lifted evaluator.
    pub formats: Vec<FrameFormatFacts>,
}

impl ClosureFrameFacts {
    /// Order this site relative to other statements in the callable owner's root block.
    pub fn root_statement(&self) -> usize {
        self.branches.first().map_or(self.statement, |branch| branch.statement)
    }

    /// Compare complete checked positions in the lowering traversal's lexical and arm order.
    pub fn lexical_address(&self) -> impl Iterator<Item = (usize, Option<ClosureRegion>)> + '_ {
        closure_lexical_address(&self.branches, self.statement)
    }

    /// Whether the checked callback needs independently owned capture storage.
    pub fn requires_owned_environment(&self) -> bool {
        self.consumes || self.send || self.sync || self.defaults.contains(&true)
    }

    /// Whether the site names a nonconditional region or a wider typed capture source.
    pub fn uses_capture_sources(&self) -> bool {
        !self.capture_sources.is_empty()
            || self
                .branches
                .iter()
                .any(|branch| !matches!(branch.region, ClosureRegion::Then | ClosureRegion::Else))
    }
}

/// Compare a site by checked lexical position without allocating a path.
pub(super) fn closure_lexical_address(
    branches: &[ClosureBranch],
    statement: usize,
) -> impl Iterator<Item = (usize, Option<ClosureRegion>)> + '_ {
    branches
        .iter()
        .map(|branch| (branch.statement, Some(branch.region)))
        .chain(std::iter::once((statement, None)))
}
