//! Reads at a position of an open file, on every host.

use std::fs::File;
use std::io;

/// Fill `bytes` from `offset` of `file`. A file that ends earlier is an [`io::ErrorKind::UnexpectedEof`] error.
///
/// Only the position given counts, so several readers can share one handle.
#[cfg(unix)]
pub(crate) fn read_exact_at(file: &File, bytes: &mut [u8], offset: u64) -> io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(file, bytes, offset)
}

/// Fill `bytes` from `offset` of `file`. A file that ends earlier is an [`io::ErrorKind::UnexpectedEof`] error.
///
/// Only the position given counts, so several readers can share one handle. The read moves the handle's own position,
/// so a handle read here must not also be read or written at its own position; one opened to append may be written,
/// because an append always goes to the end.
#[cfg(windows)]
pub(crate) fn read_exact_at(file: &File, mut bytes: &mut [u8], mut offset: u64) -> io::Result<()> {
    while !bytes.is_empty() {
        let read = match std::os::windows::fs::FileExt::seek_read(file, bytes, offset) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        bytes = &mut bytes[read..];
        offset += u64::try_from(read).map_err(io::Error::other)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs::{self, File, OpenOptions};
    use std::io::{self, Write};
    use std::path::PathBuf;

    use super::read_exact_at;

    /// A file of one test, removed when the test ends.
    struct Scratch(PathBuf);

    impl Scratch {
        /// The path of a file named for `name` and this process.
        fn new(name: &str) -> Self {
            Self(std::env::temp_dir().join(format!("incan-positioned-read-{name}-{}", std::process::id())))
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    /// The `length` bytes at `offset` of `file`.
    fn at(file: &File, offset: u64, length: usize) -> io::Result<Vec<u8>> {
        let mut bytes = vec![0; length];
        read_exact_at(file, &mut bytes, offset)?;
        Ok(bytes)
    }

    /// Payloads appended after a read still go to the end, and every payload reads back from its own place, through
    /// the writing handle and through a second one.
    #[test]
    fn appends_and_positioned_reads_share_one_handle() -> io::Result<()> {
        let scratch = Scratch::new("append");
        let mut file = OpenOptions::new()
            .create_new(true)
            .read(true)
            .append(true)
            .open(&scratch.0)?;
        file.write_all(b"first")?;
        assert_eq!(at(&file, 0, 2)?, b"fi");
        file.write_all(b"second")?;
        assert_eq!(at(&file, 5, 6)?, b"second");
        assert_eq!(at(&file, 0, 5)?, b"first");
        assert_eq!(at(&File::open(&scratch.0)?, 3, 4)?, b"stse");
        assert_eq!(fs::read(&scratch.0)?, b"firstsecond");
        Ok(())
    }

    /// A read past the end is refused whether it starts inside the file or behind it; an empty read is not.
    #[test]
    fn a_read_past_the_end_is_refused() -> io::Result<()> {
        let scratch = Scratch::new("end");
        fs::write(&scratch.0, b"four")?;
        let file = File::open(&scratch.0)?;
        for offset in [2, 4, 9] {
            let kind = at(&file, offset, 3).map_err(|error| error.kind());
            assert_eq!(kind, Err(io::ErrorKind::UnexpectedEof), "at {offset}");
        }
        assert_eq!(at(&file, 4, 0)?, b"");
        Ok(())
    }
}
