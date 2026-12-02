//! A failed filesystem step names its operation and its path.

use std::path::{Path, PathBuf};

use crate::file_access::{self, FileAccessError, FileOperation};

/// A fresh scratch path that does not exist.
fn missing(name: &str) -> PathBuf {
    std::env::temp_dir()
        .join(format!("file-access-{name}-{}", std::process::id()))
        .join("absent")
}

/// Whether a failure is `operation` on `path` and its text starts with `cannot <verb> <path>: `.
fn names(error: &FileAccessError, operation: &FileOperation, path: &Path, verb: &str) -> bool {
    error.operation == *operation
        && error.path == path
        && error
            .to_string()
            .starts_with(&format!("cannot {verb} {}: ", path.display()))
}

/// Reading, writing, listing and removing a path that is not there each say what was attempted and where.
#[test]
fn failures_name_the_operation_and_the_path() {
    let path = missing("failures");
    let reads = file_access::read_file(&path);
    assert!(reads.is_err_and(|error| names(&error, &FileOperation::Read, &path, "read")));
    let text = file_access::read_text(&path);
    assert!(text.is_err_and(|error| names(&error, &FileOperation::Read, &path, "read")));
    let writes = file_access::write_file(&path, b"bytes");
    assert!(writes.is_err_and(|error| names(&error, &FileOperation::Write, &path, "write")));
    let listed = file_access::read_dir(&path);
    assert!(listed.is_err_and(|error| names(&error, &FileOperation::List, &path, "list")));
    let removed = file_access::remove_file(&path);
    assert!(removed.is_err_and(|error| names(&error, &FileOperation::Remove, &path, "remove")));
}

/// A copy and a move name both ends, and the failure keeps the destination with its operation.
#[test]
fn copies_and_moves_name_both_paths() {
    let from = missing("from");
    let to = missing("to");
    let expected = |verb: &str| format!("cannot {verb} {} to {}: ", from.display(), to.display());
    let copied = file_access::copy_file(&from, &to);
    assert!(copied.is_err_and(|error| {
        error.operation == FileOperation::Copy(to.clone()) && error.to_string().starts_with(&expected("copy"))
    }));
    let moved = file_access::rename_file(&from, &to);
    assert!(moved.is_err_and(|error| {
        error.operation == FileOperation::Move(to.clone()) && error.to_string().starts_with(&expected("move"))
    }));
}
