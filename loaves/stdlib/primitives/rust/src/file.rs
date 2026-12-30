//! Concrete host-file operations for checked Incan ownership boundaries.
//!
//! This adapter is removable #2500 debt. The Incan compiler does not yet admit native results that pass through the
//! borrowed adapters returned by `Read::by_ref` and `Read::take` inside an explicit-input body. Keeping the concrete
//! `Read` and `Write` calls here leaves the public resource surface in Incan while #2500 learns to prove that body.

use std::fs::{File as RustFile, OpenOptions};
use std::io::{self, Error, ErrorKind, Read, Seek, SeekFrom, Write};

pub use crate::pipes::pipe_files;

/// An owned host file that preserves I/O error kinds across the Incan boundary.
///
/// Rust drops the file when its Incan owner leaves scope.
#[derive(Debug)]
pub struct File {
    inner: RustFile,
    /// The handle was opened to write or append, so it can have something to synchronize.
    writes: bool,
}

impl File {
    /// Take over a file that Rust code opened, such as one end of [`pipe_files`]. `writes` says whether the handle was
    /// opened to write or append; a file does not tell, and it decides what a synchronizing call does on Windows.
    pub fn from_std(file: RustFile, writes: bool) -> Self {
        Self { inner: file, writes }
    }

    /// Open an owned read-only handle.
    pub fn open_read_native(path: &str) -> io::Result<Self> {
        RustFile::open(path).map(|inner| Self { inner, writes: false })
    }

    /// Open an owned handle from explicit host flags without applying higher-level mode policy.
    ///
    /// With `creating` or `creating_new`, a name that Windows would silently change is refused
    /// ([`check_new_name`](crate::path_spelling::check_new_name)).
    pub fn open_options_native(
        path: &str,
        readable: bool,
        writable: bool,
        appendable: bool,
        truncating: bool,
        creating: bool,
        creating_new: bool,
    ) -> io::Result<Self> {
        if creating || creating_new {
            crate::path_spelling::check_new_name(path.as_ref())?;
        }
        let mut options = OpenOptions::new();
        options
            .read(readable)
            .write(writable)
            .append(appendable)
            .truncate(truncating)
            .create(creating)
            .create_new(creating_new);
        options.open(path).map(|inner| Self {
            inner,
            writes: writable || appendable,
        })
    }

    /// Read at most `max_bytes`, allowing a short read and returning an empty vector at EOF.
    ///
    /// A nonpositive bound returns `InvalidInput` without moving the cursor.
    pub fn read_chunk_native(&mut self, max_bytes: i64) -> io::Result<Vec<u8>> {
        let limit = u64::try_from(max_bytes)
            .ok()
            .filter(|value| *value > 0)
            .ok_or_else(|| Error::new(ErrorKind::InvalidInput, "max_bytes must be greater than zero"))?;
        let mut chunk = Vec::new();
        Read::by_ref(&mut self.inner).take(limit).read_to_end(&mut chunk)?;
        Ok(chunk)
    }

    /// Read every remaining byte from the current cursor.
    pub fn read_remaining_native(&mut self) -> io::Result<Vec<u8>> {
        let mut data = Vec::new();
        self.inner.read_to_end(&mut data)?;
        Ok(data)
    }

    /// Write every byte and return the accepted byte count.
    pub fn write_all_native(&mut self, data: &[u8]) -> io::Result<i64> {
        self.inner.write_all(data)?;
        i64::try_from(data.len()).map_err(|_| Error::other("written byte count exceeds the supported range"))
    }

    /// Return the current byte cursor position.
    pub fn tell_native(&mut self) -> io::Result<i64> {
        let position = self.inner.stream_position()?;
        i64::try_from(position).map_err(|_| Error::other("file position exceeds the supported range"))
    }

    /// Move the cursor relative to the start, current position or end and return its new position.
    ///
    /// A negative offset from the start returns `InvalidInput` without moving the cursor.
    pub fn seek_native(&mut self, offset: i64, whence: i64) -> io::Result<i64> {
        let position = if whence == 0 {
            let absolute = u64::try_from(offset)
                .map_err(|_| Error::new(ErrorKind::InvalidInput, "absolute seek offset must not be negative"))?;
            SeekFrom::Start(absolute)
        } else if whence == 1 {
            SeekFrom::Current(offset)
        } else {
            SeekFrom::End(offset)
        };
        let next = self.inner.seek(position)?;
        i64::try_from(next).map_err(|_| Error::other("file position exceeds the supported range"))
    }

    /// Flush buffered writes to the host handle.
    pub fn flush_native(&mut self) -> io::Result<()> {
        self.inner.flush()
    }

    /// Ask the host to synchronize file data and metadata to durable storage.
    ///
    /// A handle opened only to read has written nothing, so this succeeds. On Unix the host still synchronizes what
    /// others wrote to the file; Windows does not let such a handle do that, and nothing is synchronized there.
    pub fn sync_native(&mut self) -> io::Result<()> {
        if self.nothing_to_sync() {
            return Ok(());
        }
        self.inner.sync_all()
    }

    /// Ask the host to synchronize file data without requiring all metadata, under the rules of
    /// [`File::sync_native`] for a handle opened only to read.
    pub fn sync_data_native(&mut self) -> io::Result<()> {
        if self.nothing_to_sync() {
            return Ok(());
        }
        self.inner.sync_data()
    }

    /// Whether this is a Windows handle opened only to read, which Windows refuses to flush.
    fn nothing_to_sync(&self) -> bool {
        cfg!(windows) && !self.writes
    }

    // The stage seed's standard modules call these with a text error; a seed compiles its own modules against the
    // candidate's facets, so they stay until the seed's modules call the `_native` forms.

    /// Open an owned read-only handle, with the host error as text.
    pub fn open_read(path: &str) -> Result<Self, String> {
        Self::open_read_native(path).map_err(|error| error.to_string())
    }

    /// Open an owned handle from explicit host flags, with the host error as text.
    pub fn open_options(
        path: &str,
        readable: bool,
        writable: bool,
        appendable: bool,
        truncating: bool,
        creating: bool,
        creating_new: bool,
    ) -> Result<Self, String> {
        Self::open_options_native(path, readable, writable, appendable, truncating, creating, creating_new)
            .map_err(|error| error.to_string())
    }

    /// Read at most `max_bytes`, with the host error as text.
    pub fn read_chunk(&mut self, max_bytes: i64) -> Result<Vec<u8>, String> {
        self.read_chunk_native(max_bytes).map_err(|error| error.to_string())
    }

    /// Read every remaining byte, with the host error as text.
    pub fn read_remaining(&mut self) -> Result<Vec<u8>, String> {
        self.read_remaining_native().map_err(|error| error.to_string())
    }

    /// Write every byte, with the host error as text.
    pub fn write_all(&mut self, data: &[u8]) -> Result<i64, String> {
        self.write_all_native(data).map_err(|error| error.to_string())
    }

    /// Return the cursor position, with the host error as text.
    pub fn tell(&mut self) -> Result<i64, String> {
        self.tell_native().map_err(|error| error.to_string())
    }

    /// Move the cursor, with the host error as text.
    pub fn seek(&mut self, offset: i64, whence: i64) -> Result<i64, String> {
        self.seek_native(offset, whence).map_err(|error| error.to_string())
    }

    /// Flush buffered writes, with the host error as text.
    pub fn flush(&mut self) -> Result<(), String> {
        self.flush_native().map_err(|error| error.to_string())
    }

    /// Synchronize data and metadata, with the host error as text.
    pub fn sync(&mut self) -> Result<(), String> {
        self.sync_native().map_err(|error| error.to_string())
    }

    /// Synchronize data, with the host error as text.
    pub fn sync_data(&mut self) -> Result<(), String> {
        self.sync_data_native().map_err(|error| error.to_string())
    }
}

impl Read for File {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        self.inner.read(buffer)
    }
}

impl Write for File {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.inner.write(data)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::File;
    use incan_stdlib_tempfile::tempdir;
    use std::fs;
    use std::io::ErrorKind;

    /// A file made from the read end of a pipe reads what the write end received, then the end.
    #[test]
    fn a_pipe_end_reads_as_a_file() -> Result<(), Box<dyn std::error::Error>> {
        let (reader, writer) = super::pipe_files()?;
        let (mut reader, mut writer) = (File::from_std(reader, false), File::from_std(writer, true));
        writer.write_all(b"abcdef")?;
        drop(writer);
        assert_eq!(reader.read_chunk(4)?, b"abcd");
        assert_eq!(reader.read_chunk(4)?, b"ef");
        assert_eq!(reader.read_chunk(4)?, b"");
        Ok(())
    }

    /// Bounded reads permit short final chunks, report EOF and keep independent cursors.
    #[test]
    fn bounded_reads_and_independent_cursors() -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempdir()?;
        let path = directory.path().join("source.incn");
        fs::write(&path, b"abcdefg")?;
        let text = path.to_str().ok_or("test path is not UTF-8")?;
        let mut first = File::open_read(text)?;
        let mut second = File::open_read(text)?;
        assert_eq!(first.read_chunk(3)?, b"abc");
        assert_eq!(first.read_chunk(8)?, b"defg");
        assert_eq!(first.read_chunk(1)?, b"");
        assert_eq!(second.read_chunk(1)?, b"a");
        Ok(())
    }

    /// Both synchronizing calls succeed on a handle opened only to read, to write or to append.
    #[test]
    fn every_kind_of_handle_can_be_synchronized() -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempdir()?;
        let path = directory.path().join("synchronized.bin");
        fs::write(&path, b"x")?;
        let text = path.to_str().ok_or("test path is not UTF-8")?;
        for mut file in [
            File::open_read_native(text)?,
            File::open_options_native(text, true, false, false, false, false, false)?,
            File::open_options_native(text, false, true, false, false, false, false)?,
            File::open_options_native(text, false, false, true, false, false, false)?,
        ] {
            file.sync_native()?;
            file.sync_data_native()?;
        }
        Ok(())
    }

    /// Write, seek and remaining-read operations share one owned host cursor.
    #[test]
    fn writes_seek_and_read_remaining() -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempdir()?;
        let path = directory.path().join("resource.bin");
        let text = path.to_str().ok_or("test path is not UTF-8")?;
        let missing = File::open_read_native(text).err().ok_or("missing file opened")?;
        assert_eq!(missing.kind(), ErrorKind::NotFound);
        let mut file = File::open_options(text, true, true, false, true, true, false)?;
        assert_eq!(file.write_all(b"payload")?, 7);
        let invalid = file
            .seek_native(-1, 0)
            .err()
            .ok_or("negative absolute seek succeeded")?;
        assert_eq!(invalid.kind(), ErrorKind::InvalidInput);
        assert_eq!(file.tell()?, 7);
        assert_eq!(file.seek(0, 0)?, 0);
        assert_eq!(file.read_remaining()?, b"payload");
        file.flush()?;
        Ok(())
    }
}
