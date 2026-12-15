//! Removable lifetime anchor for a reader registered under the store's lifecycle gate.
//!
//! RFC 043 covers native trait adoption. A source `Drop` is refused on a class and does not run on an adopted
//! newtype. Keep the lifetime adapter here until that boundary supports deterministic release in source.

use rustix::fs::{FlockOperation, flock};
use std::fs::{File, OpenOptions, remove_file, symlink_metadata};
use std::os::unix::fs::MetadataExt;
use std::sync::Arc;

/// Own an already-acquired shared reader lock and try to retire its name on the last local drop.
#[derive(Clone, Debug)]
pub struct RetiringReader {
    _resource: Arc<Reader>,
}

impl RetiringReader {
    /// Retain the reader and the existing lifecycle gate that serializes registrations on this name.
    pub fn new(file: File, entry: String, gate: String) -> Self {
        Self {
            _resource: Arc::new(Reader { file, entry, gate }),
        }
    }
}

/// Keep the registration and its cleanup coordination alive for as long as a reader retains it.
#[derive(Debug)]
struct Reader {
    file: File,
    entry: String,
    gate: String,
}

impl Drop for Reader {
    /// Remove the name only while registration is excluded and no other reader holds the descriptor.
    fn drop(&mut self) {
        let Ok(gate) = OpenOptions::new().read(true).write(true).open(&self.gate) else {
            return;
        };
        if flock(&gate, FlockOperation::NonBlockingLockExclusive).is_ok()
            && flock(&self.file, FlockOperation::NonBlockingLockExclusive).is_ok()
            && self.names_open_file()
        {
            // Collection retries unlinks after errors or contention. Closing the file still ends this interest.
            let _ = remove_file(&self.entry);
        }
    }
}

impl Reader {
    /// Check the pathname still selects this inode, even if the whole store was moved or replaced.
    fn names_open_file(&self) -> bool {
        let (Ok(open), Ok(named)) = (self.file.metadata(), symlink_metadata(&self.entry)) else {
            return false;
        };
        (open.dev(), open.ino()) == (named.dev(), named.ino())
    }
}
