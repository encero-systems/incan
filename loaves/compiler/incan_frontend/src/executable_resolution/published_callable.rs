//! Transfer the existing address of a selected compiled Loaf callable.

use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};

use incan_semantics_core::body_ir::{Body, StaticInitializer};
use incan_semantics_core::executable_representation::{CheckedBodyRole, ExecutableRepresentationError};
use serde::{Deserialize, Serialize};

use super::{CanonicalSymbolId, CheckedRangeError, ExecutableDeclaration, LoafIdentity, LoafIndex, LoafIndexError};
use super::{PackageArtifact, PublishedBodyRange, read_checked_range};

/// A refusal of a selected compiled Loaf callable at the archive or transport boundary.
#[derive(Debug, thiserror::Error)]
#[error("checked callable from Loaf `{key}` ({}){}: {reason}", .generation.digest, .path.as_ref().map(|p| format!(" at {}", p.display())).unwrap_or_default())]
pub struct PublishedCallableError {
    /// The catalog key used to select the provider.
    pub key: String,
    /// The exact provider generation the lease authorized.
    pub generation: Box<LoafIdentity>,
    /// The archive or segment path, if selection reached a physical file.
    pub path: Option<PathBuf>,
    /// The operation that refused the selected callable.
    #[source]
    pub reason: PublishedCallableRefusal,
}

impl From<PublishedCallableError> for String {
    /// Render a typed refusal at a caller's string diagnostic boundary.
    fn from(error: PublishedCallableError) -> Self {
        error.to_string()
    }
}

/// The distinct failure modes of published callable selection and decoding.
#[derive(Debug, thiserror::Error)]
pub enum PublishedCallableRefusal {
    /// The catalog could not admit the selected provider.
    #[error("Loaf selection failed: {0}")]
    Lookup(#[source] LoafIndexError),
    /// The catalog does not select the generation in the lease.
    #[error("another Loaf generation is selected")]
    Generation,
    /// The generation has no archive path in the catalog.
    #[error("the selected Loaf has no implementation archive path")]
    MissingArchivePath,
    /// The same generation was selected under two incompatible catalog keys.
    #[error("the checked Loaf generation has conflicting archive selections")]
    ConflictingArchive,
    /// The archive was never admitted for this callable.
    #[error("the checked callable has no admitted implementation archive")]
    UnadmittedArchive,
    /// A physical read failed after resolving an archive or segment.
    #[error("cannot read the implementation: {0}")]
    Read(#[source] std::io::Error),
    /// The transferred file is not the selected extent.
    #[error("the transferred implementation has a different extent")]
    Extent,
    /// The selected bytes failed checked-frame admission.
    #[error("cannot decode the implementation: {0}")]
    Decode(#[source] ExecutableRepresentationError),
    /// The decoded declaration is not a callable implementation.
    #[error("the published callable range has another declaration shape")]
    Shape,
    /// A decorated implementation omitted its computed storage.
    #[error("the published decorated callable has no computed storage")]
    MissingComputedStorage,
}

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
    pub fn transport_range(&self, loaves: &LoafIndex) -> Result<(PathBuf, PublishedBodyRange), PublishedCallableError> {
        let generation = loaves
            .package_identity(&self.key)
            .map_err(|why| self.failure(None, PublishedCallableRefusal::Lookup(why)))?;
        if generation != Some(&self.generation) {
            return Err(self.failure(None, PublishedCallableRefusal::Generation));
        }
        let path = loaves
            .checked_body_archive_path(&self.key)
            .ok_or_else(|| self.failure(None, PublishedCallableRefusal::MissingArchivePath))?;
        Ok((path, self.range))
    }

    /// Demand the same checked implementation from its digest-named raw extent inside the fixed exchange.
    pub fn read_transferred(
        &self,
        segments: &Path,
        member: &CanonicalSymbolId,
    ) -> Result<BTreeMap<CheckedBodyRole, Body>, PublishedCallableError> {
        let path = segments.join(format!("{}.seg", hex::encode(self.range.digest)));
        let failure = |why| self.failure(Some(&path), why);
        let mut file = File::open(&path).map_err(|why| failure(PublishedCallableRefusal::Read(why)))?;
        let meta = file
            .metadata()
            .map_err(|why| failure(PublishedCallableRefusal::Read(why)))?;
        if !meta.is_file() || meta.len() != self.range.length {
            return Err(failure(PublishedCallableRefusal::Extent));
        }
        let range = PublishedBodyRange {
            offset: 0,
            ..self.range
        };
        decode_implementation(member, range, &mut file, meta.len()).map_err(failure)
    }

    /// Attach the selected generation and optional physical path only when an operation refuses it.
    fn failure(&self, path: Option<&Path>, reason: PublishedCallableRefusal) -> PublishedCallableError {
        PublishedCallableError {
            key: self.key.clone(),
            generation: Box::new(self.generation.clone()),
            path: path.map(Path::to_path_buf),
            reason,
        }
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
    pub fn admit(&mut self, loaves: &LoafIndex, lease: &PublishedCallableLease) -> Result<(), PublishedCallableError> {
        if let Some(selected) = self.archives.get(&lease.generation) {
            return (selected.key == lease.key)
                .then_some(())
                .ok_or_else(|| lease.failure(Some(&selected.path), PublishedCallableRefusal::ConflictingArchive));
        }
        let (path, _) = lease.transport_range(loaves)?;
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
    ) -> Result<BTreeMap<CheckedBodyRole, Body>, PublishedCallableError> {
        let selection = self
            .archives
            .get_mut(&lease.generation)
            .filter(|selected| selected.key == lease.key)
            .ok_or_else(|| lease.failure(None, PublishedCallableRefusal::UnadmittedArchive))?;
        let result = selection
            .file()
            .map_err(PublishedCallableRefusal::Read)
            .and_then(|(file, length)| decode_implementation(member, lease.range, file, *length));
        result.map_err(|why| lease.failure(Some(&selection.path), why))
    }
}

/// Decode the one authorized implementation shape regardless of where its checked extent is held.
fn decode_implementation(
    member: &CanonicalSymbolId,
    range: PublishedBodyRange,
    file: &mut File,
    length: u64,
) -> Result<BTreeMap<CheckedBodyRole, Body>, PublishedCallableRefusal> {
    let selected = read_checked_range(file, length, member, range).map_err(|why| match why {
        CheckedRangeError::Read(reason) => PublishedCallableRefusal::Read(reason),
        CheckedRangeError::Decode(reason) => PublishedCallableRefusal::Decode(reason),
    })?;
    let (body, binding, storage) = match selected.declaration {
        ExecutableDeclaration::Body(body) | ExecutableDeclaration::NativeBody { body, .. } => (body, None, None),
        ExecutableDeclaration::GenericDecoratedBody { body, binding, .. }
        | ExecutableDeclaration::InvocationDecoratedBody { body, binding } => (body, Some(binding), None),
        ExecutableDeclaration::DecoratedBody { body, binding, storage } => (body, Some(binding), Some(storage)),
        _ => return Err(PublishedCallableRefusal::Shape),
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
            return Err(PublishedCallableRefusal::MissingComputedStorage);
        };
        frames.insert(CheckedBodyRole::StaticInitializer, *initializer);
    }
    for frame in frames.values_mut() {
        crate::body_ir::retain_published_frame(frame);
    }
    Ok(frames)
}
