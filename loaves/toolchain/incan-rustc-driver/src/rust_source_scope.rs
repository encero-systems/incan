//! Restrict rustc's authored file loads to the selected Rust source facet.

use rustc_span::source_map::{FileLoader, RealFileLoader};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// A physical source root selected by Oven independently of the compiler's current directory.
#[derive(Clone)]
pub(crate) struct SourceScope(Arc<Scope>);

struct Scope {
    root: PathBuf,
    reads: Mutex<BTreeMap<PathBuf, usize>>,
}

impl SourceScope {
    /// Resolve the manifest's root before any source is loaded. A link cannot move it outside the Loaf.
    pub(crate) fn new(project: &Path, root: &Path) -> io::Result<Self> {
        let project = project.canonicalize()?;
        let root = root.canonicalize()?;
        if !root.starts_with(&project) {
            return Err(io::Error::other(format!(
                "Rust source reach is incomplete: declared root `{}` is outside Loaf `{}`",
                root.display(),
                project.display()
            )));
        }
        Ok(Self(Arc::new(Scope {
            root,
            reads: Mutex::default(),
        })))
    }

    /// Resolve the actual file rustc selected, including links, before allowing its contents into the source map.
    fn admit(&self, path: &Path) -> io::Result<PathBuf> {
        let physical = path.canonicalize()?;
        if !physical.starts_with(&self.0.root) {
            return Err(io::Error::other(format!(
                "Rust source reach is incomplete: `{}` is outside the declared Rust source root `{}`",
                physical.display(),
                self.0.root.display()
            )));
        }
        Ok(physical)
    }

    /// Record every successful selection, including repeated includes of the same file.
    fn record(&self, path: PathBuf) -> io::Result<()> {
        let mut reads = self
            .0
            .reads
            .lock()
            .map_err(|error| io::Error::other(error.to_string()))?;
        *reads.entry(path).or_default() += 1;
        Ok(())
    }

    /// Lend the completed expansion's physical read inventory to the reach audit.
    pub(crate) fn read_counts(&self) -> io::Result<std::sync::MutexGuard<'_, BTreeMap<PathBuf, usize>>> {
        self.0.reads.lock().map_err(|error| io::Error::other(error.to_string()))
    }
}

impl FileLoader for SourceScope {
    /// Preserve rustc's module candidate selection. Any candidate selected for reading must pass `admit`.
    fn file_exists(&self, path: &Path) -> bool {
        RealFileLoader.file_exists(path)
    }

    /// Apply the root boundary to module files, crate roots, and files read by `include!`.
    fn read_file(&self, path: &Path) -> io::Result<String> {
        let physical = self.admit(path)?;
        let contents = RealFileLoader.read_file(&physical)?;
        self.record(physical)?;
        Ok(contents)
    }

    /// Apply the same root boundary to binary and string includes.
    fn read_binary_file(&self, path: &Path) -> io::Result<Arc<[u8]>> {
        let physical = self.admit(path)?;
        let contents = RealFileLoader.read_binary_file(&physical)?;
        self.record(physical)?;
        Ok(contents)
    }

    /// Preserve the invocation directory used by rustc's source map.
    fn current_directory(&self) -> io::Result<PathBuf> {
        RealFileLoader.current_directory()
    }
}
