//! Validate startup files and loader folders through one per-launch overlap policy.

#[cfg(any(test, target_os = "linux", target_os = "macos"))]
use std::collections::HashMap;
#[cfg(any(test, target_os = "linux", target_os = "macos"))]
use std::fs;
use std::io;
use std::path::Path;
#[cfg(any(test, target_os = "linux", target_os = "macos"))]
use std::path::PathBuf;
#[cfg(any(test, target_os = "linux", target_os = "macos"))]
use std::sync::Arc;

use super::{startup_locations, write_names::WriteNames};

/// Legacy Linux loader TLS and platform search subfolders for the supported x86 and AArch64 architectures.
#[cfg(any(test, target_os = "linux", target_os = "macos"))]
pub(super) const LEGACY_LOADER_FOLDERS: &[&str] = &[
    "tls", "x86_64", "haswell", "xeon_phi", "avx512_1", "i686", "i586", "sse2", "aarch64",
];

/// One physical search directory's immutable listing and its independent recursive traversal state.
#[cfg(any(test, target_os = "linux", target_os = "macos"))]
struct SearchDirectory {
    /// Paths shared with every search role until this launch check returns.
    entries: Arc<[PathBuf]>,
    /// Whether a legacy traversal has already queued this directory's descendants.
    legacy_checked: bool,
    /// Whether direct startup entries have already been walked under any alias.
    direct_checked: bool,
}

/// Independent consumers of a physical directory's one immutable listing.
#[cfg(any(test, target_os = "linux", target_os = "macos"))]
enum SearchRole {
    /// Inspect capability child directories without consuming their direct-file role.
    Listing,
    /// Walk direct startup entries once.
    Direct,
    /// Walk the whole legacy subtree once.
    Legacy,
}

#[cfg(any(test, target_os = "linux", target_os = "macos"))]
impl SearchDirectory {
    /// Share the listing only when this role still needs its walk; independent roles retain their own coverage.
    fn take_role(&mut self, role: SearchRole) -> Option<Arc<[PathBuf]>> {
        let checked = match role {
            SearchRole::Listing => return Some(Arc::clone(&self.entries)),
            SearchRole::Direct => &mut self.direct_checked,
            SearchRole::Legacy => &mut self.legacy_checked,
        };
        if *checked {
            return None;
        }
        *checked = true;
        Some(Arc::clone(&self.entries))
    }
}

/// A listing failure retains its cause until the caller selects the recorded or environment remedy once.
#[cfg(any(test, target_os = "linux", target_os = "macos"))]
#[derive(Debug)]
struct SearchFailure {
    directory: PathBuf,
    error: io::Error,
}

#[cfg(any(test, target_os = "linux", target_os = "macos"))]
impl std::fmt::Display for SearchFailure {
    /// Name the folder and I/O failure without guessing the caller's remedy.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "cannot inspect loader search directory {}: {}",
            self.directory.display(),
            self.error
        )
    }
}

#[cfg(any(test, target_os = "linux", target_os = "macos"))]
impl std::error::Error for SearchFailure {}

/// A startup path that could not be inspected, distinguished from a verified write overlap until its caller
/// selects a remedy. The same display is used for program files and loader locations on every host.
#[derive(Debug)]
struct PathInspectionFailure {
    file: std::path::PathBuf,
    reason: String,
}

impl std::fmt::Display for PathInspectionFailure {
    /// Retain the startup file and failed path component without selecting a grant remedy.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "the launch loads {} to start, and {}",
            self.file.display(),
            self.reason
        )
    }
}

impl std::error::Error for PathInspectionFailure {}

/// Check the opened program path first, then its recorded carrier files. These must exist; loader search entries use
/// the separate missing-path rule below. The caller shares writable-name evidence for the entire launch.
pub(super) fn check<'a>(files: impl IntoIterator<Item = &'a Path>, names: &mut WriteNames<'_>) -> io::Result<()> {
    for file in files {
        check_path(file, false, names)?;
    }
    Ok(())
}

/// Inspect each physical startup file once, including explicit loader files; expand every recorded alias separately.
/// Program and witness paths have already passed `check`; explicit loader-file paths pass it here before metadata.
/// The program's interpreter travels to Linux admission so admission does not reopen the file.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn check_recorded<'a>(
    program: &Path,
    selected_program: &Path,
    files: impl IntoIterator<Item = &'a Path>,
    mut locations: Vec<super::loader_environment::Location>,
    names: &mut WriteNames<'_>,
    command: &std::process::Command,
) -> io::Result<Option<String>> {
    #[cfg(target_os = "linux")]
    let mut interpreter = None;
    #[cfg(target_os = "macos")]
    let interpreter = None;
    let mut inspected = HashMap::new();
    let mut recorded = Vec::new();
    let mut directory = None;
    let mut working_directory = || {
        if directory.is_none() {
            directory = Some(super::loader_environment::command_directory(command)?);
        }
        directory
            .as_ref()
            .cloned()
            .ok_or_else(|| io::ErrorKind::NotFound.into())
    };
    let mut inspect = |file: &Path, needs_path_check: bool| -> io::Result<()> {
        if needs_path_check {
            check_path(file, false, names)?;
        }
        let physical = file.canonicalize()?;
        let entries = (|| -> io::Result<_> {
            let entry = match inspected.entry(physical) {
                std::collections::hash_map::Entry::Occupied(entry) => entry,
                std::collections::hash_map::Entry::Vacant(entry) => {
                    #[cfg(target_os = "linux")]
                    let folders = {
                        let metadata = super::super::elf_loader::read(entry.key())?;
                        if entry.key() == program {
                            let metadata = metadata.ok_or_else(|| io::Error::new(
                                io::ErrorKind::Unsupported, "expected native 64-bit little-endian ELF"
                            ))?;
                            interpreter = metadata.interpreter;
                            metadata.folders
                        } else {
                            metadata.map(|metadata| metadata.folders).unwrap_or_default()
                        }
                    };
                    #[cfg(target_os = "macos")]
                    let folders = super::super::macho_loader::read(entry.key())?;
                    entry.insert_entry(folders)
                }
            };
            super::recorded_folders::locations(
                entry.get(),
                [file, entry.key()],
                [selected_program, program],
                &mut working_directory,
                cfg!(target_os = "linux"),
            )
        })()
        .map_err(|error| {
            if error.get_ref().is_some_and(|cause| cause.is::<super::recorded_folders::WorkingDirectoryFailure>()) {
                error
            } else {
                io::Error::new(error.kind(), format!(
                    "cannot check recorded loader folders in {}: {error}; rebuild the file with valid explicit library folders",
                    file.display(),
                ))
            }
        })?;
        recorded.extend(entries);
        Ok(())
    };
    for file in files {
        inspect(file, false)?;
    }
    for location in &locations {
        if !location.search && !location.directory_only {
            inspect(&location.path, true)?;
        }
    }
    locations.retain(|location| location.search || location.directory_only);
    locations.extend(recorded);
    check_loader(&locations, names)?;
    Ok(interpreter)
}

/// Check named loader locations without adding read grants. A Linux search directory contributes its direct files and
/// files in `glibc-hwcaps/*`, plus complete legacy loader subtrees, never other descendants. Each physical search
/// directory is listed at most once. macOS recorded folders stream direct entries and judge framework roots and their
/// conventional binary paths without listing framework contents.
#[cfg(any(test, target_os = "linux", target_os = "macos"))]
pub(super) fn check_loader(
    locations: &[super::loader_environment::Location],
    names: &mut WriteNames<'_>,
) -> io::Result<()> {
    let mut directories = HashMap::new();
    let mut recorded_directories = std::collections::HashSet::new();
    for location in locations {
        let checked = if location.search {
            check_search(&location.path, names, &mut directories)
        } else if location.directory_only {
            check_path(&location.path, true, names)
                .and_then(|()| check_recorded_directory(&location.path, names, &mut recorded_directories))
        } else {
            check_path(&location.path, false, names)
        };
        checked.map_err(|error| {
            let Some(recorded) = &location.recorded else {
                return if error
                    .get_ref()
                    .is_some_and(|cause| cause.is::<SearchFailure>() || cause.is::<PathInspectionFailure>())
                {
                    io::Error::new(
                        error.kind(),
                        format!("{error}; name a checkable startup path or unset the loader variable that names it"),
                    )
                } else {
                    error
                };
            };
            let remedy = if error
                .get_ref()
                .is_some_and(|cause| cause.is::<SearchFailure>() || cause.is::<PathInspectionFailure>())
            {
                "; make the folder readable to this user or record another folder"
            } else {
                ""
            };
            io::Error::new(
                error.kind(),
                format!(
                    "recorded loader folder in {}: entry {:?} expands to {}; {error}{remedy}",
                    recorded.file.display(),
                    recorded.entry,
                    location.path.display()
                ),
            )
        })?;
    }
    Ok(())
}

/// Validate a directory's own path, its direct loadable entries, and its capability and legacy loader directories.
/// Empty environment entries resolve to the working directory but do not make every write grant below that directory an
/// overlap.
#[cfg(any(test, target_os = "linux", target_os = "macos"))]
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
    let Some(entries) = search_entries(&capabilities, directories, SearchRole::Listing)? else {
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

/// Judge every descendant of a legacy loader folder, including directories with no file yet. Missing
/// roots use the same prospective-target check as capability directories. Physical-directory identities stop link
/// cycles and share expansion across search roots; immutable listings are also reused with non-recursive search roles.
#[cfg(any(test, target_os = "linux", target_os = "macos"))]
fn check_legacy(
    directory: &Path,
    names: &mut WriteNames<'_>,
    directories: &mut HashMap<PathBuf, SearchDirectory>,
) -> io::Result<()> {
    // The queue owns only directory paths, not copies of the shared directory listings.
    let mut pending = vec![directory.to_path_buf()];
    while let Some(directory) = pending.pop() {
        check_path(&directory, true, names)?;
        let Some(entries) = search_entries(&directory, directories, SearchRole::Legacy)? else {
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

/// Check only files and missing symbolic-link targets in one physical Linux search directory. Capability directories
/// and legacy subtrees are selected separately by `check_search`.
#[cfg(any(test, target_os = "linux", target_os = "macos"))]
fn check_entries(
    directory: &Path,
    names: &mut WriteNames<'_>,
    directories: &mut HashMap<PathBuf, SearchDirectory>,
) -> io::Result<()> {
    if let Some(entries) = search_entries(directory, directories, SearchRole::Direct)? {
        for path in entries.iter() {
            if !path.is_dir() {
                check_path(path, true, names)?;
            }
        }
    }
    Ok(())
}

/// Stream a macOS recorded folder once per physical path. When grants are disjoint, only links and multiply named
/// writable files need further judgment. One lstat supplies each direct entry's type and hard-link identity; no
/// listing survives this call. Frameworks contribute their root and conventional binary, never a subtree walk.
#[cfg(any(test, target_os = "linux", target_os = "macos"))]
fn check_recorded_directory(
    directory: &Path,
    names: &mut WriteNames<'_>,
    checked: &mut std::collections::HashSet<PathBuf>,
) -> io::Result<()> {
    let refused = |error| search_failure(directory, error);
    let physical = match directory.canonicalize() {
        Ok(physical) => physical,
        Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => return Ok(()),
        Err(error) => return Err(refused(error)),
    };
    if checked.contains(&physical) {
        return Ok(());
    }
    let overlaps = names
        .grants
        .iter()
        .any(|grant| grant.starts_with(&physical) || physical.starts_with(grant));
    let entries = match fs::read_dir(&physical) {
        Ok(entries) => entries,
        Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => return Ok(()),
        Err(error) => return Err(refused(error)),
    };
    for entry in entries {
        let path = entry.map_err(refused)?.path();
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => {
                check_path(&path, true, names)?;
                continue;
            }
            Err(error) => return Err(refused(error)),
        };
        let framework = path
            .file_name()
            .is_some_and(|name| name.as_encoded_bytes().ends_with(b".framework"));
        if framework && (metadata.is_dir() || metadata.file_type().is_symlink()) {
            check_framework(&path, names)?;
        } else if metadata.file_type().is_symlink() {
            if !path.is_dir() {
                check_path(&path, true, names)?;
            }
        } else if overlaps && !metadata.is_dir() {
            check_path(&path, true, names)?;
        } else if !metadata.is_dir() {
            refuse_other_name(&path, names.get_with_metadata(&path, &metadata)?)?;
        }
    }
    checked.insert(physical);
    Ok(())
}

/// Refuse either direction of framework/write-root overlap, then apply known-file judgment to NAME.framework/NAME.
/// Missing conventional binaries add no startup file. The root's component walk preserves symbolic-link checks.
#[cfg(any(test, target_os = "linux", target_os = "macos"))]
fn check_framework(framework: &Path, names: &mut WriteNames<'_>) -> io::Result<()> {
    check_path(framework, true, names)?;
    let physical = match framework.canonicalize() {
        Ok(physical) => physical,
        Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => return Ok(()),
        Err(error) => return Err(search_failure(framework, error)),
    };
    if let Some(grant) = names
        .grants
        .iter()
        .find(|grant| grant.starts_with(&physical) || physical.starts_with(grant))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "the launch loads {} to start, and its framework overlaps its grant of host.fs.write for {}. Narrow the write grant so that it leaves {} out; use host.fs.write:path=... for a data directory outside that startup location",
                framework.display(),
                grant.display(),
                physical.display(),
            ),
        ));
    }
    if let Some(name) = framework.file_stem() {
        check_path(&framework.join(name), true, names)?;
    }
    Ok(())
}

/// Keep directory inspection failures typed until the recorded or environment caller chooses its single remedy.
#[cfg(any(test, target_os = "linux", target_os = "macos"))]
fn search_failure(directory: &Path, error: io::Error) -> io::Error {
    io::Error::new(
        error.kind(),
        SearchFailure {
            directory: directory.to_path_buf(),
            error,
        },
    )
}

/// Retain one immutable listing per physical directory until the launch check returns. A directory can be both an
/// explicit search root and a capability-directory parent; sharing the listing preserves both roles without another
/// walk. Shared handles let a caller inspect a parent while another directory is added, without copying its entries.
/// A legacy traversal marks its expansion in this same physical-directory record, so cycles and aliases never
/// expand a tree twice. Direct entries likewise have one walk; listing-only roles still receive the shared entries.
/// Missing paths and non-directories are skipped as the loader skips them; other errors name the required change.
#[cfg(any(test, target_os = "linux", target_os = "macos"))]
fn search_entries(
    directory: &Path,
    directories: &mut HashMap<PathBuf, SearchDirectory>,
    role: SearchRole,
) -> io::Result<Option<Arc<[PathBuf]>>> {
    let refused = |error| search_failure(directory, error);
    let physical = match directory.canonicalize() {
        Ok(physical) => physical,
        Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => {
            return Ok(None);
        }
        Err(error) => return Err(refused(error)),
    };
    if let Some(cached) = directories.get_mut(&physical) {
        return Ok(cached.take_role(role));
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
            legacy_checked: matches!(role, SearchRole::Legacy),
            direct_checked: matches!(role, SearchRole::Direct),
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
    let places = startup_locations(file, allow_missing).map_err(|reason| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            PathInspectionFailure {
                file: file.to_path_buf(),
                reason,
            },
        )
    })?;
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
    if let Some(resolved) = places.last() {
        refuse_other_name(file, names.get(resolved)?)?;
    }
    Ok(())
}

/// Report a hard-link alias using the same single write-grant remedy as a path overlap.
fn refuse_other_name(file: &Path, found: Option<(&Path, std::path::PathBuf)>) -> io::Result<()> {
    if let Some((writable, name)) = found {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "the launch loads {} to start, and {} is another name for that file, which its grant of host.fs.write for {} contains. Narrow the write grant so that it leaves {} out; use host.fs.write:path=... for a data directory outside that startup location",
                file.display(),
                name.display(),
                writable.display(),
                name.display(),
            ),
        ));
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::{Arc, HashMap, SearchRole, fs, io, search_entries};

    /// Aliases share one listing and one direct walk, while the independent recursive role retains its coverage.
    #[test]
    fn directory_aliases_share_each_search_role() -> io::Result<()> {
        let root = crate::test_folder::TestFolder::new("search-roles")?;
        let directory = root.path().join("folder");
        let alias = root.path().join("alias");
        fs::create_dir(&directory)?;
        fs::write(directory.join("file"), "file")?;
        std::os::unix::fs::symlink(&directory, &alias)?;
        let mut directories = HashMap::new();
        let listed =
            search_entries(&directory, &mut directories, SearchRole::Listing)?.ok_or(io::ErrorKind::NotFound)?;
        let direct = search_entries(&alias, &mut directories, SearchRole::Direct)?.ok_or(io::ErrorKind::NotFound)?;
        assert!(Arc::ptr_eq(&listed, &direct));
        assert!(search_entries(&directory, &mut directories, SearchRole::Direct)?.is_none());
        let legacy =
            search_entries(&directory, &mut directories, SearchRole::Legacy)?.ok_or(io::ErrorKind::NotFound)?;
        assert!(Arc::ptr_eq(&listed, &legacy));
        assert!(search_entries(&alias, &mut directories, SearchRole::Legacy)?.is_none());
        assert_eq!(directories.len(), 1);
        Ok(())
    }
}
