//! Validate explicit startup files and the locations the Linux loader actually searches.

#[cfg(any(test, target_os = "linux"))]
use std::collections::HashMap;
#[cfg(any(test, target_os = "linux"))]
use std::fs;
use std::io;
use std::path::Path;
#[cfg(any(test, target_os = "linux"))]
use std::path::PathBuf;
#[cfg(any(test, target_os = "linux"))]
use std::sync::Arc;

use super::{startup_locations, write_names::WriteNames};

/// Legacy Linux loader TLS and platform search subfolders for the supported x86 and AArch64 architectures.
#[cfg(any(test, target_os = "linux"))]
pub(super) const LEGACY_LOADER_FOLDERS: &[&str] = &[
    "tls", "x86_64", "haswell", "xeon_phi", "avx512_1", "i686", "i586", "sse2", "aarch64",
];

/// One physical search directory's immutable listing and its independent recursive traversal state.
#[cfg(any(test, target_os = "linux"))]
struct SearchDirectory {
    /// Paths shared with every search role until this launch check returns.
    entries: Arc<[PathBuf]>,
    /// Whether a legacy traversal has already queued this directory's descendants.
    legacy_checked: bool,
}

/// Check the canonical program first, then its recorded carrier files. These must exist; loader search entries use
/// the separate missing-path rule below. The caller shares writable-name evidence for the entire launch.
pub(super) fn check<'a>(files: impl IntoIterator<Item = &'a Path>, names: &mut WriteNames<'_>) -> io::Result<()> {
    for file in files {
        check_path(file, false, names)?;
    }
    Ok(())
}

/// Check named loader locations without adding read grants. A search directory contributes its direct files and
/// files in `glibc-hwcaps/*`, plus complete legacy loader subtrees, never other descendants. Each physical search
/// directory is listed at most once.
#[cfg(any(test, target_os = "linux"))]
pub(super) fn check_loader(
    locations: &[super::loader_environment::Location],
    names: &mut WriteNames<'_>,
) -> io::Result<()> {
    let mut directories = HashMap::new();
    for location in locations {
        if location.search {
            check_search(&location.path, names, &mut directories)?;
        } else {
            check_path(&location.path, false, names)?;
        }
    }
    Ok(())
}

/// Validate a directory's own path, its direct loadable entries, and its capability and legacy loader directories.
/// Empty loader entries resolve to the working directory but do not make every write grant below that directory an
/// overlap.
#[cfg(any(test, target_os = "linux"))]
fn check_search(
    directory: &Path,
    names: &mut WriteNames<'_>,
    directories: &mut HashMap<PathBuf, SearchDirectory>,
) -> io::Result<()> {
    check_path(directory, true, names)?;
    check_entries(directory, names, directories)?;
    for name in LEGACY_LOADER_FOLDERS {
        check_legacy(&directory.join(name), names, directories)?;
    }
    let capabilities = directory.join("glibc-hwcaps");
    check_path(&capabilities, true, names)?;
    let Some(entries) = search_entries(&capabilities, directories, false)? else {
        return Ok(());
    };
    for entry in entries.iter() {
        if entry.is_dir() || (entry.is_symlink() && !entry.exists()) {
            check_path(entry, true, names)?;
            check_entries(entry, names, directories)?;
        }
    }
    Ok(())
}

/// Judge every descendant of a legacy loader folder, including directories with no loadable file yet. Missing roots
/// use the same prospective-target check as capability directories. Physical-directory identities stop link cycles and
/// share expansion across search roots; immutable listings are also reused with non-recursive search roles.
#[cfg(any(test, target_os = "linux"))]
fn check_legacy(
    directory: &Path,
    names: &mut WriteNames<'_>,
    directories: &mut HashMap<PathBuf, SearchDirectory>,
) -> io::Result<()> {
    // The queue owns only directory paths, not copies of the shared directory listings.
    let mut pending = vec![directory.to_path_buf()];
    while let Some(directory) = pending.pop() {
        check_path(&directory, true, names)?;
        let Some(entries) = search_entries(&directory, directories, true)? else {
            continue;
        };
        for entry in entries.iter() {
            if entry.is_dir() {
                pending.push(entry.to_path_buf());
            } else {
                check_path(entry, true, names)?;
            }
        }
    }
    Ok(())
}

/// Check only files and missing symbolic-link targets in one physical search directory. Subdirectories are not
/// loadable entries; capability directories and legacy subtrees are selected separately by `check_search`.
#[cfg(any(test, target_os = "linux"))]
fn check_entries(
    directory: &Path,
    names: &mut WriteNames<'_>,
    directories: &mut HashMap<PathBuf, SearchDirectory>,
) -> io::Result<()> {
    if let Some(entries) = search_entries(directory, directories, false)? {
        for path in entries.iter() {
            if !path.is_dir() {
                check_path(path, true, names)?;
            }
        }
    }
    Ok(())
}

/// Retain one immutable listing per physical directory until the launch check returns. A directory can be both an
/// explicit search root and a capability-directory parent; sharing the listing preserves both roles without another
/// walk. Shared handles let a caller inspect a parent while another directory is added, without copying its entries.
/// A legacy traversal marks its expansion in this same physical-directory record, so cycles and aliases never
/// expand a tree twice or resolve a directory again just to identify it. Non-recursive roles still receive the listing.
/// Missing paths and non-directories are skipped as the loader skips them; other errors name the required change.
#[cfg(any(test, target_os = "linux"))]
fn search_entries(
    directory: &Path,
    directories: &mut HashMap<PathBuf, SearchDirectory>,
    legacy: bool,
) -> io::Result<Option<Arc<[PathBuf]>>> {
    let refused = |error: io::Error| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "cannot inspect loader search directory {}: {error}; unset the loader variable or name a checkable path",
                directory.display()
            ),
        )
    };
    let physical = match directory.canonicalize() {
        Ok(physical) => physical,
        Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => {
            return Ok(None);
        }
        Err(error) => return Err(refused(error)),
    };
    if let Some(cached) = directories.get_mut(&physical) {
        if legacy && cached.legacy_checked {
            return Ok(None);
        }
        cached.legacy_checked |= legacy;
        return Ok(Some(Arc::clone(&cached.entries)));
    }
    let entries = match fs::read_dir(&physical) {
        Ok(entries) => entries,
        Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => {
            return Ok(None);
        }
        Err(error) => return Err(refused(error)),
    };
    let entries: Arc<[PathBuf]> = entries
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<io::Result<_>>()
        .map_err(refused)?;
    directories.insert(
        physical,
        SearchDirectory {
            entries: Arc::clone(&entries),
            legacy_checked: legacy,
        },
    );
    Ok(Some(entries))
}

/// Refuse writable recorded components, resolved targets, and hard-link aliases. A dangling loader entry is judged
/// against its prospective target and every existing link on its path; absence alone is harmless.
fn check_path(file: &Path, allow_missing: bool, names: &mut WriteNames<'_>) -> io::Result<()> {
    let refused = |reason: String| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("the launch loads {} to start, and {reason}", file.display()),
        )
    };
    let places = startup_locations(file, allow_missing).map_err(refused)?;
    for place in &places {
        if let Some(writable) = names.grants.iter().find(|path| place.starts_with(path)) {
            return Err(refused(format!(
                "reaches it through {}, which its grant of host.fs.write for {} contains. Narrow the write grant so that it leaves {} out; use host.fs.write:path=... for a data directory outside that startup location",
                place.display(),
                writable.display(),
                place.display(),
            )));
        }
    }
    if let Some(resolved) = places.last()
        && let Some((writable, name)) = names.get(resolved)?
    {
        return Err(refused(format!(
            "{} is another name for that file, which its grant of host.fs.write for {} contains. Narrow the write grant so that it leaves {} out; use host.fs.write:path=... for a data directory outside that startup location",
            name.display(),
            writable.display(),
            name.display(),
        )));
    }
    Ok(())
}
