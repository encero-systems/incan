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
    /// The creation time recorded for the file; 0 and omitted where the filesystem records none.
    #[serde(default, skip_serializing_if = "is_unset")]
    pub created: i64,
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
    /// The creation time recorded for the file; 0 and omitted where the filesystem records none.
    #[serde(default, skip_serializing_if = "is_unset")]
    pub created: i64,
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
            created: status.created,
            length: status.size.cast_unsigned(),
            modified: (status.modified_seconds, status.modified_nanos),
        }
    }

    /// Whether an observation is the recorded file; its size and times may have changed.
    pub(crate) fn names(&self, status: &FileStatus) -> bool {
        (self.device, self.inode, self.inode_high, self.created)
            == (
                status.volume.cast_unsigned(),
                status.file_id.cast_unsigned(),
                status.file_id_high.cast_unsigned(),
                status.created,
            )
    }
}

impl CompletedObject {
    /// Whether this object is the file an earlier link recorded, with the size and contents time it had then.
    pub(crate) fn continues(&self, prior: &PreviousObject) -> bool {
        (self.device, self.inode, self.inode_high, self.created)
            == (prior.device, prior.inode, prior.inode_high, prior.created)
            && self.length == prior.length
            && self.modified == prior.modified
    }

    /// Whether an observation is the completed object's file with the size and contents time it was completed with.
    pub(crate) fn describes(&self, status: &FileStatus) -> bool {
        (
            (self.device, self.inode, self.inode_high, self.created),
            self.length,
            self.modified,
        ) == (
            (
                status.volume.cast_unsigned(),
                status.file_id.cast_unsigned(),
                status.file_id_high.cast_unsigned(),
                status.created,
            ),
            status.size.cast_unsigned(),
            (status.modified_seconds, status.modified_nanos),
        )
    }
}

/// Keeps the creation time out of a record on a host that has none, so a record reads as it always did.
fn is_unset(created: &i64) -> bool {
    *created == 0
}

/// Keeps the high half of a file id out of a record where it is 0, so a record reads as it always did.
fn is_zero(high: &u64) -> bool {
    *high == 0
}

#[cfg(test)]
mod tests {
    use super::super::file_stamps::{file_name, file_object};
    use super::{CompletedObject, FileStatus, PreviousObject};
    use std::path::PathBuf;

    /// The record a compile makes of the object `status` observed.
    fn completed(status: &FileStatus) -> CompletedObject {
        CompletedObject {
            group: "regular".into(),
            source: PathBuf::from("regular.o"),
            source_identity: String::new(),
            cached_source: None,
            same_cache_file: true,
            saved_name: "regular.o".into(),
            device: status.volume.cast_unsigned(),
            inode: status.file_id.cast_unsigned(),
            inode_high: status.file_id_high.cast_unsigned(),
            created: status.created,
            length: status.size.cast_unsigned(),
            modified: (status.modified_seconds, status.modified_nanos),
        }
    }

    /// A file with the id, the size and the write time of a recorded one, and another creation time, is not the
    /// recorded one: neither for a record, also after it was written and read, nor by the name of an issued note.
    #[test]
    fn a_record_does_not_take_a_file_with_a_reused_id() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("regular.o");
        std::fs::write(&path, "object")?;
        let first = FileStatus::of_path(&path, false)?;
        let later = FileStatus {
            created: first.created + 1,
            ..first
        };
        let prior = PreviousObject::observed("regular.o".into(), path, &first);
        let prior: PreviousObject = serde_json::from_str(&serde_json::to_string(&prior)?)?;
        assert!(prior.names(&first) && !prior.names(&later));
        assert!(completed(&first).describes(&first) && !completed(&first).describes(&later));
        assert!(completed(&first).continues(&prior) && !completed(&later).continues(&prior));
        assert_ne!(file_name(&first), file_name(&later));
        // Earlier records omit creation time; the existing default reads them as zero, never as the new file.
        let legacy = PreviousObject::observed(
            "regular.o".into(),
            PathBuf::from("regular.o"),
            &FileStatus { created: 0, ..first },
        );
        let legacy: PreviousObject = serde_json::from_str(&serde_json::to_string(&legacy)?)?;
        assert!(!legacy.names(&later));
        assert!(!completed(&later).continues(&legacy));
        assert_eq!(
            file_object(&FileStatus {
                file_id: -7,
                file_id_high: -1,
                created: 42,
                ..first
            }),
            "-7+-1@42"
        );
        // The linker splits the note's name at colons, so the object part has none.
        assert_eq!(file_object(&later).matches(':').count(), 0);
        Ok(())
    }
}
