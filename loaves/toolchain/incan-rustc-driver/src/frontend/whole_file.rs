//! Publishing one finished compiler file under the name its readers use.

use std::io::{self, Write};
use std::path::Path;

/// Replace the file at `path` with `frames`, one after another, in one step.
///
/// The bytes are written under a name that no other writer has, so two compiles that publish the same file at once each
/// write a whole one, and the later takes the name. The folder must exist. A failed publication leaves the earlier
/// file.
pub(super) fn publish(path: &Path, frames: impl IntoIterator<Item = Vec<u8>>) -> io::Result<()> {
    let folder = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "a file to publish has no folder"))?;
    let mut options = tempfile::Builder::new();
    // The published file keeps the mode of any new file, which the process's mask then narrows.
    #[cfg(unix)]
    options.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o666));
    let mut staged = options.prefix(".pending-").tempfile_in(folder)?;
    for frame in frames {
        staged.write_all(&frame)?;
    }
    crate::adapter::publish_staged(staged, path)
}

#[cfg(test)]
mod tests {
    use super::publish;
    use std::fs;

    /// Many publications of one name at once each succeed, a reader only ever finds one writer's whole bytes, and
    /// nothing else stays in the folder.
    #[test]
    fn publications_at_once_never_mix_their_bytes() -> Result<(), Box<dyn std::error::Error>> {
        const LENGTH: usize = 64 * 1024;
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("module.incnitems");
        publish(&path, [vec![b'a'; LENGTH]])?;
        std::thread::scope(|scope| -> Result<(), Box<dyn std::error::Error>> {
            let writers = [b'b', b'c', b'd', b'e'].map(|byte| {
                let path = &path;
                scope.spawn(move || {
                    (0..20).try_for_each(|_| publish(path, [vec![byte; LENGTH / 2], vec![byte; LENGTH / 2]]))
                })
            });
            for _ in 0..100 {
                let read = fs::read(&path)?;
                assert_eq!(read.len(), LENGTH);
                assert!(
                    read.iter().all(|byte| *byte == read[0]),
                    "two writers' bytes were mixed"
                );
            }
            for writer in writers {
                writer.join().map_err(|_| "a writer panicked")??;
            }
            Ok(())
        })?;
        assert_eq!(fs::read_dir(folder.path())?.count(), 1);
        Ok(())
    }

    /// A publication into a missing folder is refused, and the published file has the mode of any new file.
    #[test]
    fn a_published_file_is_an_ordinary_new_file() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        assert!(publish(&folder.path().join("missing/file"), [Vec::new()]).is_err());
        let (published, plain) = (folder.path().join("published"), folder.path().join("plain"));
        publish(&published, [b"one ".to_vec(), b"two".to_vec()])?;
        fs::write(&plain, "one two")?;
        assert_eq!(fs::read(&published)?, b"one two");
        assert_eq!(
            fs::metadata(&published)?.permissions(),
            fs::metadata(&plain)?.permissions()
        );
        Ok(())
    }
}
