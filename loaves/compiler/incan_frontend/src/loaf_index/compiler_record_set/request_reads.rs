//! Own the selected installed payloads and their optional report for one compiler activation.

use super::{RecordEntry, RecordSet};
use internal_models::{InstalledRecordObservation, InstalledRecordSelection};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const REQUEST: &str = "installed-record-reads.request";
const REPORT: &str = "installed-record-reads.crumb";

thread_local! {
    static ACTIVE: RefCell<Option<SharedReads>> = const { RefCell::new(None) };
}

type SharedReads = Arc<Mutex<Reads>>;

/// Restore the calling thread's current activation whenever work leaves a read scope.
struct ThreadReads(Option<SharedReads>);

impl ThreadReads {
    /// Make the same request owner available on the thread that runs checking or lowering.
    fn enter(reads: Option<SharedReads>) -> Self {
        Self(ACTIVE.with(|active| active.replace(reads)))
    }
}

impl Drop for ThreadReads {
    /// Release this thread's handle, including during an unwind, and restore an enclosing owner if present.
    fn drop(&mut self) {
        ACTIVE.with(|active| active.replace(self.0.take()));
    }
}

#[derive(Default)]
struct Reads {
    /// One installation authorizes every logical address reused by this activation.
    installation: Option<(PathBuf, String)>,
    values: BTreeMap<String, Arc<Vec<u8>>>,
    destination: Option<PathBuf>,
    demands: Vec<InstalledRecordSelection>,
    observations: Vec<InstalledRecordObservation>,
}

/// Keep installed payloads for one activation, with exact witnesses when its report requests them.
pub struct InstalledRecordReads {
    reads: SharedReads,
    _thread: ThreadReads,
}

impl InstalledRecordReads {
    /// Start the activation before dependency checking has an opportunity to read installed records.
    pub fn begin(report: Option<&Path>) -> Self {
        let destination = report
            .filter(|root| root.join(REQUEST).is_file())
            .map(|root| root.join(REPORT));
        let reads = Arc::new(Mutex::new(Reads {
            destination,
            ..Reads::default()
        }));
        let thread = ThreadReads::enter(Some(Arc::clone(&reads)));
        Self { reads, _thread: thread }
    }

    /// Carry the current activation into a compiler-stack closure without copying any payload or evidence.
    pub fn on_current_activation<T>(work: impl FnOnce() -> T + Send) -> impl FnOnce() -> T + Send {
        let reads = ACTIVE.with(|active| active.borrow().clone());
        move || {
            let _thread = ThreadReads::enter(reads);
            work()
        }
    }

    /// Publish the read witness only on successful compilation, then release all request-local payloads.
    pub fn finish(self) -> Result<(), Box<dyn std::error::Error>> {
        let mut reads = self.reads.lock().map_err(|_| "installed record reader is poisoned")?;
        if let Some(path) = reads.destination.take() {
            let evidence = internal_models::InstalledRecordReads {
                demands: std::mem::take(&mut reads.demands),
                reads: std::mem::take(&mut reads.observations),
            };
            std::fs::write(
                path,
                incan_semantics_core::incan_call!(internal_models::encode_installed_record_reads(&evidence))?,
            )?;
        }
        Ok(())
    }
}

/// Open one identified record. The selected key binds its revision through the immutable set pin.
pub(super) fn select(
    set: &RecordSet,
    entry: &RecordEntry,
    open: impl FnOnce() -> Result<Vec<u8>, String>,
) -> Result<Arc<Vec<u8>>, String> {
    let Some(pin) = &set.pin else {
        return open().map(Arc::new);
    };
    ACTIVE.with(|active| {
        let active = active.borrow();
        let Some(reads) = active.as_ref() else {
            return open().map(Arc::new);
        };
        let mut reads = reads.lock().map_err(|_| "installed record reader is poisoned")?;
        if let Some((root, selected)) = &reads.installation {
            if root != &set.root || selected != pin {
                return Err("compiler activation selected another installed record set".into());
            }
        } else {
            reads.installation = Some((set.root.clone(), pin.clone()));
        }
        if let Some(bytes) = reads.values.get(&entry.key) {
            return Ok(Arc::clone(bytes));
        }
        if reads.destination.is_some() {
            reads.demands.push(InstalledRecordSelection {
                store: set
                    .root
                    .to_str()
                    .ok_or("installed record store is not UTF-8")?
                    .to_owned(),
                pin: pin.clone(),
                key: entry.key.clone(),
                revision: entry.revision.clone(),
            });
        }
        let bytes = Arc::new(open()?);
        if reads.destination.is_some() {
            reads.observations.push(InstalledRecordObservation {
                key: entry.key.clone(),
                revision: entry.revision.clone(),
                bytes: bytes
                    .len()
                    .try_into()
                    .map_err(|_| "installed record size exceeds its proof domain")?,
            });
        }
        reads.values.insert(entry.key.clone(), Arc::clone(&bytes));
        Ok(bytes)
    })
}

#[cfg(test)]
mod tests {
    use super::{InstalledRecordReads, REPORT, REQUEST, RecordEntry, RecordSet};
    use sha2::{Digest, Sha256};
    use std::{fs, sync::Arc};

    /// The compiler stack and its caller share the original installed payload and one independent observation.
    #[test]
    fn installed_record_reads_follow_the_compiler_stack() -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        let payload = b"installed record";
        let revision = format!("{:x}", Sha256::digest(payload));
        fs::create_dir(root.join("payloads"))?;
        fs::write(root.join("payloads").join(&revision), payload)?;
        fs::write(root.join(REQUEST), b"")?;
        let entry = RecordEntry {
            key: "loaf/release/test/runtime-bindings/0/test".to_owned(),
            value: revision.clone(),
            revision,
        };
        let mut set = RecordSet::new(root.to_path_buf(), Vec::new());
        set.pin = Some("a".repeat(64));
        let set = Arc::new(set);
        let activation = InstalledRecordReads::begin(Some(root));
        let checker_set = Arc::clone(&set);
        let checker_entry = entry.clone();
        let work = InstalledRecordReads::on_current_activation(move || checker_set.read_record(&checker_entry));
        let checked = incan_syntax::compiler_stack::run_on_compiler_stack(work)?;
        assert!(Arc::ptr_eq(&checked, &set.read_record(&entry)?));
        assert_eq!(set.reads().records, 1);
        let mut other = RecordSet::new(root.to_path_buf(), Vec::new());
        other.pin = Some("b".repeat(64));
        assert!(
            other.read_record(&entry).is_err(),
            "an activation must refuse a second installed set before reusing its logical key"
        );
        assert_eq!(other.reads().records, 0);
        activation.finish()?;

        let witness = internal_models::decode_installed_record_reads(&fs::read(root.join(REPORT))?)?;
        assert_eq!(witness.demands[0].key, entry.key);
        assert_eq!(witness.reads[0].revision, entry.revision);
        assert_eq!(witness.reads[0].bytes, i64::try_from(payload.len())?);
        Ok(())
    }
}
