//! Expand recorded loader folders from both startup path spellings and the launch directory.

use std::ffi::OsString;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::loader_environment::{Location, RecordedEntry};

/// Expand tokens from both file spellings and relative entries from those parents and the child's directory.
/// Linux splits entries before expansion and refuses an origin containing a colon. Metadata is borrowed from the
/// per-launch file cache; one bounded raw-entry copy supplies shared diagnostic context until validation returns.
pub(super) fn locations(
    entries: &[String],
    recording: [&Path; 2],
    program: [&Path; 2],
    mut directory: impl FnMut() -> io::Result<PathBuf>,
    linux: bool,
) -> io::Result<Vec<Location>> {
    let mut locations = Vec::new();
    for entry in entries {
        let source = Arc::new(RecordedEntry {
            file: recording[0].to_path_buf(),
            entry: entry.to_owned(),
        });
        let mut paths = std::collections::HashSet::new();
        for element in entry.split(|ch| linux && ch == ':') {
            for index in 0..2 {
                let expanded = expand(element, recording[index], program[index], linux).map_err(|error| {
                    io::Error::new(
                        error.kind(),
                        format!("cannot expand recorded loader entry {entry:?}: {error}"),
                    )
                })?;
                let parent = recording[index].parent().ok_or(io::ErrorKind::InvalidInput)?;
                let working = if expanded.is_absolute() {
                    None
                } else {
                    Some(directory().map_err(|error| {
                        io::Error::new(
                            error.kind(),
                            WorkingDirectoryFailure {
                                file: recording[0].to_path_buf(),
                                entry: entry.to_owned(),
                                error,
                            },
                        )
                    })?)
                };
                for base in std::iter::once(parent).chain(working.as_deref()) {
                    let path = base.join(&expanded);
                    if paths.insert(path.clone()) {
                        locations.push(Location {
                            path,
                            search: linux,
                            directory_only: !linux,
                            recorded: Some(Arc::clone(&source)),
                        });
                    }
                }
            }
        }
    }
    Ok(locations)
}

/// Expand Linux origin tokens once, preserving non-Unicode parent paths without rescanning their text.
/// On macOS only a leading @ is a token; an @ elsewhere is part of the literal path.
fn expand(entry: &str, recording: &Path, program: &Path, linux: bool) -> io::Result<PathBuf> {
    if !linux {
        if !entry.starts_with('@') {
            return Ok(PathBuf::from(entry));
        }
        for (token, file) in [("@loader_path", recording), ("@executable_path", program)] {
            if let Some(tail) = entry.strip_prefix(token)
                && (tail.is_empty() || tail.starts_with('/'))
            {
                let mut path = file
                    .parent()
                    .ok_or(io::ErrorKind::InvalidInput)?
                    .as_os_str()
                    .to_os_string();
                path.push(tail);
                return Ok(PathBuf::from(path));
            }
        }
        return Err(unsupported());
    }
    let mut result = OsString::new();
    let mut rest = entry;
    while !rest.is_empty() {
        let Some(position) = rest.find('$') else {
            result.push(rest);
            break;
        };
        result.push(&rest[..position]);
        rest = &rest[position..];
        let Some(token) = ["${ORIGIN}", "$ORIGIN"].into_iter().find(|token| {
            rest.strip_prefix(token).is_some_and(|tail| {
                token.ends_with('}') || !tail.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
            })
        }) else {
            return Err(unsupported());
        };
        let origin = recording.parent().ok_or(io::ErrorKind::InvalidInput)?;
        if origin.as_os_str().as_bytes().contains(&b':') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "recorded loader origin contains an ambiguous colon",
            ));
        }
        result.push(origin);
        rest = &rest[token.len()..];
    }
    Ok(PathBuf::from(result))
}

/// Unknown expansion tokens cannot identify a fixed folder for startup validation.
fn unsupported() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "unsupported recorded loader folder token")
}

/// A relative recorded entry needs a launch directory that the parent cannot currently determine.
#[derive(Debug)]
pub(super) struct WorkingDirectoryFailure {
    file: PathBuf,
    entry: String,
    error: io::Error,
}

impl std::fmt::Display for WorkingDirectoryFailure {
    /// Name the recording and entry and select the working-directory remedy exactly once.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "recorded loader folder in {}: entry {:?} needs the child's working folder, which cannot be determined: {}; set a working folder for the launch or record an absolute folder",
            self.file.display(),
            self.entry,
            self.error
        )
    }
}

impl std::error::Error for WorkingDirectoryFailure {}
