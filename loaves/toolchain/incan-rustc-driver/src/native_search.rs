//! Retain rustc's immutable directory listings across fresh native compilation sessions.
//!
//! Only filenames are retained. Rustc still opens and verifies every selected crate's current metadata in each
//! session; modifying an existing archive never reuses decoded crate facts through this cache.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use internal_models_bindings::FileStatus;
use rustc_session::search_paths::{PathKind, SearchPath};

/// Bound resident directory listings even when one compiler serves many different dependency graphs.
const MAX_DIRECTORIES: usize = 4096;
static LISTINGS: Mutex<BTreeMap<PathBuf, Listing>> = Mutex::new(BTreeMap::new());

/// A directory's identity, including replacement and nanosecond status changes, rather than its path alone.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) struct FileGeneration {
    device: u64,
    inode: u64,
    /// The high half of a 128-bit Windows file id; 0 on every other host.
    inode_high: u64,
    mode: u32,
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

/// Encode a followed file generation for immutable native-store witnesses; content is never inferred from its name.
pub(crate) fn file_identity(path: &Path) -> Option<String> {
    let value = generation(path)?;
    Some(format!(
        "{}:{}:{}:{}:{}.{}:{}.{}",
        value.device,
        value.file_id(),
        value.size,
        value.mode,
        value.modified.0,
        value.modified.1,
        value.changed.0,
        value.changed.1
    ))
}

/// Rustc's sorted filename index under the exact directory generation that produced it.
struct Listing {
    generation: FileGeneration,
    search: SearchPath,
}

/// Preserve the original extern-parent and dependency-directory order while reusing unchanged filename indexes.
/// User-provided search flags remain separate and are appended afterward by the callback, just as on the CLI.
pub(crate) fn dependencies(externs: &[(String, PathBuf)], directories: &[PathBuf]) -> Vec<SearchPath> {
    dependency_directories(externs.iter().map(|(_, path)| path.as_path()), directories)
}

/// Index the exact extern parents and merged search index of a unit, in native compilation order.
pub(crate) fn dependency_directories<'path>(
    externs: impl IntoIterator<Item = &'path Path>,
    directories: &'path [PathBuf],
) -> Vec<SearchPath> {
    let mut seen = BTreeSet::new();
    let paths = externs
        .into_iter()
        .filter_map(Path::parent)
        .chain(directories.iter().map(PathBuf::as_path))
        .filter(|path| seen.insert(*path));
    let Ok(mut listings) = LISTINGS.lock() else {
        return paths
            .map(|path| SearchPath::new(PathKind::Dependency, path.to_owned()))
            .collect();
    };
    paths.map(|path| listing(&mut listings, path)).collect()
}

/// Admit one listing only while its followed directory generation matches; unstable and unreadable directories
/// use rustc's ordinary fresh scan. A changed archive with an unchanged name is still read afresh by rustc.
fn listing(listings: &mut BTreeMap<PathBuf, Listing>, path: &Path) -> SearchPath {
    let before = generation(path);
    if let (Some(current), Some(held)) = (&before, listings.get(path)) {
        if *current == held.generation {
            return held.search.clone();
        }
    }
    let search = SearchPath::new(PathKind::Dependency, path.to_owned());
    if let Some(before) = before {
        if generation(path).as_ref() == Some(&before) {
            if listings.len() >= MAX_DIRECTORIES {
                listings.clear();
            }
            listings.insert(
                path.to_owned(),
                Listing {
                    generation: before,
                    search: search.clone(),
                },
            );
        }
    }
    search
}

/// Follow symlinks so replacement or retargeting invalidates a retained observation.
fn generation(path: &Path) -> Option<FileGeneration> {
    FileGeneration::of_path(path)
}

impl FileGeneration {
    /// Identify a file or directory from one status observation, on every host. A followed observation has no link.
    pub(crate) fn observe(status: &FileStatus) -> Option<Self> {
        Some(Self {
            device: status.volume.cast_unsigned(),
            inode: status.file_id.cast_unsigned(),
            inode_high: status.file_id_high.cast_unsigned(),
            mode: u32::try_from(status.mode).ok()?,
            size: status.size.cast_unsigned(),
            modified: (status.modified_seconds, status.modified_nanos),
            changed: (status.changed_seconds, status.changed_nanos),
        })
    }

    /// Identify the object a path names, following links.
    pub(crate) fn of_path(path: &Path) -> Option<Self> {
        Self::observe(&FileStatus::of_path(path, true).ok()?)
    }

    /// The file id as the stamps spell it: the id alone, and `{id}+{high}` only where a Windows id has a high half.
    fn file_id(&self) -> String {
        if self.inode_high == 0 {
            return self.inode.to_string();
        }
        format!("{}+{}", self.inode, self.inode_high)
    }
}
