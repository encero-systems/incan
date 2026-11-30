//! A failed filesystem step names its operation and its path.

use crate::file_access;

/// A fresh scratch path that does not exist.
fn missing(name: &str) -> std::path::PathBuf {
    std::env::temp_dir()
        .join(format!("file-access-{name}-{}", std::process::id()))
        .join("absent")
}

/// Reading, writing, listing and removing a path that is not there each say what was attempted and where.
#[test]
fn failures_name_the_operation_and_the_path() {
    let path = missing("failures");
    let shown = path.display().to_string();
    let reads = file_access::read_file(&path);
    assert!(reads.is_err_and(|reason| reason.starts_with(&format!("cannot read {shown}: "))));
    let text = file_access::read_text(&path);
    assert!(text.is_err_and(|reason| reason.starts_with(&format!("cannot read {shown}: "))));
    let writes = file_access::write_file(&path, b"bytes");
    assert!(writes.is_err_and(|reason| reason.starts_with(&format!("cannot write {shown}: "))));
    let listed = file_access::read_dir(&path);
    assert!(listed.is_err_and(|reason| reason.starts_with(&format!("cannot list {shown}: "))));
    let removed = file_access::remove_file(&path);
    assert!(removed.is_err_and(|reason| reason.starts_with(&format!("cannot remove {shown}: "))));
}

/// A copy and a move name both ends.
#[test]
fn copies_and_moves_name_both_paths() {
    let from = missing("from");
    let to = missing("to");
    let (from_text, to_text) = (from.display().to_string(), to.display().to_string());
    let copied = file_access::copy_file(&from, &to);
    assert!(copied.is_err_and(|reason| reason.contains(&from_text) && reason.contains(&to_text)));
    let moved = file_access::rename_file(&from, &to);
    assert!(moved.is_err_and(|reason| reason.contains(&from_text) && reason.contains(&to_text)));
}
