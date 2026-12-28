//! Bounded reads of native startup metadata. Each reader owns one file handle for its inspection.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

/// One open native file. Every read is checked against the selected file or universal slice before allocation.
pub(super) struct NativeFile {
    file: File,
    /// File length observed on opening; a later short read still refuses the launch.
    pub(super) size: u64,
}

impl NativeFile {
    /// Open once and retain the length against which all metadata ranges are checked.
    pub(super) fn open(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let size = file.metadata()?.len();
        Ok(Self { file, size })
    }

    /// Check a range without wrapping its end or accepting a range beyond its owning region.
    pub(super) fn range(offset: u64, size: u64, end: u64) -> io::Result<u64> {
        offset
            .checked_add(size)
            .filter(|limit| *limit <= end)
            .ok_or_else(invalid)
    }

    /// Read one fixed-size header within its owning region.
    pub(super) fn header<const N: usize>(&mut self, offset: u64, end: u64) -> io::Result<[u8; N]> {
        Self::range(offset, u64::try_from(N).map_err(io::Error::other)?, end.min(self.size))?;
        let mut bytes = [0; N];
        self.file.seek(SeekFrom::Start(offset))?;
        self.file.read_exact(&mut bytes)?;
        Ok(bytes)
    }

    /// Read a NUL-terminated Unicode string of at most 4,096 bytes, never its entire string table.
    /// A terminator beyond that bound refuses before further bytes are allocated or read.
    pub(super) fn string(&mut self, offset: u64, end: u64) -> io::Result<String> {
        Self::range(0, end, self.size)?;
        Self::range(offset, 1, end)?;
        self.file.seek(SeekFrom::Start(offset))?;
        let limit = end.min(offset.saturating_add(4097));
        let mut position = offset;
        let mut bytes = Vec::new();
        while position < limit {
            let count = usize::try_from((limit - position).min(256)).map_err(io::Error::other)?;
            let mut chunk = [0; 256];
            self.file.read_exact(&mut chunk[..count])?;
            if let Some(length) = chunk[..count].iter().position(|byte| *byte == 0) {
                bytes.extend_from_slice(&chunk[..length]);
                return String::from_utf8(bytes).map_err(|_| invalid());
            }
            bytes.extend_from_slice(&chunk[..count]);
            position += u64::try_from(count).map_err(io::Error::other)?;
        }
        Err(invalid())
    }
}

/// Malformed or out-of-file native metadata cannot authorize a contained launch.
pub(super) fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid native startup metadata range or string",
    )
}

/// Decode a little-endian 64-bit native metadata field.
pub(super) fn le64(bytes: &[u8]) -> io::Result<u64> {
    Ok(u64::from_le_bytes(bytes.try_into().map_err(|_| invalid())?))
}

/// Decode a little-endian 32-bit native metadata field.
pub(super) fn le32(bytes: &[u8]) -> io::Result<u32> {
    Ok(u32::from_le_bytes(bytes.try_into().map_err(|_| invalid())?))
}
