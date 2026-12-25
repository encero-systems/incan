//! Freshness evidence for authenticated segment ranges.

use incan_platform_clock::{opened_volume, timestamp_ns};
use internal_models_bindings::FileStatus;
use std::fs::File;
use std::path::Path;

/// The metadata of a regular file. Equal stamps can detect rewrites only after the filesystem has left their tick.
#[derive(PartialEq, Eq)]
pub(super) struct FileStamp {
    device: i64,
    inode: i64,
    inode_high: i64,
    length: i64,
    mode: i64,
    modified: i64,
    changed: i64,
    volume: String,
}

impl FileStamp {
    /// Observe the handle the reader will actually read, even if its pathname has since been replaced. A file whose
    /// times do not fit a stamp has none, so its ranges are authenticated on every read.
    pub(super) fn opened(file: &File) -> Option<Self> {
        let status = FileStatus::of_file(file).ok()?;
        Some(Self {
            device: status.volume,
            inode: status.file_id,
            inode_high: status.file_id_high,
            length: status.size,
            mode: status.mode,
            modified: timestamp_ns(status.modified_seconds, status.modified_nanos).ok()?,
            changed: timestamp_ns(status.changed_seconds, status.changed_nanos).ok()?,
            volume: opened_volume(file, status.volume, status.file_id),
        })
    }

    /// Before reading bytes, prove that both recorded times precede a fresh tick on their own filesystem.
    pub(super) fn precedes_read(&self, path: &Path) -> bool {
        self.modified > 0
            && self.changed > 0
            && self.volume != "darwin/unverified"
            && (self.volume.starts_with("snapshot/")
                || self
                    .clock(path)
                    .is_some_and(|tick| self.modified < tick && self.changed < tick))
    }

    /// Use an unnamed scratch inode, first in the configured temp root and then on the followed file's own volume.
    #[cfg(target_os = "linux")]
    fn clock(&self, path: &Path) -> Option<i64> {
        let sample = |directory: &Path| {
            let (device, tick) = incan_platform_clock::anonymous_input_clock(directory.to_str()?)?;
            (device == self.device).then_some(tick)
        };
        sample(&std::env::temp_dir()).or_else(|| sample(path.canonicalize().ok()?.parent()?))
    }

    /// Compare real filesystem IDs on Darwin, where a boot snapshot can share a device number with its data volume.
    #[cfg(target_os = "macos")]
    fn clock(&self, path: &Path) -> Option<i64> {
        let sample = |directory: &Path| {
            let stamp = scratch_stamp(directory)?;
            (stamp.volume == self.volume).then_some(stamp.modified.min(stamp.changed))
        };
        sample(&std::env::temp_dir()).or_else(|| {
            let directory = incan_platform_clock::volume_scratch(path.to_str()?)?;
            let tick = sample(Path::new(&directory));
            let _ = std::fs::remove_dir(directory);
            tick
        })
    }

    /// Elsewhere, Windows among them, read the clock the host stamps file times from: a recorded time strictly before
    /// it can no longer be kept by a rewrite. A network drive stamps with the server's clock, which this does not read.
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn clock(&self, _path: &Path) -> Option<i64> {
        let (seconds, nanos) = incan_platform_clock::stamp_clock()?;
        timestamp_ns(seconds, nanos).ok()
    }
}

/// Create a uniquely named scratch inode, sample its creation stamp, and remove it.
#[cfg(target_os = "macos")]
fn scratch_stamp(directory: &Path) -> Option<FileStamp> {
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);
    let serial = NEXT.fetch_add(1, Ordering::Relaxed);
    let path = directory.join(format!(".incan-plan-clock-{}-{serial}", std::process::id()));
    let file = File::create_new(&path).ok()?;
    let stamp = FileStamp::opened(&file);
    drop(file);
    std::fs::remove_file(path).ok()?;
    stamp
}

#[cfg(all(test, windows))]
mod tests {
    use super::FileStamp;
    use std::fs::File;
    use std::time::{Duration, UNIX_EPOCH};

    /// NTFS keeps times that do not fit nanoseconds. A file with one has no stamp, so no two such files or changes
    /// compare equal; the same file has a stamp again once its time fits.
    #[test]
    fn a_file_from_beyond_the_range_has_no_stamp() -> std::io::Result<()> {
        let path = std::env::temp_dir().join(format!("incan-stamp-{}", std::process::id()));
        let file = File::create(&path)?;
        let stamped = |seconds| {
            file.set_modified(UNIX_EPOCH + Duration::from_secs(seconds))?;
            std::io::Result::Ok(FileStamp::opened(&file).is_some())
        };
        let found = [1_000_000_000, 10_000_000_000, 1_000_000_001].map(stamped);
        std::fs::remove_file(path)?;
        let [before, beyond, after] = found;
        assert_eq!([before?, beyond?, after?], [true, false, true]);
        Ok(())
    }
}
