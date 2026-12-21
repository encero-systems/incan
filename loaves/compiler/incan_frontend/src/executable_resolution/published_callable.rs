//! Name the implementation of a selected compiled Loaf callable by the generation and range that published it.

use std::collections::BTreeMap;

use super::{CanonicalSymbolId, LoafIdentity, PackageArtifact, PublishedBodyRange};

/// Exact addresses discovered while resolving the current checked dependency closure.
#[derive(Debug, Default)]
pub struct PublishedCallableRanges(BTreeMap<CanonicalSymbolId, PublishedCallableLease>);

impl PublishedCallableRanges {
    /// Remember the already authenticated detached implementation, using its original package generation.
    pub(super) fn record(&mut self, package: &PackageArtifact, member: &CanonicalSymbolId, range: PublishedBodyRange) {
        self.0.insert(
            member.clone(),
            PublishedCallableLease {
                generation: package.generation.clone(),
                implementation: range.digest,
            },
        );
    }

    /// Move the address from resolution to the native provider that owns this checked callable.
    pub fn take(&mut self, member: &CanonicalSymbolId) -> Option<PublishedCallableLease> {
        self.0.remove(member)
    }
}

/// A checked implementation bound to its immutable manifest generation.
#[derive(Debug)]
pub struct PublishedCallableLease {
    generation: LoafIdentity,
    implementation: [u8; 32],
}

impl PublishedCallableLease {
    /// Lend the selected manifest and exact checked implementation digests.
    pub fn identity(&self) -> (&str, [u8; 32]) {
        (&self.generation.digest, self.implementation)
    }
}
