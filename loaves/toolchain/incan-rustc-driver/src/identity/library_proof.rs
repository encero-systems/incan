//! File-generation proofs for the complete compiler identity and its loaded library's byte equivalence.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::Command;

use internal_models_bindings::FileStatus;
use sha2::{Digest, Sha256};

/// Reuse a matching proof or hash the opened library, refusing bytes or file state that changed during verification.
/// Proof storage is only an optimization: missing, malformed, unreadable, or unwritable records cannot bypass hashing.
pub(super) fn verify(library: &Path, digest: &str, proof_path: Option<&Path>) -> io::Result<bool> {
    let mut file = File::open(library).map_err(|error| named(library, error))?;
    let before = state(library, &opened(library, &file)?, "library", digest);
    let cached = proof_path.is_some_and(|path| matches_proof(path, &before));
    tracing::debug!(target: "incan::invocation", cached, "loaded compiler library proof");

    // ---- Byte equivalence on a proof miss ----
    if !cached {
        let mut hash = Sha256::new();
        let mut buffer = [0; 64 * 1024];
        loop {
            let count = file.read(&mut buffer).map_err(|error| named(library, error))?;
            if count == 0 {
                break;
            }
            hash.update(&buffer[..count]);
        }
        if hex::encode(hash.finalize()) != digest {
            return Ok(false);
        }
    }

    // ---- Stable file state and proof publication ----
    // Check both the open descriptor and its path: a replacement must not inherit a proof for the old inode.
    if before != state(library, &opened(library, &file)?, "library", digest)
        || before != state(library, &named_status(library)?, "library", digest)
    {
        return Ok(false);
    }
    if !cached && let Some(path) = proof_path {
        let _ = write_proof(path, &before);
    }
    Ok(true)
}

/// Reuse the complete compiler identity only for the exact executable generation previously queried.
/// Missing or changed records take the original `rustc -vV` path; both the descriptor and path must remain stable.
pub(super) fn verify_compiler(compiler: &Path, identity: &str, proof_path: Option<&Path>) -> io::Result<bool> {
    let file = File::open(compiler).map_err(|error| named(compiler, error))?;
    let before = state(compiler, &opened(compiler, &file)?, "compiler", identity);
    let cached = proof_path.is_some_and(|path| matches_proof(path, &before));
    tracing::debug!(target: "incan::invocation", cached, "compiler identity proof");
    if !cached {
        let output = Command::new(compiler)
            .arg("-vV")
            .env_remove("RUSTC_BOOTSTRAP")
            .output()
            .map_err(|error| named(compiler, error))?;
        if !output.status.success() || output.stdout != identity.as_bytes() {
            return Ok(false);
        }
    }
    if before != state(compiler, &opened(compiler, &file)?, "compiler", identity)
        || before != state(compiler, &named_status(compiler)?, "compiler", identity)
    {
        return Ok(false);
    }
    if !cached && let Some(path) = proof_path {
        let _ = write_proof(path, &before);
    }
    Ok(true)
}

/// Encode an exact path and file state with its build-bound expectation; ctime invalidates restored-mtime edits. The
/// high half of a Windows file id is recorded only where it is set, so every other proof keeps its bytes.
fn state(path: &Path, status: &FileStatus, kind: &str, expected: &str) -> Vec<u8> {
    let mut proof = serde_json::json!({
        "schema": "incan.driver-file-proof/1",
        "kind": kind,
        "path": hex::encode(path.as_os_str().as_encoded_bytes()),
        "device": status.volume.cast_unsigned(),
        "inode": status.file_id.cast_unsigned(),
        "size": status.size.cast_unsigned(),
        "mtime": status.modified_seconds,
        "mtime_ns": status.modified_nanos,
        "ctime": status.changed_seconds,
        "ctime_ns": status.changed_nanos,
        "expected": expected,
    });
    if status.file_id_high != 0
        && let Some(fields) = proof.as_object_mut()
    {
        fields.insert("inode_high".into(), status.file_id_high.cast_unsigned().into());
    }
    proof.to_string().into_bytes()
}

/// Observe the regular file an open handle refers to, or refuse with the file named.
fn opened(path: &Path, file: &File) -> io::Result<FileStatus> {
    regular(path, FileStatus::of_file(file).map_err(|error| named(path, error))?)
}

/// Observe the regular file a path names, following links, or refuse with the file named.
fn named_status(path: &Path) -> io::Result<FileStatus> {
    regular(
        path,
        FileStatus::of_path(path, true).map_err(|error| named(path, error))?,
    )
}

/// Admit only a regular file with bytes: a Windows app execution alias is a regular, empty file that cannot be read,
/// and must never be hashed as an empty tool.
fn regular(path: &Path, status: FileStatus) -> io::Result<FileStatus> {
    if !status.regular || status.size == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is not a regular file with contents", path.display()),
        ));
    }
    Ok(status)
}

/// Name the file an error is about.
fn named(path: &Path, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{}: {error}", path.display()))
}

/// Bound regular-file record reads, treating symlinks, special files, I/O errors, and nonexact records as misses. A
/// record that anyone but its owner can open is a miss too, with a warning: another user who can write to its folder
/// could have supplied it, and a record lets a later run skip hashing.
fn matches_proof(path: &Path, expected: &[u8]) -> bool {
    if expected.is_empty() {
        return false;
    }
    let result = (|| -> io::Result<bool> {
        if !fs::symlink_metadata(path)?.is_file() {
            return Ok(false);
        }
        let file = File::open(path)?;
        if !incan_platform_clock::only_owner_opens(&file)? {
            tracing::warn!(target: "incan::invocation", record = %path.display(), "a compiler proof others can open is not used");
            return Ok(false);
        }
        let mut bytes = Vec::new();
        file.take(16 * 1024).read_to_end(&mut bytes)?;
        Ok(bytes == expected)
    })();
    result.unwrap_or(false)
}

/// Publish a private, complete record atomically; concurrent verifiers may safely replace the same proof. The record
/// is created private (`incan_platform_clock::create_private`), so only its owner can open it on every host.
/// A stale temporary file or any write failure merely prevents this process from publishing its proof.
fn write_proof(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let folder = path
        .parent()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    let mut staged = tempfile::Builder::new().prefix(".proof-").make_in(folder, |path| {
        let path = path
            .to_str()
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        incan_platform_clock::create_private(path)
    })?;
    staged.write_all(bytes)?;
    crate::adapter::publish_staged(staged, path)
}

#[cfg(test)]
mod tests {
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    use super::{matches_proof, write_proof};

    /// A record the driver wrote is used; the same record once its group or others can read it is not.
    #[test]
    fn only_a_record_its_owner_alone_opens_is_used() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let record = folder.path().join("library.proof");
        write_proof(&record, b"state")?;
        assert!(matches_proof(&record, b"state"));
        assert!(!matches_proof(&record, b"other state"));
        #[cfg(unix)]
        for mode in [0o640, 0o604] {
            fs::set_permissions(&record, fs::Permissions::from_mode(mode))?;
            assert!(
                !matches_proof(&record, b"state"),
                "a record with mode {mode:o} was used"
            );
        }
        // On Windows the grants a file takes from its folder are what others open it by: the same bytes, written as
        // an ordinary file, are not used.
        #[cfg(windows)]
        {
            fs::remove_file(&record)?;
            fs::write(&record, b"state")?;
            assert!(
                !matches_proof(&record, b"state"),
                "a record with its folder's grants was used"
            );
            write_proof(&record, b"state")?;
            assert!(matches_proof(&record, b"state"));
        }
        assert_eq!(
            fs::read_dir(folder.path())?.count(),
            1,
            "a staged record was left behind"
        );
        Ok(())
    }
}
