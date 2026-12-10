//! Restrict rustc's authored file loads to the selected Rust source facet.

use rustc_span::source_map::{FileLoader, RealFileLoader};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// A physical source root selected by Oven independently of the compiler's current directory.
pub(crate) struct SourceScope(PathBuf);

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
        Ok(Self(root))
    }

    /// Resolve the actual file rustc selected, including links, before allowing its contents into the source map.
    fn admit(&self, path: &Path) -> io::Result<PathBuf> {
        let physical = path.canonicalize()?;
        if !physical.starts_with(&self.0) {
            return Err(io::Error::other(format!(
                "Rust source reach is incomplete: `{}` is outside the declared Rust source root `{}`",
                physical.display(),
                self.0.display()
            )));
        }
        Ok(physical)
    }
}

impl FileLoader for SourceScope {
    /// Preserve rustc's module candidate selection. Any candidate selected for reading must pass `admit`.
    fn file_exists(&self, path: &Path) -> bool {
        RealFileLoader.file_exists(path)
    }

    /// Apply the root boundary to module files, crate roots, and files read by `include!`.
    fn read_file(&self, path: &Path) -> io::Result<String> {
        RealFileLoader.read_file(&self.admit(path)?)
    }

    /// Apply the same root boundary to binary and string includes.
    fn read_binary_file(&self, path: &Path) -> io::Result<Arc<[u8]>> {
        RealFileLoader.read_binary_file(&self.admit(path)?)
    }

    /// Preserve the invocation directory used by rustc's source map.
    fn current_directory(&self) -> io::Result<PathBuf> {
        RealFileLoader.current_directory()
    }
}
