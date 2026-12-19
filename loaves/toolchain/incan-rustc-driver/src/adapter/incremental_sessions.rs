//! The linked-crate generations associated with a program's private native output.

use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use super::{DriverError, PrivateOutput};

const INDEX: &str = ".sessions-v1";

impl PrivateOutput {
    /// Select rustc's existing session path for these linked crate generations, then retire older indexed paths.
    pub(super) fn incremental_session(
        &self,
        parent: &Path,
        crate_name: &str,
        compiler: &str,
        linked: &[(String, PathBuf)],
    ) -> Result<PathBuf, DriverError> {
        let mut crates = linked
            .iter()
            .map(|(name, path)| {
                let physical = std::fs::canonicalize(path).unwrap_or_else(|_| path.clone());
                let generation = crate::native_search::file_identity(&physical).unwrap_or_default();
                format!("{name}\t{}\t{generation}", physical.display())
            })
            .collect::<Vec<_>>();
        crates.sort();
        let digest = incan_semantics_core::semantic_digest::semantic_digest(&crates)
            .map_err(|error| DriverError::Invocation(format!("cannot fingerprint linked crates: {error}")))?;
        let prefix = format!(".{crate_name}.{compiler}.");
        let name = format!(
            "{prefix}{}.rustc-incremental",
            &digest.trim_start_matches("sha256:")[..16]
        );
        let directory = self
            .path
            .parent()
            .ok_or_else(|| DriverError::Invocation("private incremental output has no directory".into()))?;
        let failed =
            |error| DriverError::Invocation(format!("cannot settle incremental sessions for {crate_name}: {error}"));
        let index = directory.join(INDEX);
        let (previous, imported) = read_sessions(parent, &index, &prefix).map_err(failed)?;
        let mut retained = BTreeSet::from([name.clone()]);
        for other in &previous {
            if other != &name && keep_working(&parent.join(other)).map_err(failed)? {
                retained.insert(other.clone());
            }
        }
        if imported || retained != previous {
            write_sessions(&index, &retained).map_err(failed)?;
        }
        let session = parent.join(name);
        fs::create_dir_all(&session).map_err(failed)?;
        Ok(session)
    }
}

/// Read the exact private roster or discover pre-index sessions once while their private output lock is held.
fn read_sessions(parent: &Path, index: &Path, prefix: &str) -> io::Result<(BTreeSet<String>, bool)> {
    match fs::read_to_string(index) {
        Ok(contents) => {
            let mut sessions = BTreeSet::new();
            for name in contents.lines() {
                if !session_name(name, prefix) || !sessions.insert(name.to_owned()) {
                    return Err(io::Error::other("invalid private incremental session index"));
                }
            }
            Ok((sessions, false))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let mut sessions = BTreeSet::new();
            for entry in fs::read_dir(parent)? {
                let name = entry?.file_name();
                if let Some(name) = name.to_str()
                    && session_name(name, prefix)
                {
                    sessions.insert(name.to_owned());
                }
            }
            Ok((sessions, true))
        }
        Err(error) => Err(error),
    }
}

/// A session path contains only the generated program prefix and short hexadecimal linked-crate digest.
fn session_name(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix)
        .and_then(|part| part.strip_suffix(".rustc-incremental"))
        .is_some_and(|digest| {
            digest.len() == 16 && digest.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        })
}

/// Publish a whole private index while the output lock excludes another owner.
fn write_sessions(index: &Path, sessions: &BTreeSet<String>) -> io::Result<()> {
    let directory = index
        .parent()
        .ok_or_else(|| io::Error::other("session index has no directory"))?;
    let mut staged = tempfile::NamedTempFile::new_in(directory)?;
    for name in sessions {
        writeln!(staged, "{name}")?;
    }
    staged.persist(index).map_err(|error| error.error)?;
    Ok(())
}

/// Keep a rustc session with a live working directory. Retire a finished session and report inspection faults.
fn keep_working(session: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(session) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => return Err(io::Error::other("indexed incremental session is not a directory")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    }
    for directory in fs::read_dir(session)? {
        let directory = directory?;
        if !directory.file_type()?.is_dir() {
            continue;
        }
        for entry in fs::read_dir(directory.path())? {
            if entry?.file_name().to_string_lossy().ends_with("-working") {
                return Ok(true);
            }
        }
    }
    fs::remove_dir_all(session)?;
    Ok(false)
}
