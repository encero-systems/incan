//! Startup locations selected by the Linux dynamic loader's inherited environment. Parsing is host-independent so
//! its path rules can be checked on every supported test host; only Linux acts on these variables at launch.

#[cfg(any(test, target_os = "linux"))]
use std::ffi::OsString;
use std::io;
use std::path::PathBuf;
use std::process::Command;

/// A startup file or loader directory judged by the common startup-path policy.
#[derive(Debug)]
pub(super) struct Location {
    /// Absolute recorded location, before symbolic-link resolution.
    pub(super) path: PathBuf,
    /// Whether Linux applies its search-directory entry and subfolder rules to this location.
    pub(super) search: bool,
    /// A macOS recorded folder judges its own path, direct files, framework roots, and conventional framework
    /// binaries.
    pub(super) directory_only: bool,
    /// Original metadata shared by every expansion of a recorded entry; environment locations have none.
    pub(super) recorded: Option<std::sync::Arc<RecordedEntry>>,
}

/// The file and raw entry responsible for a recorded folder, retained only until launch validation returns.
#[derive(Debug)]
pub(super) struct RecordedEntry {
    /// Path by which the startup file was selected, before resolving links.
    pub(super) file: PathBuf,
    /// Search tag text before token expansion or Linux colon splitting.
    pub(super) entry: String,
}

/// The lexical locations named by loader variables in an already filtered environment. These are check inputs only:
/// naming a file or search directory never grants a read of it. Relative paths and empty search entries use the
/// child's directory; token expansion and library names that require an implicit search are refused before launch.
#[cfg(any(test, target_os = "linux"))]
pub(super) fn locations(command: &Command, environment: &[(OsString, OsString)]) -> io::Result<Vec<Location>> {
    let mut directory = None;
    let mut locations = Vec::new();
    for (key, value) in environment {
        let Some(name @ ("LD_PRELOAD" | "LD_LIBRARY_PATH" | "LD_AUDIT")) = key.to_str() else {
            continue;
        };
        let refused = |reason: &str| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("cannot check {name}: {reason}; unset it or name explicit startup paths"),
            )
        };
        let value = value.to_str().ok_or_else(|| refused("its value is not Unicode"))?;
        if value.is_empty() {
            continue;
        }
        if value.contains('$') {
            return Err(refused("loader tokens do not name a fixed startup path"));
        }
        if directory.is_none() {
            directory = Some(command_directory(command)?);
        }
        let directory = directory
            .as_ref()
            .ok_or_else(|| refused("the child's directory is unavailable"))?;
        let search = name == "LD_LIBRARY_PATH";
        let preload = name == "LD_PRELOAD";
        for entry in value.split(|ch: char| ch == ':' || (search && ch == ';') || (preload && ch.is_ascii_whitespace()))
        {
            if !search && entry.is_empty() {
                continue;
            }
            if !search && !entry.contains('/') {
                return Err(refused("a library name without a path requires an implicit search"));
            }
            locations.push(Location {
                path: directory.join(entry),
                search,
                directory_only: false,
                recorded: None,
            });
        }
    }
    Ok(locations)
}

/// The child's absolute directory without resolving a link that the startup walk must still inspect.
pub(super) fn command_directory(command: &Command) -> io::Result<PathBuf> {
    match command.get_current_dir() {
        Some(selected) if selected.is_absolute() => Ok(selected.to_path_buf()),
        Some(selected) => Ok(std::env::current_dir()?.join(selected)),
        None => std::env::current_dir(),
    }
}
