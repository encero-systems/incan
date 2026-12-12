//! Freshness evidence for frame lists and the segment ranges they name.

use std::fs::File;
use std::path::Path;

/// The metadata of a regular file. Equal stamps can detect rewrites only after the filesystem has left their tick.
#[derive(PartialEq, Eq)]
pub(super) struct FileStamp {
    device: i64,
    inode: i64,
    length: i64,
    mode: i64,
    modified: i64,
    changed: i64,
    volume: String,
}

impl FileStamp {
    /// Observe the current binding of a name before looking in the parsed frame-list cache.
    pub(super) fn at_path(path: &Path) -> Option<Self> {
        let ((device, inode, length, mode, modified, changed), volume) =
            incan_platform_clock::read_followed_status(path.to_str()?).ok()?;
        Some(Self {
            device,
            inode,
            length,
            mode,
            modified,
            changed,
            volume,
        })
    }

    /// Observe the handle the reader will actually read, even if its pathname has since been replaced.
    pub(super) fn opened(file: &File) -> Option<Self> {
        let ((device, inode, length, mode, modified, changed), volume) =
            incan_platform_clock::read_opened_status(file).ok()?;
        Some(Self {
            device,
            inode,
            length,
            mode,
            modified,
            changed,
            volume,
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

    /// Without a host clock witness the reader keeps no reusable proof.
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn clock(&self, _path: &Path) -> Option<i64> {
        None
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
