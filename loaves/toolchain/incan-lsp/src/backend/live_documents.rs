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
        Some(
            path.canonical
                .get_or_init(|| incan_loaf_names::physical(&path.nominal).unwrap_or_else(|_| path.nominal.clone())),
        )
    }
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
            uri.to_file_path().ok().map(|nominal| {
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
