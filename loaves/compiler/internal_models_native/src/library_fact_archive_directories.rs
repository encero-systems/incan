//! Directory digests this process has computed, each bound to the fact-set file generation its bytes came from.
//!
//! A process opens the same installed fact set from several readers. The directory bytes are still read and decoded
//! on every open; their SHA-256 is computed once per file generation. A result is bound to the fact-set path and to
//! the opened file's stamp (volume, file id, size, modification and change times), observed through the open handle
//! before the read and again after it, on Unix and on Windows alike. Any write to the file changes its change time,
//! so a rewritten or replaced file, or another path, is hashed again; the entry for a path is replaced by its newer
//! generation. Nothing is written to disk.

use std::collections::HashMap;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use sha2::{Digest, Sha256};

/// One file generation, observed through an open handle: its identity, size and change times.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct FileStamp(crate::FileStatus);

impl FileStamp {
    /// Observe the open file on every host; `None` is kept for a caller that has no generation to bind to.
    pub(super) fn observe(file: &File) -> io::Result<Option<Self>> {
        crate::FileStatus::of_file(file).map(|status| Some(Self(status)))
    }
}

/// The last directory digest per fact-set path, with the generation and directory extent it was computed from.
static DIGESTS: LazyLock<Mutex<HashMap<PathBuf, (FileStamp, u64, String)>>> = LazyLock::new(Default::default);

/// The digest recorded for `path` at exactly this generation and directory offset, if any.
fn recorded(path: &Path, stamp: Option<FileStamp>, start: u64) -> Option<String> {
    let stamp = stamp?;
    let digests = DIGESTS.lock().ok()?;
    let (known, offset, digest) = digests.get(path)?;
    (*known == stamp && *offset == start).then(|| digest.clone())
}

/// Record the digest of the bytes read between two equal observations of one generation.
pub(super) fn record(path: &Path, stamp: Option<FileStamp>, start: u64, digest: &str) {
    if let (Some(stamp), Ok(mut digests)) = (stamp, DIGESTS.lock()) {
        digests.insert(path.to_path_buf(), (stamp, start, digest.to_owned()));
    }
}

/// The digest of the directory `bytes` read at offset `start` between the file observations `before` and `after`.
pub(super) fn directory_digest(
    path: &Path,
    before: Option<FileStamp>,
    after: Option<FileStamp>,
    start: u64,
    bytes: &[u8],
) -> String {
    let settled = before.filter(|stamp| after == Some(*stamp));
    if let Some(digest) = recorded(path, settled, start) {
        return digest;
    }
    let digest = format!("{:x}", Sha256::digest(bytes));
    record(path, settled, start, &digest);
    digest
}
