//! Transfer the existing address of a selected compiled Loaf callable.

use std::collections::BTreeMap;
use std::fs::File;

use incan_semantics_core::body_ir::Body;
use serde::{Deserialize, Serialize};

use super::{CanonicalSymbolId, CheckedRangeError, ExecutableDeclaration, LoafIdentity, LoafIndex};
use super::{PackageArtifact, PublishedBodyRange, read_checked_range};

/// Exact addresses discovered while resolving the current checked dependency closure.
#[derive(Debug, Default)]
pub struct PublishedCallableRanges(BTreeMap<CanonicalSymbolId, PublishedCallableLease>);

impl PublishedCallableRanges {
    /// Remember the already authenticated detached implementation, using its original package generation.
    pub(super) fn record(&mut self, package: &PackageArtifact, member: &CanonicalSymbolId, range: PublishedBodyRange) {
        self.0.insert(
            member.clone(),
            PublishedCallableLease {
                key: package.key.clone(),
                generation: package.generation.clone(),
                range,
            },
        );
    }

    /// Move the address from resolution to the native provider that owns this checked callable.
    pub fn take(&mut self, member: &CanonicalSymbolId) -> Option<PublishedCallableLease> {
        self.0.remove(member)
    }
}

/// A checked implementation range bound to its exact catalog key and immutable manifest generation.
#[derive(Debug, Serialize, Deserialize)]
pub struct PublishedCallableLease {
    key: String,
    generation: LoafIdentity,
    range: PublishedBodyRange,
}

impl PublishedCallableLease {
    /// Lend the selected manifest and exact checked implementation digests without opening that implementation.
    pub fn identity(&self) -> (&str, [u8; 32]) {
        (&self.generation.digest, self.range.digest)
    }
}

/// Open selected implementation files only when a native owner needs a frame.
#[derive(Debug, Default)]
pub struct PublishedCallableFiles {
    archives: BTreeMap<LoafIdentity, (File, u64)>,
}

impl PublishedCallableFiles {
    /// Read one callable from the current catalog's exact generation and preserve its published type carriers.
    pub fn take(
        &mut self,
        loaves: &LoafIndex,
        member: &CanonicalSymbolId,
        lease: &PublishedCallableLease,
    ) -> Result<Body, String> {
        let (file, length) = match self.archives.entry(lease.generation.clone()) {
            std::collections::btree_map::Entry::Occupied(slot) => slot.into_mut(),
            std::collections::btree_map::Entry::Vacant(slot) => {
                if loaves.package_identity(&lease.key).map_err(|why| why.to_string())? != Some(&lease.generation) {
                    return Err(format!(
                        "checked callable has another selected Loaf generation: {}",
                        member.render_compact()
                    ));
                }
                let path = loaves
                    .checked_body_archive_path(&lease.key)
                    .ok_or("checked callable's selected Loaf has no implementation archive path")?;
                let file = File::open(path).map_err(|why| why.to_string())?;
                let length = file.metadata().map_err(|why| why.to_string())?.len();
                slot.insert((file, length))
            }
        };
        let selected = read_checked_range(file, *length, member, lease.range).map_err(|why| match why {
            CheckedRangeError::Read(reason) => reason.to_string(),
            CheckedRangeError::Decode(reason) => reason.to_string(),
        })?;
        let (ExecutableDeclaration::Body(mut body) | ExecutableDeclaration::NativeBody { mut body, .. }) =
            selected.declaration
        else {
            return Err("published callable range has another declaration shape".into());
        };
        crate::body_ir::retain_published_frame(&mut body);
        Ok(*body)
    }
}
