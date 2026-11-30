//! Filesystem steps whose failures name the operation and the path they failed on.
//!
//! `std::io::Error` text carries neither, so a bare stringified error says only "No such file or directory". Every
//! step here answers `cannot <operation> <path>: <cause>`, which is the text a replay, a product writer or a test
//! shows when a file or directory cannot be used.

use std::path::{Path, PathBuf};

/// Read a whole file as bytes.
pub fn read_file(path: impl AsRef<Path>) -> Result<Vec<u8>, String> {
    let path = path.as_ref();
    std::fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))
}

/// Read a whole file as UTF-8 text.
pub fn read_text(path: impl AsRef<Path>) -> Result<String, String> {
    let path = path.as_ref();
    std::fs::read_to_string(path).map_err(|error| format!("cannot read {}: {error}", path.display()))
}

/// Write a whole file, replacing any previous contents.
pub fn write_file(path: impl AsRef<Path>, contents: impl AsRef<[u8]>) -> Result<(), String> {
    let path = path.as_ref();
    std::fs::write(path, contents).map_err(|error| format!("cannot write {}: {error}", path.display()))
}

/// Create a directory and its missing parents.
pub fn create_dir(path: impl AsRef<Path>) -> Result<(), String> {
    let path = path.as_ref();
    std::fs::create_dir_all(path).map_err(|error| format!("cannot create directory {}: {error}", path.display()))
}

/// Remove one file.
pub fn remove_file(path: impl AsRef<Path>) -> Result<(), String> {
    let path = path.as_ref();
    std::fs::remove_file(path).map_err(|error| format!("cannot remove {}: {error}", path.display()))
}

/// Remove a directory and everything in it.
pub fn remove_dir(path: impl AsRef<Path>) -> Result<(), String> {
    let path = path.as_ref();
    std::fs::remove_dir_all(path).map_err(|error| format!("cannot remove directory {}: {error}", path.display()))
}

/// Copy one file to a new path.
pub fn copy_file(from: impl AsRef<Path>, to: impl AsRef<Path>) -> Result<(), String> {
    let (from, to) = (from.as_ref(), to.as_ref());
    std::fs::copy(from, to)
        .map(|_| ())
        .map_err(|error| format!("cannot copy {} to {}: {error}", from.display(), to.display()))
}

/// Move one file to a new path.
pub fn rename_file(from: impl AsRef<Path>, to: impl AsRef<Path>) -> Result<(), String> {
    let (from, to) = (from.as_ref(), to.as_ref());
    std::fs::rename(from, to).map_err(|error| format!("cannot move {} to {}: {error}", from.display(), to.display()))
}

/// The paths of every entry directly in a directory, in the order the filesystem lists them.
pub fn read_dir(path: impl AsRef<Path>) -> Result<Vec<PathBuf>, String> {
    let path = path.as_ref();
    std::fs::read_dir(path)
        .map_err(|error| format!("cannot list {}: {error}", path.display()))?
        .map(|entry| {
            entry
                .map(|entry| entry.path())
                .map_err(|error| format!("cannot list {}: {error}", path.display()))
        })
        .collect()
}
