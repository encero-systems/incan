//! The private note through which the compiler and its development linker tell each other about one link's objects.
//!
//! The linker reuses objects because the note says so, so it takes only the exact file the compiler issued, and only
//! while no other user can read or write it. A note that fails is an error, never a link without one.
//!
//! Also compiled into the development linker, so it uses only what both programs link.

use incan_platform_clock::only_owner_opens;
use internal_models_bindings::FileStatus;
use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;

use super::file_stamps::{file_name, open_unfollowed};

/// The start of every note's file name.
pub(crate) const NOTE_PREFIX: &str = ".incan-completed-objects-";

/// Open the note that the compiler issued under the file name `issued`, with what the open file is.
pub(crate) fn open(note: &Path, issued: &str, limit: u64) -> io::Result<(File, FileStatus)> {
    if !FileStatus::of_path(note, false)?.regular {
        return Err(refused(note, "it is not a regular file"));
    }
    let receipt = open_unfollowed(OpenOptions::new().read(true).write(true), note)?;
    let status = FileStatus::of_file(&receipt)?;
    if !status.regular || file_name(&status) != issued {
        return Err(refused(note, "another file took its place"));
    }
    if status.links != 1 {
        return Err(refused(note, "it has more than one name"));
    }
    if !only_owner_opens(&receipt)? {
        return Err(refused(note, "another user can read or write it"));
    }
    if status.size.cast_unsigned() > limit {
        return Err(refused(note, "it is too large"));
    }
    Ok((receipt, status))
}

/// A note this link does not trust, and why.
fn refused(note: &Path, reason: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            "the compiler's note of linked objects {} is refused: {reason}",
            note.display()
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::super::{COMPLETED_ARGUMENT, STORE_ARGUMENT, run};
    use super::{NOTE_PREFIX, file_name, open, open_unfollowed};
    use incan_platform_clock::create_private;
    use internal_models_bindings::FileStatus;
    use std::fs::{self, File, OpenOptions};
    use std::io::{self, Write};
    use std::path::Path;

    const CONTENT: &[u8] = b"the objects of one link";

    /// A private file with the usual content.
    fn private(path: &Path) -> io::Result<File> {
        let mut file = create_private(path.to_str().ok_or_else(|| io::Error::other("not Unicode"))?)?;
        file.write_all(CONTENT)?;
        Ok(file)
    }

    /// A file with the usual content that other users can read.
    fn shared(path: &Path) -> io::Result<File> {
        fs::write(path, CONTENT)?;
        #[cfg(unix)]
        fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o644))?;
        open_unfollowed(OpenOptions::new().read(true), path)
    }

    /// Why the linker refuses `note` when it was issued as `issued`.
    fn refusal(note: &Path, issued: &File) -> Result<String, Box<dyn std::error::Error>> {
        let error = open(note, &file_name(&FileStatus::of_file(issued)?), 1024)
            .err()
            .ok_or("the note was accepted")?;
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        Ok(error.to_string())
    }

    /// The very file that was issued is refused once another user can read or write it, when it is too large, or when
    /// it has a second name.
    #[test]
    fn a_note_that_others_can_reach_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let note = folder.path().join("note");
        let issued = shared(&note)?;
        assert!(refusal(&note, &issued)?.ends_with("another user can read or write it"));

        let note = folder.path().join("private");
        let issued = private(&note)?;
        let name = file_name(&FileStatus::of_file(&issued)?);
        assert!(open(&note, &name, 1024).is_ok());
        assert!(open(&note, &name, 1).is_err());
        fs::hard_link(&note, folder.path().join("second"))?;
        assert!(refusal(&note, &issued)?.ends_with("it has more than one name"));
        Ok(())
    }

    /// A link that names a refused note ends with the reason and starts no linker.
    #[test]
    fn a_link_with_a_refused_note_does_not_run() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let note = folder.path().join(format!("{NOTE_PREFIX}1"));
        let issued = file_name(&FileStatus::of_file(&shared(&note)?)?);
        let output = folder.path().join("program").display().to_string();
        let mut arguments = vec![
            format!("{STORE_ARGUMENT}{}", folder.path().display()),
            format!("{COMPLETED_ARGUMENT}{issued}:{}", note.display()),
        ];
        match cfg!(windows) {
            true => arguments.push(format!("/OUT:{output}")),
            false => arguments.extend(["-o".to_owned(), output]),
        }
        let refused = run(&arguments).err().ok_or("the link ran")?;
        assert!(
            refused.to_string().ends_with("another user can read or write it"),
            "{refused}"
        );
        Ok(())
    }

    /// Another file under the note's name is refused, though its size and its number of names are the same, and
    /// whether or not it is private.
    #[test]
    fn a_file_swapped_in_for_the_note_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let (note, other) = (folder.path().join("note"), folder.path().join("other"));
        let issued = private(&note)?;
        for make in [private, shared] {
            let replacement = FileStatus::of_file(&make(&other)?)?;
            let original = FileStatus::of_file(&issued)?;
            assert_eq!((replacement.size, replacement.links), (original.size, 1));
            fs::rename(&other, &note)?;
            assert!(refusal(&note, &issued)?.ends_with("another file took its place"));
        }
        Ok(())
    }

    /// One right of the group or of other users on the note, whichever, ends the link with the reason.
    #[cfg(unix)]
    #[test]
    fn a_note_with_one_shared_right_ends_the_link() -> Result<(), Box<dyn std::error::Error>> {
        use std::os::unix::fs::PermissionsExt;

        for mode in [0o640, 0o620, 0o610, 0o604, 0o602, 0o601] {
            let folder = tempfile::tempdir()?;
            let note = folder.path().join(format!("{NOTE_PREFIX}1"));
            let issued = file_name(&FileStatus::of_file(&private(&note)?)?);
            fs::set_permissions(&note, fs::Permissions::from_mode(mode))?;
            let arguments = [
                format!("{STORE_ARGUMENT}{}", folder.path().display()),
                format!("{COMPLETED_ARGUMENT}{issued}:{}", note.display()),
                "-o".to_owned(),
                folder.path().join("program").display().to_string(),
            ];
            let refused = run(&arguments).err().ok_or("the link ran")?;
            assert!(
                refused.to_string().ends_with("another user can read or write it"),
                "{mode:o}: {refused}"
            );
        }
        Ok(())
    }
}
