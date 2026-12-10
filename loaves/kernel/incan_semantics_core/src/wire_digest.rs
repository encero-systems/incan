//! Digests of exact serialized bytes, including any source positions the codec writes.

use std::io::{self, Write};

use serde::Serialize;
use sha2::{Digest, Sha256};

/// Count and fingerprint the byte prefixes an existing writer accepts.
pub struct WireDigest<W> {
    writer: W,
    bytes: usize,
    sha256: Sha256,
}

impl<W> WireDigest<W> {
    /// Begin observing exact writes forwarded to the destination.
    pub fn new(writer: W) -> Self {
        Self {
            writer,
            bytes: 0,
            sha256: Sha256::new(),
        }
    }

    /// Return the count and hash of accepted bytes after the caller has flushed the stream.
    pub fn finish(self) -> (usize, [u8; 32]) {
        (self.bytes, self.sha256.finalize().into())
    }
}

impl<W: Write> Write for WireDigest<W> {
    /// Hash the accepted prefix when the underlying writer makes a partial write.
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let accepted = self.writer.write(bytes)?;
        self.sha256.update(&bytes[..accepted]);
        self.bytes = self
            .bytes
            .checked_add(accepted)
            .ok_or_else(|| io::Error::other("serialized byte count exceeds this host's address space"))?;
        Ok(accepted)
    }

    /// Forward storage errors before the caller admits a finished digest.
    fn flush(&mut self) -> io::Result<()> {
        self.writer.flush()
    }
}

/// Fingerprint postcard's exact byte stream without retaining a serialized copy of the value.
pub fn postcard_wire_digest<T: Serialize>(value: &T) -> Result<(usize, [u8; 32]), String> {
    let writer = postcard::to_io(value, WireDigest::new(io::sink())).map_err(|error| error.to_string())?;
    Ok(writer.finish())
}
