//! The linked-crate generations associated with a program's private native output, and the files of its session.

use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use incan_std_primitives::held_files::{remove_file_when_free, when_free};
use internal_models_bindings::FileStatus;

use super::stable_link::file_object;
use super::{DriverError, PrivateOutput};

const INDEX: &str = ".sessions-v1";
/// The files the last compile left in its session. The next compile replaces it, and it goes with the private output.
const FILES: &str = ".session-files-v1";

impl PrivateOutput {
    /// Select rustc's existing session path of `scope` for the compiler generation `producer` and these linked crate
    /// generations, then retire older indexed paths. Rustc decides which objects of a session to keep by the inputs it
    /// tracks, and a frame's tracked input is its checked meaning, not the lowering that produced it: a session is
    /// therefore never shared between two compiler generations.
    pub(super) fn incremental_session(
        &self,
        parent: &Path,
        scope: &str,
        producer: &str,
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
        crates.push(format!("producer\t{producer}"));
        let digest = incan_semantics_core::semantic_digest::semantic_digest(&crates)
            .map_err(|error| DriverError::Invocation(format!("cannot fingerprint linked crates: {error}")))?;
        let prefix = format!(".{scope}.");
        let name = format!(
            "{prefix}{}.rustc-incremental",
            &digest.trim_start_matches("sha256:")[..16]
        );
        let directory = self
            .path
            .parent()
            .ok_or_else(|| DriverError::Invocation("private incremental output has no directory".into()))?;
        let failed =
            |error| DriverError::Invocation(format!("cannot settle incremental sessions for {scope}: {error}"));
        let index = directory.join(INDEX);
        let (previous, imported) = read_sessions(parent, &index, &prefix).map_err(failed)?;
        let mut retained = BTreeSet::from([name.clone()]);
        for other in &previous {
            if other != &name && keep_working(&parent.join(other)).map_err(failed)? {
                retained.insert(other.clone());
            }
        }
        if imported || retained != previous {
            write_lines(&index, &retained).map_err(failed)?;
        }
        let session = parent.join(name);
        discard_damaged(&session, &directory.join(FILES)).map_err(failed)?;
        fs::create_dir_all(&session).map_err(failed)?;
        Ok(session)
    }

    /// Record the files this compile left in its session, whether or not it succeeded. A compile that is stopped
    /// before this leaves the earlier record, which still describes the session rustc had finished before it. A
    /// record that cannot be written never fails the compile: the next one finds no match and starts fresh.
    pub(super) fn record_session(&self) {
        if let Some((session, directory)) = self.session.as_deref().zip(self.path.parent())
            && let Err(error) = finished_files(session).and_then(|files| write_lines(&directory.join(FILES), &files))
        {
            tracing::warn!(target: "incan::invocation", %error, session = %session.display(),
                "incremental session not recorded");
        }
    }
}

/// Read the exact private roster or discover pre-index sessions once while their private output lock is held.
fn read_sessions(parent: &Path, index: &Path, prefix: &str) -> io::Result<(BTreeSet<String>, bool)> {
    match fs::read_to_string(index) {
        Ok(contents) => {
            let mut sessions = BTreeSet::new();
            for name in contents.lines() {
                if !session_name(name, prefix) || !sessions.insert(name.to_owned()) {
                    return Ok((discover_sessions(parent, prefix)?, true));
                }
            }
            Ok((sessions, false))
        }
        Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::InvalidData) => {
            Ok((discover_sessions(parent, prefix)?, true))
        }
        Err(error) => Err(error),
    }
}

/// Find the sessions of one scope by name.
fn discover_sessions(parent: &Path, prefix: &str) -> io::Result<BTreeSet<String>> {
    let mut sessions = BTreeSet::new();
    for entry in fs::read_dir(parent)? {
        let name = entry?.file_name();
        if let Some(name) = name.to_str()
            && session_name(name, prefix)
        {
            sessions.insert(name.to_owned());
        }
    }
    Ok(sessions)
}

/// Remove a session whose finished files are not the ones its last compile recorded, so rustc starts fresh. Rustc
/// ignores a truncated graph or cache by itself, but it links an edited object without a word and stops on an edited
/// query cache. The status change time is left out, because rustc links these files into its next session.
fn discard_damaged(session: &Path, record: &Path) -> io::Result<()> {
    let recorded = fs::read_to_string(record).unwrap_or_default();
    match finished_files(session) {
        Ok(files) if recorded.lines().eq(files.iter().map(String::as_str)) => return Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Ok(_) | Err(_) => {}
    }
    tracing::debug!(target: "incan::invocation", session = %session.display(), "incremental session discarded");
    remove_session(session)
}

/// Remove a session, or whatever took its place, without following a symbolic link. On Windows a program that holds a
/// file in it for a moment is waited for ([`when_free`]).
fn remove_session(session: &Path) -> io::Result<()> {
    if fs::symlink_metadata(session)?.is_dir() {
        return when_free(&[session], || fs::remove_dir_all(session));
    }
    remove_file_when_free(session)
}

/// Every file of a session's finished directories with its file object, size and modification time. A `-working`
/// directory belongs to a compile that did not finish: rustc never starts from one, and removes it by itself.
fn finished_files(session: &Path) -> io::Result<BTreeSet<String>> {
    let mut files = BTreeSet::new();
    for owner in subdirectories(session)? {
        for finished in subdirectories(&owner)? {
            if finished.to_string_lossy().ends_with("-working") {
                continue;
            }
            for file in fs::read_dir(&finished)? {
                let file = file?;
                let status = FileStatus::of_path(&file.path(), false)?;
                files.insert(format!(
                    "{}\t{}\t{}\t{}.{}",
                    file.path().strip_prefix(session).map_err(io::Error::other)?.display(),
                    file_object(&status),
                    status.size,
                    status.modified_seconds,
                    status.modified_nanos,
                ));
            }
        }
    }
    Ok(files)
}

/// The directories in `directory`, without following a symbolic link.
fn subdirectories(directory: &Path) -> io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            found.push(entry.path());
        }
    }
    Ok(found)
}

/// A session path contains only the generated program prefix and short hexadecimal linked-crate digest.
fn session_name(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix)
        .and_then(|part| part.strip_suffix(".rustc-incremental"))
        .is_some_and(|digest| {
            digest.len() == 16 && digest.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        })
}

/// Publish a whole private file while the output lock excludes another owner.
fn write_lines(file: &Path, lines: &BTreeSet<String>) -> io::Result<()> {
    let directory = file
        .parent()
        .ok_or_else(|| io::Error::other("private session file has no directory"))?;
    let mut staged = io::BufWriter::new(tempfile::NamedTempFile::new_in(directory)?);
    for line in lines {
        writeln!(staged, "{line}")?;
    }
    let staged = staged.into_inner().map_err(|error| error.into_error())?;
    super::publish_staged(staged, file)
}

/// Keep a rustc session with a live working directory. Retire a finished session, or whatever took its place, and
/// report inspection faults.
fn keep_working(session: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(session) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => return remove_session(session).map(|()| false),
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
    remove_session(session)?;
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::{discard_damaged, finished_files, write_lines};
    use std::fs;

    /// A session stays while its finished files are the recorded ones, and goes when one was replaced or edited. A
    /// directory of an unfinished compile does not count.
    #[test]
    fn a_session_is_kept_only_with_its_recorded_files() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let (session, record) = (root.path().join("session"), root.path().join("files"));
        let finished = session.join("unit-1/s-first-finalized");
        let object = finished.join("unit.o");
        let make = || -> std::io::Result<()> {
            fs::create_dir_all(&finished)?;
            fs::write(&object, "object")?;
            write_lines(&record, &finished_files(&session)?)
        };
        make()?;
        fs::create_dir_all(session.join("unit-1/s-second-working"))?;
        discard_damaged(&session, &record)?;
        assert!(object.is_file());

        // The same bytes and times under another file are not the file that rustc wrote.
        let times = fs::metadata(&object)?.modified()?;
        let other = finished.join("other.o");
        fs::write(&other, "object")?;
        fs::File::options().write(true).open(&other)?.set_modified(times)?;
        fs::rename(&other, &object)?;
        discard_damaged(&session, &record)?;
        assert!(!session.exists());

        make()?;
        fs::write(&object, "edited object")?;
        discard_damaged(&session, &record)?;
        assert!(!session.exists());
        discard_damaged(&session, &record)?;
        Ok(())
    }

    /// A damaged session with a file that another program holds for a moment is removed once the file is free.
    #[cfg(windows)]
    #[test]
    fn a_session_held_for_a_moment_is_removed() -> Result<(), Box<dyn std::error::Error>> {
        use std::os::windows::fs::OpenOptionsExt;

        /// `FILE_SHARE_READ`: others may read, and neither write nor delete.
        const SHARE_READ: u32 = 1;
        let root = tempfile::tempdir()?;
        let session = root.path().join("session");
        fs::create_dir_all(&session)?;
        let object = session.join("unit.o");
        fs::write(&object, "object")?;
        let holder = fs::OpenOptions::new().read(true).share_mode(SHARE_READ).open(&object)?;
        std::thread::scope(|scope| {
            scope.spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(100));
                drop(holder);
            });
            super::remove_session(&session)
        })?;
        assert!(!session.exists());
        Ok(())
    }
}
