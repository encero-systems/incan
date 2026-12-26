//! Filesystem steps whose failures name the operation and the path they failed on.
//!
//! `std::io::Error` text carries neither, so a bare stringified error says only "No such file or directory". Every
//! step here fails with a [`FileAccessError`] that renders `cannot <operation> <path>: <cause>`, which is the text a
//! replay, a product writer or a test shows when a file or directory cannot be used.

use std::path::{Path, PathBuf};

/// The filesystem operation a [`FileAccessError`] attempted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileOperation {
    /// Reading a whole file, as bytes or as UTF-8 text.
    Read,
    /// Writing a whole file.
    Write,
    /// Creating a directory and its missing parents.
    CreateDirectory,
    /// Removing one file.
    Remove,
    /// Removing a directory and everything in it.
    RemoveDirectory,
    /// Listing the entries directly in a directory.
    List,
    /// Copying a file to this destination.
    Copy(PathBuf),
    /// Moving a file to this destination.
    Move(PathBuf),
}

/// A filesystem step that failed: what it attempted, the path it attempted it on and the I/O error it met.
#[derive(Debug)]
pub struct FileAccessError {
    /// The attempted operation; a copy or a move names its destination.
    pub operation: FileOperation,
    /// The path the operation read, wrote, listed or removed, or the file a copy or a move started from.
    pub path: PathBuf,
    /// The I/O error the operation met.
    pub source: std::io::Error,
}

impl FileAccessError {
    /// The failure of `operation` on `path` with `source`, for a caller that runs the filesystem step itself.
    pub fn new(operation: FileOperation, path: &Path, source: std::io::Error) -> Self {
        Self {
            operation,
            path: path.to_path_buf(),
            source,
        }
    }
}

impl std::fmt::Display for FileAccessError {
    /// Render `cannot <operation> <path>: <cause>`, naming both ends of a copy or a move.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (path, source) = (self.path.display(), &self.source);
        match &self.operation {
            FileOperation::Read => write!(formatter, "cannot read {path}: {source}"),
            FileOperation::Write => write!(formatter, "cannot write {path}: {source}"),
            FileOperation::CreateDirectory => write!(formatter, "cannot create directory {path}: {source}"),
            FileOperation::Remove => write!(formatter, "cannot remove {path}: {source}"),
            FileOperation::RemoveDirectory => write!(formatter, "cannot remove directory {path}: {source}"),
            FileOperation::List => write!(formatter, "cannot list {path}: {source}"),
            FileOperation::Copy(to) => write!(formatter, "cannot copy {path} to {}: {source}", to.display()),
            FileOperation::Move(to) => write!(formatter, "cannot move {path} to {}: {source}", to.display()),
        }
    }
}

impl std::error::Error for FileAccessError {
    /// The I/O error the operation met.
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

impl From<FileAccessError> for String {
    /// Render a filesystem failure as the text a String-reporting step carries.
    fn from(error: FileAccessError) -> Self {
        error.to_string()
    }
}

/// Read a whole file as bytes.
pub fn read_file(path: impl AsRef<Path>) -> Result<Vec<u8>, FileAccessError> {
    let path = path.as_ref();
    std::fs::read(path).map_err(|error| FileAccessError::new(FileOperation::Read, path, error))
}

/// Read a whole file as UTF-8 text.
pub fn read_text(path: impl AsRef<Path>) -> Result<String, FileAccessError> {
    let path = path.as_ref();
    std::fs::read_to_string(path).map_err(|error| FileAccessError::new(FileOperation::Read, path, error))
}

/// Write a whole file, replacing any previous contents.
pub fn write_file(path: impl AsRef<Path>, contents: impl AsRef<[u8]>) -> Result<(), FileAccessError> {
    let path = path.as_ref();
    std::fs::write(path, contents).map_err(|error| FileAccessError::new(FileOperation::Write, path, error))
}

/// Create a directory and its missing parents.
pub fn create_dir(path: impl AsRef<Path>) -> Result<(), FileAccessError> {
    let path = path.as_ref();
    std::fs::create_dir_all(path).map_err(|error| FileAccessError::new(FileOperation::CreateDirectory, path, error))
}

/// Remove one file. On Windows a program that holds it for a moment is waited for.
pub fn remove_file(path: impl AsRef<Path>) -> Result<(), FileAccessError> {
    let path = path.as_ref();
    incan_std_primitives::held_files::remove_file_when_free(path)
        .map_err(|error| FileAccessError::new(FileOperation::Remove, path, error))
}

/// Remove a directory and everything in it.
pub fn remove_dir(path: impl AsRef<Path>) -> Result<(), FileAccessError> {
    let path = path.as_ref();
    std::fs::remove_dir_all(path).map_err(|error| FileAccessError::new(FileOperation::RemoveDirectory, path, error))
}

/// Copy one file to a new path.
pub fn copy_file(from: impl AsRef<Path>, to: impl AsRef<Path>) -> Result<(), FileAccessError> {
    let (from, to) = (from.as_ref(), to.as_ref());
    std::fs::copy(from, to)
        .map(|_| ())
        .map_err(|error| FileAccessError::new(FileOperation::Copy(to.to_path_buf()), from, error))
}

/// Move one file to a new path. On Windows a program that holds either file for a moment is waited for.
pub fn rename_file(from: impl AsRef<Path>, to: impl AsRef<Path>) -> Result<(), FileAccessError> {
    let (from, to) = (from.as_ref(), to.as_ref());
    incan_std_primitives::held_files::replace_file_when_free(from, to)
        .map_err(|error| FileAccessError::new(FileOperation::Move(to.to_path_buf()), from, error))
}

/// The paths of every entry directly in a directory, in the order the filesystem lists them.
pub fn read_dir(path: impl AsRef<Path>) -> Result<Vec<PathBuf>, FileAccessError> {
    let path = path.as_ref();
    let listing = |error| FileAccessError::new(FileOperation::List, path, error);
    std::fs::read_dir(path)
        .map_err(listing)?
        .map(|entry| entry.map(|entry| entry.path()).map_err(listing))
        .collect()
}
