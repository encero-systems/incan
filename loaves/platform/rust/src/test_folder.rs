//! A folder of one test's own under the host's temporary folder, removed with what it holds when the test ends.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// A test's own folder; dropping it removes the folder and what it holds.
pub(crate) struct TestFolder(PathBuf);

impl TestFolder {
    /// Make a new empty folder named after `name`, this process and a number of its own.
    pub(crate) fn new(name: &str) -> io::Result<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("incan-{name}-{}-{number}", std::process::id()));
        fs::create_dir(&path)?;
        Ok(Self(path))
    }

    /// Where the folder is.
    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestFolder {
    /// Remove the folder; a program that still runs from it may keep a file there on Windows.
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
