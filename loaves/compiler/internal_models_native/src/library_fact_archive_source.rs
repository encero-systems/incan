//! Where a fact set's bytes are read from, and the reads every source shares: the directory at its tail and the byte
//! ranges the directory selects.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use super::{INDEX_LENGTH_BYTES, MAX_INDEX_BYTES, invalid};

/// Where a fact set's bytes are read from: its published file, or a publication a compiler holds in memory for the
/// unit it is compiling. Both are decoded and verified the same way; only a file's directory check is kept for its
/// generation.
#[derive(Debug)]
pub(super) enum RecordSource {
    File(File),
    Memory(io::Cursor<Vec<u8>>),
}

impl Read for RecordSource {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::File(file) => file.read(buffer),
            Self::Memory(bytes) => bytes.read(buffer),
        }
    }
}

impl Seek for RecordSource {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        match self {
            Self::File(file) => file.seek(position),
            Self::Memory(bytes) => bytes.seek(position),
        }
    }
}

/// Read the directory at the tail of a fact set of `size` bytes: where it starts, its bytes and the footer after it.
pub(super) fn read_directory(
    source: &mut (impl Read + Seek),
    size: u64,
    path: &Path,
) -> Result<(u64, Vec<u8>, [u8; 8]), String> {
    let read = |error: io::Error| invalid(path, &error.to_string());
    let end = size
        .checked_sub(INDEX_LENGTH_BYTES)
        .ok_or_else(|| invalid(path, "missing index"))?;
    source.seek(SeekFrom::Start(end)).map_err(read)?;
    let mut footer = [0; 8];
    source.read_exact(&mut footer).map_err(read)?;
    let length = u64::from_le_bytes(footer);
    let start = end
        .checked_sub(length)
        .filter(|_| length <= MAX_INDEX_BYTES)
        .ok_or_else(|| invalid(path, "invalid index extent"))?;
    let bytes = read_range(source, start, length, &[]).map_err(read)?;
    Ok((start, bytes, footer))
}

/// Read a validated byte range, placing it directly after its shared prefix in the logical row's buffer.
pub(super) fn read_range(file: &mut (impl Read + Seek), start: u64, length: u64, prefix: &[u8]) -> io::Result<Vec<u8>> {
    file.seek(SeekFrom::Start(start))?;
    read_payload(file, length, prefix)
}

/// Read the next physical payload, preserving any reconstructed prefix outside the transport bytes.
pub(super) fn read_payload(file: &mut impl Read, length: u64, prefix: &[u8]) -> io::Result<Vec<u8>> {
    let length = usize::try_from(length).map_err(io::Error::other)?;
    let length = length
        .checked_add(prefix.len())
        .ok_or_else(|| io::Error::other("record size overflow"))?;
    let mut bytes = vec![0; length];
    bytes[..prefix.len()].copy_from_slice(prefix);
    file.read_exact(&mut bytes[prefix.len()..])?;
    Ok(bytes)
}
