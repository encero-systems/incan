//! What the compiler tells its development linker about the objects it completed, and what the linker answers.
//!
//! Also compiled into the development linker, so it uses only what both programs link.

use internal_models_bindings::FileStatus;
use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;

/// A regular object assigned by the actual completed backend, with its independent cache-source outcome.
pub(crate) struct CompletedObject {
    pub group: String,
    pub source: PathBuf,
    pub source_identity: String,
    pub cached_source: Option<PathBuf>,
    pub same_cache_file: bool,
    pub saved_name: String,
    pub device: u64,
    pub inode: u64,
    /// The high half of a 128-bit Windows file id; zero on other hosts.
    pub inode_high: u64,
    /// The creation time recorded for the file; zero where the filesystem records none.
    pub created: i64,
    pub length: u64,
    pub modified: (i64, i64),
}

/// The completed objects and finalized rustc session of this one ordinary link.
pub(crate) struct CompletedObjects {
    pub finalized: PathBuf,
    pub entries: Vec<CompletedObject>,
    pub previous: BTreeMap<String, PreviousObject>,
}

/// A selected earlier product admitted under the holder before rustc opens that generation.
pub(crate) struct PreviousObject {
    pub saved_name: String,
    pub selected: PathBuf,
    pub device: u64,
    pub inode: u64,
    /// The high half of a 128-bit Windows file id; zero on other hosts.
    pub inode_high: u64,
    /// The creation time recorded for the file; zero where the filesystem records none.
    pub created: i64,
    pub length: u64,
    pub modified: (i64, i64),
}

/// The regular object's identity and selected content path returned by the one real successful link.
pub(crate) struct LinkedObject {
    pub completed: CompletedObject,
    pub selected: PathBuf,
}

/// The regular inputs resolved by this invocation, returned only after the ordinary link succeeds.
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

/// Preserve the exact native path at the shared Incan model boundary.
fn record_path(path: PathBuf) -> io::Result<String> {
    path.into_os_string()
        .into_string()
        .map_err(|_| invalid_record("native link path is not UTF-8".into()))
}

/// Codec refusals remain optional-evidence failures at the existing link boundary.
fn invalid_record(reason: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

impl PreviousObject {
    /// Move native facts into the single shared wire declaration without copying object lists.
    fn into_record(self) -> io::Result<internal_models::LinkPreviousObject> {
        Ok(internal_models::LinkPreviousObject {
            saved_name: self.saved_name,
            selected: record_path(self.selected)?,
            device: self.device,
            inode: self.inode,
            inode_high: self.inode_high,
            created: self.created,
            length: self.length,
            modified: self.modified,
        })
    }

    /// Restore native path ownership after the current typed record was admitted.
    fn from_record(value: internal_models::LinkPreviousObject) -> Self {
        Self {
            saved_name: value.saved_name,
            selected: PathBuf::from(value.selected),
            device: value.device,
            inode: value.inode,
            inode_high: value.inode_high,
            created: value.created,
            length: value.length,
            modified: value.modified,
        }
    }
}

impl CompletedObject {
    /// Move native facts into the single shared wire declaration without copying object lists.
    fn into_record(self) -> io::Result<internal_models::LinkCompletedObject> {
        Ok(internal_models::LinkCompletedObject {
            group: self.group,
            source: record_path(self.source)?,
            source_identity: self.source_identity,
            cached_source: self.cached_source.map(record_path).transpose()?,
            same_cache_file: self.same_cache_file,
            saved_name: self.saved_name,
            device: self.device,
            inode: self.inode,
            inode_high: self.inode_high,
            created: self.created,
            length: self.length,
            modified: self.modified,
        })
    }

    /// Restore native path ownership after the current typed record was admitted.
    fn from_record(value: internal_models::LinkCompletedObject) -> Self {
        Self {
            group: value.group,
            source: PathBuf::from(value.source),
            source_identity: value.source_identity,
            cached_source: value.cached_source.map(PathBuf::from),
            same_cache_file: value.same_cache_file,
            saved_name: value.saved_name,
            device: value.device,
            inode: value.inode,
            inode_high: value.inode_high,
            created: value.created,
            length: value.length,
            modified: value.modified,
        }
    }
}

impl LinkedObject {
    /// Move native facts into the single shared wire declaration without copying object lists.
    fn into_record(self) -> io::Result<internal_models::LinkLinkedObject> {
        Ok(internal_models::LinkLinkedObject {
            completed: self.completed.into_record()?,
            selected: record_path(self.selected)?,
        })
    }

    /// Restore native path ownership after the current typed record was admitted.
    fn from_record(value: internal_models::LinkLinkedObject) -> Self {
        Self {
            completed: CompletedObject::from_record(value.completed),
            selected: PathBuf::from(value.selected),
        }
    }
}

impl CompletedObjects {
    /// Encode the backend's note using the same schema the matched linker reads.
    pub(crate) fn encode(self) -> io::Result<Vec<u8>> {
        let value = internal_models::CompletedObjects {
            finalized: record_path(self.finalized)?,
            entries: self
                .entries
                .into_iter()
                .map(CompletedObject::into_record)
                .collect::<io::Result<_>>()?,
            previous: self
                .previous
                .into_iter()
                .map(|(group, value)| Ok((group, value.into_record()?)))
                .collect::<io::Result<_>>()?,
        };
        internal_models::encode_completed_objects(&value).map_err(invalid_record)
    }

    /// Admit the complete current note and refuse duplicate predecessor group authority.
    pub(crate) fn decode(bytes: Vec<u8>) -> io::Result<Self> {
        let value = internal_models::decode_completed_objects(&bytes).map_err(invalid_record)?;
        let mut previous = BTreeMap::new();
        for (group, value) in value.previous {
            if previous.insert(group, PreviousObject::from_record(value)).is_some() {
                return Err(invalid_record("duplicate native predecessor group".into()));
            }
        }
        Ok(Self {
            finalized: value.finalized.into(),
            entries: value.entries.into_iter().map(CompletedObject::from_record).collect(),
            previous,
        })
    }
}

impl LinkedObjects {
    /// Encode only the inputs selected by the one successful ordinary link.
    pub(crate) fn encode(self) -> io::Result<Vec<u8>> {
        let value = internal_models::LinkedObjects {
            finalized: record_path(self.finalized)?,
            entries: self
                .entries
                .into_iter()
                .map(LinkedObject::into_record)
                .collect::<io::Result<_>>()?,
        };
        internal_models::encode_linked_objects(&value).map_err(invalid_record)
    }

    /// Decode the matched linker's complete typed answer before publication considers its objects.
    pub(crate) fn decode(bytes: Vec<u8>) -> io::Result<Self> {
        let value = internal_models::decode_linked_objects(&bytes).map_err(invalid_record)?;
        Ok(Self {
            finalized: value.finalized.into(),
            entries: value.entries.into_iter().map(LinkedObject::from_record).collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::file_stamps::{file_name, file_object};
    use super::{CompletedObject, CompletedObjects, FileStatus, PreviousObject};
    use std::collections::BTreeMap;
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
    /// recorded one: neither after the typed note round trip nor by the name of an issued note. An earlier JSON note
    /// and malformed current content are absent at this optional evidence boundary.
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
        let encoded = CompletedObjects {
            finalized: folder.path().into(),
            entries: Vec::new(),
            previous: BTreeMap::from([("regular".into(), prior)]),
        }
        .encode()?;
        let prior = CompletedObjects::decode(encoded.clone())?
            .previous
            .remove("regular")
            .ok_or("missing predecessor")?;
        assert!(completed(&first).describes(&first) && !completed(&first).describes(&later));
        assert!(completed(&first).continues(&prior) && !completed(&later).continues(&prior));
        assert_ne!(file_name(&first), file_name(&later));
        assert!(CompletedObjects::decode(b"{\"finalized\":\"old\",\"entries\":[],\"previous\":{}}".to_vec()).is_err());
        assert!(CompletedObjects::decode(encoded[..encoded.len() - 1].to_vec()).is_err());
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
