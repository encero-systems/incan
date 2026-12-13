//! Transfer the existing address of a selected compiled Loaf callable.

use std::collections::BTreeMap;
use std::fs::File;
use std::path::PathBuf;

use incan_semantics_core::body_ir::{Body, StaticInitializer};
use incan_semantics_core::executable_representation::CheckedBodyRole;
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

    /// Lend the implementation range already selected from the exact published Loaf.
    pub fn transport_range(&self, loaves: &LoafIndex) -> Result<(PathBuf, PublishedBodyRange), String> {
        if loaves.package_identity(&self.key).map_err(|why| why.to_string())? != Some(&self.generation) {
            return Err(format!("another Loaf generation is selected for {}", self.key));
        }
        let path = loaves
            .checked_body_archive_path(&self.key)
            .ok_or("checked callable's selected Loaf has no implementation archive path")?;
        Ok((path, self.range))
    }

    /// Demand the same checked implementation from its digest-named raw extent inside the fixed exchange.
    pub fn read_transferred(
        &self,
        segments: &std::path::Path,
        member: &CanonicalSymbolId,
    ) -> Result<BTreeMap<CheckedBodyRole, Body>, String> {
        let mut file = File::open(segments.join(format!("{}.seg", hex::encode(self.range.digest))))
            .map_err(|why| why.to_string())?;
        let meta = file.metadata().map_err(|why| why.to_string())?;
        if !meta.is_file() || meta.len() != self.range.length {
            return Err("transferred implementation has a different extent".into());
        }
        let range = PublishedBodyRange {
            offset: 0,
            ..self.range
        };
        decode_implementation(member, range, &mut file, meta.len())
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
    pub fn take(
        &mut self,
        member: &CanonicalSymbolId,
        lease: &PublishedCallableLease,
    ) -> Result<BTreeMap<CheckedBodyRole, Body>, String> {
        let selection = self
            .archives
            .get_mut(&lease.generation)
            .filter(|selected| selected.key == lease.key)
            .ok_or("checked callable has no admitted implementation archive")?;
        let (file, length) = selection.file().map_err(|why| why.to_string())?;
        decode_implementation(member, lease.range, file, *length)
    }
}

/// Decode the one authorized implementation shape regardless of where its checked extent is held.
fn decode_implementation(
    member: &CanonicalSymbolId,
    range: PublishedBodyRange,
    file: &mut File,
    length: u64,
) -> Result<BTreeMap<CheckedBodyRole, Body>, String> {
    let selected = read_checked_range(file, length, member, range).map_err(|why| match why {
        CheckedRangeError::Read(reason) => reason.to_string(),
        CheckedRangeError::Decode(reason) => reason.to_string(),
    })?;
    let (body, binding, storage) = match selected.declaration {
        ExecutableDeclaration::Body(body) | ExecutableDeclaration::NativeBody { body, .. } => (body, None, None),
        ExecutableDeclaration::GenericDecoratedBody { body, binding, .. }
        | ExecutableDeclaration::InvocationDecoratedBody { body, binding } => (body, Some(binding), None),
        ExecutableDeclaration::DecoratedBody { body, binding, storage } => (body, Some(binding), Some(storage)),
        _ => return Err("published callable range has another declaration shape".into()),
    };
    let mut frames = BTreeMap::new();
    frames.insert(CheckedBodyRole::Callable, *body);
    if let Some(binding) = binding {
        frames.insert(CheckedBodyRole::OriginalCallable, binding.original_body);
        if let Some(initializer) = binding.initializer {
            frames.insert(CheckedBodyRole::DecoratorInitializer, *initializer);
        }
    }
    if let Some(storage) = storage {
        let StaticInitializer::Computed(initializer) = storage.initial else {
            return Err("published decorated callable has no computed storage".into());
        };
        frames.insert(CheckedBodyRole::StaticInitializer, *initializer);
    }
    for frame in frames.values_mut() {
        crate::body_ir::retain_published_frame(frame);
    }
    Ok(frames)
}
