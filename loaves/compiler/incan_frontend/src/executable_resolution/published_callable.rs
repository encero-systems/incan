//! Transfer the existing address of a selected compiled Loaf callable.

use std::collections::BTreeMap;
use std::fs::File;
use std::path::PathBuf;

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
    archives: BTreeMap<LoafIdentity, CallableArchive>,
}

/// One verified package selection whose file remains unopened until its first native demand.
#[derive(Debug)]
struct CallableArchive {
    key: String,
    path: PathBuf,
    open: Option<(File, u64)>,
}

impl CallableArchive {
    /// Lend the same open file for each checked member in this generation.
    fn file(&mut self) -> Result<&mut (File, u64), std::io::Error> {
        if self.open.is_none() {
            let file = File::open(&self.path)?;
            let length = file.metadata()?.len();
            self.open = Some((file, length));
        }
        self.open
            .as_mut()
            .ok_or_else(|| std::io::Error::other("checked callable archive did not open"))
    }
}

impl PublishedCallableFiles {
    /// Copy only a manifest-qualified archive address before the resolution catalog is released.
    pub fn admit(&mut self, loaves: &LoafIndex, lease: &PublishedCallableLease) -> Result<(), String> {
        if let Some(selected) = self.archives.get(&lease.generation) {
            return (selected.key == lease.key)
                .then_some(())
                .ok_or_else(|| "checked Loaf generation has conflicting archive selections".into());
        }
        if loaves.package_identity(&lease.key).map_err(|why| why.to_string())? != Some(&lease.generation) {
            return Err(format!("another Loaf generation is selected for {}", lease.key));
        }
        let path = loaves
            .checked_body_archive_path(&lease.key)
            .ok_or("checked callable's selected Loaf has no implementation archive path")?;
        self.archives.insert(
            lease.generation.clone(),
            CallableArchive {
                key: lease.key.clone(),
                path,
                open: None,
            },
        );
        Ok(())
    }

    /// Read one callable from its admitted archive and preserve its published type carriers.
    pub fn take(&mut self, member: &CanonicalSymbolId, lease: &PublishedCallableLease) -> Result<Body, String> {
        let selection = self
            .archives
            .get_mut(&lease.generation)
            .filter(|selected| selected.key == lease.key)
            .ok_or("checked callable has no admitted implementation archive")?;
        let (file, length) = selection.file().map_err(|why| why.to_string())?;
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
