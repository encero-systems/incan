//! What the compiler tells its development linker about the objects it completed, and what the linker answers.
//!
//! Also compiled into the development linker, so it uses only what both programs link.

use internal_models_bindings::FileStatus;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// A regular object assigned by the actual completed backend, with its independent cache-source outcome.
#[derive(Deserialize, Serialize)]
pub(crate) struct CompletedObject {
    pub group: String,
    pub source: PathBuf,
    pub source_identity: String,
    pub cached_source: Option<PathBuf>,
    pub same_cache_file: bool,
    pub saved_name: String,
    pub device: u64,
    pub inode: u64,
    /// The high half of a 128-bit Windows file id; 0 and not written on every other host.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub inode_high: u64,
    pub length: u64,
    pub modified: (i64, i64),
}

/// The completed objects and finalized rustc session of this one ordinary link.
#[derive(Deserialize, Serialize)]
pub(crate) struct CompletedObjects {
    pub finalized: PathBuf,
    pub entries: Vec<CompletedObject>,
    pub previous: BTreeMap<String, PreviousObject>,
}

/// A selected earlier product admitted under the holder before rustc opens that generation.
#[derive(Deserialize, Serialize)]
pub(crate) struct PreviousObject {
    pub saved_name: String,
    pub selected: PathBuf,
    pub device: u64,
    pub inode: u64,
    /// The high half of a 128-bit Windows file id; 0 and not written on every other host.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub inode_high: u64,
    pub length: u64,
    pub modified: (i64, i64),
}

/// The regular object's identity and selected content path returned by the one real successful link.
#[derive(Deserialize, Serialize)]
pub(crate) struct LinkedObject {
    pub completed: CompletedObject,
    pub selected: PathBuf,
}

/// The regular inputs resolved by this invocation, returned only after the ordinary link succeeds.
#[derive(Deserialize, Serialize)]
pub(crate) struct LinkedObjects {
    pub finalized: PathBuf,
    pub entries: Vec<LinkedObject>,
}

impl PreviousObject {
    /// Record one observed slot under the content path selected for it.
    pub(crate) fn observed(saved_name: String, selected: PathBuf, status: &FileStatus) -> Self {
        Self {
            saved_name,
            selected,
            device: status.volume.cast_unsigned(),
            inode: status.file_id.cast_unsigned(),
            inode_high: status.file_id_high.cast_unsigned(),
            length: status.size.cast_unsigned(),
            modified: (status.modified_seconds, status.modified_nanos),
        }
    }

    /// Whether an observation is the recorded file; its size and times may have changed.
    pub(crate) fn names(&self, status: &FileStatus) -> bool {
        (self.device, self.inode, self.inode_high)
            == (
                status.volume.cast_unsigned(),
                status.file_id.cast_unsigned(),
                status.file_id_high.cast_unsigned(),
            )
    }
}

impl CompletedObject {
    /// Whether an observation is the completed object's file with the size and contents time it was completed with.
    pub(crate) fn describes(&self, status: &FileStatus) -> bool {
        (self.device, self.inode, self.inode_high, self.length, self.modified)
            == (
                status.volume.cast_unsigned(),
                status.file_id.cast_unsigned(),
                status.file_id_high.cast_unsigned(),
                status.size.cast_unsigned(),
                (status.modified_seconds, status.modified_nanos),
            )
    }
}

/// Keeps the high half of a file id out of a record where it is 0, so a record reads as it always did.
fn is_zero(high: &u64) -> bool {
    *high == 0
}
