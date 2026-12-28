//! Own the open editor buffers and the revisions that authorize overlay requests and replies.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

use tower_lsp::lsp_types::Url;

/// Immutable request inputs for one revision of a live editor document.
#[derive(Clone)]
pub(super) struct LiveBuffer {
    path: Option<Arc<OpenPath>>,
    pub(super) source: Arc<str>,
    pub(super) version: i32,
    pub(super) revision: u64,
}

impl LiveBuffer {
    /// Resolve the file identity once per open lifetime on the blocking overlay thread, in its physical spelling: on
    /// Windows without the verbatim prefix, so Oven is sent the form its own answers use.
    pub(super) fn path(&self) -> Option<&Path> {
        let path = self.path.as_ref()?;
        Some(path.canonical.get_or_init(|| resolved(&path.nominal)))
    }
}

/// The one form in which the editor's files, Oven's answers and the open buffers are compared: the path in its physical
/// spelling. A path resolved in any other way may not equal it: on Windows `canonicalize` alone adds the verbatim
/// prefix. A file that is not on disk yet takes the spelling of its deepest folder that is, because Oven refuses an
/// open buffer whose existing folder is named in another way. A path of which nothing resolves stays as it was named.
pub(super) fn resolved(path: &Path) -> PathBuf {
    path.ancestors()
        .find_map(|known| {
            let physical = incan_loaf_names::physical(known).ok()?;
            let missing = path.strip_prefix(known).ok()?;
            // Joining an empty rest would end the path of an existing file in a separator.
            Some(if missing.as_os_str().is_empty() {
                physical
            } else {
                physical.join(missing)
            })
        })
        .unwrap_or_else(|| path.to_path_buf())
}

/// The file on disk that `uri` names. Only a `file` address names one: an address of any other scheme can spell the
/// same path, as an earlier version in source control (`git:/work/a.incn`) does, and its text is not that file's.
pub(super) fn file_path(uri: &Url) -> Option<PathBuf> {
    (uri.scheme() == "file").then(|| uri.to_file_path().ok()).flatten()
}

/// The open document that `uri` names. Clients write one file's address in more than one way (`file:///c%3A/a.incn`
/// and `file:///C:/a.incn`), so where no document has the same address, the files the addresses name are compared
/// ([`same_file_name`]).
pub(super) fn open_document<'a, D>(documents: &'a HashMap<Url, D>, uri: &Url) -> Option<&'a D> {
    documents.get(uri).or_else(|| {
        let path = file_path(uri)?;
        documents
            .iter()
            .find(|(open, _)| file_path(open).is_some_and(|open| same_file_name(&open, &path)))
            .map(|(_, document)| document)
    })
}

/// Whether two paths from addresses name one file by their text alone. On Windows a client keeps the case a person
/// typed for a folder or a server while the compiler answers with the case on disk, so there the case of ASCII letters
/// is not compared, as for the module paths the compiler matches.
fn same_file_name(left: &Path, right: &Path) -> bool {
    left == right || (cfg!(windows) && left.as_os_str().eq_ignore_ascii_case(right.as_os_str()))
}

/// Path identity shared by every revision of one open buffer.
struct OpenPath {
    nominal: PathBuf,
    canonical: OnceLock<PathBuf>,
}

/// The only mutable state for buffer membership, current revisions, and warning delivery.
#[derive(Default)]
pub(super) struct LiveDocuments {
    buffers: HashMap<Url, LiveDocument>,
    generation: u64,
}

struct LiveDocument {
    buffer: LiveBuffer,
    warned: bool,
}

impl LiveDocuments {
    /// Install the new buffer and its revision together. Only an open notification can create a document.
    pub(super) fn update(&mut self, uri: &Url, source: String, version: i32, opening: bool) -> Option<LiveBuffer> {
        let path = if opening {
            file_path(uri).map(|nominal| {
                Arc::new(OpenPath {
                    nominal,
                    canonical: OnceLock::new(),
                })
            })
        } else {
            let current = &self.buffers.get(uri)?.buffer;
            if version <= current.version {
                return None;
            }
            current.path.clone()
        };
        self.generation += 1;
        let buffer = LiveBuffer {
            path,
            source: Arc::from(source),
            version,
            revision: self.generation,
        };
        self.buffers.insert(
            uri.clone(),
            LiveDocument {
                buffer: buffer.clone(),
                warned: false,
            },
        );
        Some(buffer)
    }

    /// Withdraw this document and invalidate previous snapshots of the open buffer set.
    pub(super) fn close(&mut self, uri: &Url) {
        if self.buffers.remove(uri).is_some() {
            self.generation += 1;
        }
    }

    /// Return the current revision, including pending edits.
    pub(super) fn get(&self, uri: &Url) -> Option<&LiveBuffer> {
        self.buffers.get(uri).map(|document| &document.buffer)
    }

    /// Record one warning for the current version and only while it remains open.
    pub(super) fn warn(&mut self, uri: &Url, revision: u64) -> bool {
        let Some(document) = self.buffers.get_mut(uri) else {
            return false;
        };
        document.buffer.revision == revision && !std::mem::replace(&mut document.warned, true)
    }

    /// Pin the current buffer set and its revision without copying document text.
    pub(super) fn snapshot(&self) -> LiveSnapshot {
        LiveSnapshot {
            generation: self.generation,
            buffers: self.buffers.values().map(|document| document.buffer.clone()).collect(),
        }
    }

    /// Identify the current open-buffer set without materializing its sources.
    pub(super) fn generation(&self) -> u64 {
        self.generation
    }

    /// Compare a completed overlay reply against the current buffer set.
    pub(super) fn is_current(&self, snapshot: &LiveSnapshot) -> bool {
        self.generation == snapshot.generation
    }
}

/// A point-in-time set of immutable buffers retained until the overlay reply settles.
pub(super) struct LiveSnapshot {
    generation: u64,
    buffers: Vec<LiveBuffer>,
}

impl LiveSnapshot {
    /// Select canonical paths once and keep the latest buffer for aliases of the same file.
    pub(super) fn sources(&self) -> HashMap<PathBuf, Arc<str>> {
        let mut sources: HashMap<PathBuf, &LiveBuffer> = HashMap::new();
        for buffer in &self.buffers {
            let Some(path) = buffer.path() else {
                continue;
            };
            if let Some(selected) = sources.get_mut(path) {
                if selected.revision < buffer.revision {
                    *selected = buffer;
                }
            } else {
                sources.insert(path.to_path_buf(), buffer);
            }
        }
        sources
            .into_iter()
            .map(|(path, buffer)| (path, Arc::clone(&buffer.source)))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::{HashMap, LiveDocuments, Url, file_path, open_document, resolved};

    /// A document of another scheme at an open file's path is a document of its own: it neither takes the file's place
    /// among the texts Oven is sent nor is found by the file's address, whichever of the two was opened last.
    #[test]
    fn only_a_file_address_names_a_file() -> Result<(), Box<dyn std::error::Error>> {
        let path = std::env::temp_dir().join(format!("incan-lsp-scheme-{}.incn", std::process::id()));
        let file = Url::from_file_path(&path).map_err(|()| "the fixture path is not absolute")?;
        assert_eq!(file_path(&file), Some(path.clone()));
        for scheme in ["git", "untitled", "vscode-vfs"] {
            let other = Url::parse(&format!("{scheme}:{}", file.path()))?;
            assert_eq!(file_path(&other), None, "{other}");
            for order in [[&file, &other], [&other, &file]] {
                let mut live = LiveDocuments::default();
                for uri in order {
                    let text = if uri == &file { "file" } else { "other" };
                    live.update(uri, text.into(), 1, true).ok_or("open was ignored")?;
                }
                live.update(&other, "edited".into(), 2, false)
                    .ok_or("edit was ignored")?;
                let sources = live.snapshot().sources();
                assert_eq!(sources.len(), 1);
                assert_eq!(sources.get(&resolved(&path)).map(AsRef::as_ref), Some("file"));
                assert!(live.get(&other).is_some_and(|buffer| buffer.path().is_none()));
            }
            let documents = HashMap::from([(other.clone(), "other")]);
            assert_eq!(open_document(&documents, &file), None);
            assert_eq!(open_document(&documents, &other), Some(&"other"));
        }
        Ok(())
    }

    /// An open file is found by any address a client may write for it, and another file is not.
    #[test]
    fn an_open_document_is_found_by_any_of_its_addresses() -> Result<(), Box<dyn std::error::Error>> {
        #[cfg(windows)]
        let (open, same, other) = (
            "file:///c%3A/work/a.incn",
            "file:///C:/work/a.incn",
            "file:///d%3A/work/a.incn",
        );
        #[cfg(not(windows))]
        let (open, same, other) = ("file:///work/%61.incn", "file:///work/a.incn", "file:///work/b.incn");
        let documents = HashMap::from([(Url::parse(open)?, "buffer")]);
        assert_eq!(open_document(&documents, &Url::parse(open)?), Some(&"buffer"));
        assert_eq!(open_document(&documents, &Url::parse(same)?), Some(&"buffer"));
        assert_eq!(open_document(&documents, &Url::parse(other)?), None);
        assert_eq!(open_document(&documents, &Url::parse("untitled:one")?), None);
        let typed = Url::parse(&open.replace("work", "Work"))?;
        assert_eq!(open_document(&documents, &typed).is_some(), cfg!(windows));
        Ok(())
    }

    /// Each address a client writes for a drive, a network folder or a WSL folder, with spaces and other marks in its
    /// names, gives the path Windows opens, and the address written for that path gives the path again.
    #[cfg(windows)]
    #[test]
    fn windows_addresses_and_paths_name_each_other() -> Result<(), Box<dyn std::error::Error>> {
        for (address, path) in [
            ("file:///c%3A/my%20work/a%23b.incn", r"c:\my work\a#b.incn"),
            ("file:///C:/50%25/%C3%A9t%C3%A9.incn", r"C:\50%\été.incn"),
            (
                "file://server/team%20share/src/a.incn",
                r"\\server\team share\src\a.incn",
            ),
            ("file://wsl%24/Ubuntu/home/a.incn", r"\\wsl$\Ubuntu\home\a.incn"),
            ("file://wsl.localhost/Ubuntu/a.incn", r"\\wsl.localhost\Ubuntu\a.incn"),
        ] {
            let path = std::path::Path::new(path);
            let uri = Url::parse(address)?;
            assert_eq!(uri.to_file_path().as_deref(), Ok(path), "{address}");
            let written = Url::from_file_path(path).map_err(|()| "the path has no address")?;
            assert_eq!(
                Url::parse(written.as_str())?.to_file_path().as_deref(),
                Ok(path),
                "{written}"
            );
            let documents = HashMap::from([(uri, "buffer")]);
            assert_eq!(open_document(&documents, &written), Some(&"buffer"), "{written}");
        }
        // The compiler's answers may carry the verbatim prefix, which no address has.
        for (verbatim, address) in [
            (r"\\?\C:\my work\a.incn", "file:///C:/my%20work/a.incn"),
            (r"\\?\UNC\server\share\a.incn", "file://server/share/a.incn"),
        ] {
            assert_eq!(Url::from_file_path(verbatim).as_ref().map(Url::as_str), Ok(address));
        }
        // A file on a share that cannot be reached keeps the name the client gave it.
        let absent = std::path::Path::new(r"\\127.0.0.1\incan-no-such-share\my work\a.incn");
        assert_eq!(resolved(absent), absent);
        Ok(())
    }

    /// The path a buffer is known by is the one its file resolves to however the client wrote it, so a path in
    /// Oven's answer, resolved the same way, equals it.
    #[test]
    fn a_buffer_and_an_answer_name_one_file_alike() -> Result<(), Box<dyn std::error::Error>> {
        let path = std::env::temp_dir().join(format!("incan-lsp-live-{}.incn", std::process::id()));
        std::fs::write(&path, "")?;
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            let uri = Url::from_file_path(&path).map_err(|()| "the fixture path is not absolute")?;
            #[cfg(windows)]
            let uri = Url::parse(&format!("file://{}", uri.path().replacen(':', "%3A", 1)))?;
            let buffer = LiveDocuments::default()
                .update(&uri, String::new(), 1, true)
                .ok_or("open was ignored")?;
            assert_eq!(buffer.path(), Some(resolved(&path).as_path()));
            assert_eq!(resolved(&std::fs::canonicalize(&path)?), resolved(&path));
            Ok(())
        })();
        std::fs::remove_file(path)?;
        result
    }

    /// A file that is not saved yet is known by its folder's physical spelling, which is the only one Oven accepts,
    /// also when the folders it will be saved in do not exist.
    #[test]
    fn an_unsaved_file_takes_its_folders_spelling() -> Result<(), Box<dyn std::error::Error>> {
        let folder = std::env::temp_dir().join(format!("incan-lsp-unsaved-{}", std::process::id()));
        let real = folder.join("real");
        std::fs::create_dir_all(&real)?;
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            // Windows clients write the drive in lower case, and a folder's name in any case is that folder.
            #[cfg(windows)]
            let named = {
                let (drive, rest) = real.to_str().ok_or("not Unicode")?.split_at(1);
                std::path::PathBuf::from(format!("{}{}", drive.to_lowercase(), rest.replace("real", "REAL")))
            };
            #[cfg(unix)]
            let named = {
                let link = folder.join("link");
                std::os::unix::fs::symlink(&real, &link)?;
                link
            };
            let physical = incan_loaf_names::physical(&real)?;
            assert_eq!(resolved(&named).as_os_str(), physical.as_os_str());
            for missing in ["new.incn", "later"] {
                assert_eq!(
                    resolved(&named.join(missing)).as_os_str(),
                    physical.join(missing).as_os_str()
                );
            }
            let nested = resolved(&named.join("later").join("new.incn"));
            assert_eq!(nested.as_os_str(), physical.join("later").join("new.incn").as_os_str());
            Ok(())
        })();
        std::fs::remove_dir_all(folder)?;
        result
    }
}
