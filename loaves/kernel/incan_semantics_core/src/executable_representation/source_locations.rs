//! Authenticated source indexes beside governed bodies, outside their semantic identity.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::{CoverageReason, ExecutableRepresentationError, malformed};
use crate::native_positions::NativePositionMap;
use crate::{CanonicalSymbolId, SymbolOrigin};

/// Authenticated diagnostic facts from the dependency declarations selected for one compilation.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct ExecutableDiagnosticFacts {
    /// Producer positions for the executable bodies that were loaded.
    pub sources: BTreeMap<CanonicalSymbolId, PublishedSource>,
    /// A declaration without a body can participate in context discovery until a checked call needs it.
    pub uncovered: BTreeMap<CanonicalSymbolId, CoverageReason>,
}

impl ExecutableDiagnosticFacts {
    /// Share one admitted coordinate index per logical dependency file with the native session. Conflicting source
    /// revisions for one file cannot be registered together, since rustc assigns that file one line table.
    pub fn native_sources(&self) -> Result<BTreeMap<String, Arc<PublishedFile>>, ExecutableRepresentationError> {
        let mut files = BTreeMap::new();
        for (identity, source) in &self.sources {
            let SymbolOrigin::Package { library, .. } = &identity.origin else {
                continue;
            };
            let file = source.native_file(library);
            if let Some(previous) = files.get(&file) {
                if previous != &source.index {
                    return Err(malformed(format!("conflicting published positions for {file}")));
                }
            } else {
                files.insert(file, Arc::clone(&source.index));
            }
        }
        Ok(files)
    }
}

/// A producer-relative path and its authenticated file index, shared by that file's declaration fragments.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishedSource {
    /// Path within the producing Loaf, never the build machine's absolute path.
    pub file: String,
    /// Position evidence serialized as typed Crumb fields, never part of a declaration's semantic digest.
    #[serde(serialize_with = "serialize_shared", deserialize_with = "deserialize_shared")]
    pub index: Arc<PublishedFile>,
}

/// A non-ASCII scalar in a text-free native source index. ASCII characters need no entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishedCharacter {
    /// Byte offset in the native source projection.
    pub offset: usize,
    /// UTF-8 width, from two through four bytes.
    pub width: u8,
}

/// Exact authored offsets and the producer's compact native source coordinates, without any source text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishedFile {
    /// Authored byte offsets, including the end sentinel used by frame placement.
    #[serde(serialize_with = "serialize_shared", deserialize_with = "deserialize_starts")]
    pub starts: Arc<[i64]>,
    /// Total authored bytes, before projection.
    pub end: usize,
    /// Existing authored-to-native map, also used by the executable's position table.
    pub positions: NativePositionMap,
    /// Line starts in the native projection; there is no end sentinel here.
    pub native_starts: Vec<usize>,
    /// Non-ASCII scalars in the native projection, needed for rustc's character columns.
    pub characters: Vec<PublishedCharacter>,
    /// Byte extent of the native projection.
    pub native_end: usize,
}

/// A producer source lent to the executable publisher.
pub struct PublicationSource<'a> {
    /// Producer-relative path selected by the compilation.
    pub file: &'a str,
    /// The exact text from which the producer's spans were minted.
    pub text: &'a str,
    /// The native projection already computed from this checked source.
    pub positions: &'a NativePositionMap,
}

impl PublishedSource {
    /// Map an authored byte offset through the producer's complete line index.
    pub fn location(&self, offset: usize) -> Option<(usize, usize)> {
        if offset > self.index.end {
            return None;
        }
        let offset = i64::try_from(offset).ok()?;
        let line = self
            .index
            .starts
            .partition_point(|start| *start <= offset)
            .checked_sub(1)?;
        Some((
            line + 1,
            usize::try_from(offset - self.index.starts[line]).ok()?.checked_add(1)?,
        ))
    }

    /// Name the file exactly as the runtime position table and native library remapping do.
    pub fn native_file(&self, library: &str) -> String {
        format!(
            "source/loaves/{}/{}",
            incan_loaf_names::linked_crate_name(library),
            self.file
        )
    }

    /// Validate stored coordinates only after their owning declaration has been admitted.
    pub(super) fn validate(&self) -> Result<(), ExecutableRepresentationError> {
        if self.file.is_empty()
            || self.file.starts_with('/')
            || self.file.contains('\\')
            || self.file.split('/').any(|part| matches!(part, "" | "." | ".."))
        {
            return Err(malformed("invalid published body source path"));
        }
        self.index.validate()
    }
}

impl PublishedFile {
    /// Index the checked text once, streaming its native projection into coordinates without retaining or inventing
    /// text. Frames share the authored offsets; rustc shares the native index for all of a dependency file's frames.
    pub fn from_source(source: &PublicationSource<'_>) -> Result<Self, ExecutableRepresentationError> {
        // ---- Authored offsets shared by declarations and lifted frames ----
        let first = crate::native_positions::first_line_start(source.text);
        let mut starts = vec![i64::try_from(first).map_err(|_| malformed("source offset exceeds native range"))?];
        for (offset, byte) in source.text.bytes().enumerate() {
            if byte == b'\n' {
                starts.push(i64::try_from(offset + 1).map_err(|_| malformed("source offset exceeds native range"))?);
            }
        }
        starts.push(
            i64::try_from(source.text.len())
                .map_err(|_| malformed("source extent exceeds native range"))?
                .checked_add(1)
                .ok_or_else(|| malformed("source extent exceeds native range"))?,
        );

        // ---- Native coordinates without a second source buffer ----
        let mut native_starts = vec![first];
        let mut characters = Vec::new();
        let mut native_end = 0;
        source
            .positions
            .write_projected(source.text, |fragment| {
                for (relative, character) in fragment.char_indices() {
                    let offset = native_end + relative;
                    if character == '\n' {
                        native_starts.push(offset + 1);
                    } else if !character.is_ascii() && offset >= first {
                        characters.push(PublishedCharacter {
                            offset,
                            width: u8::try_from(character.len_utf8()).unwrap_or_default(),
                        });
                    }
                }
                native_end += fragment.len();
            })
            .map_err(malformed)?;
        Ok(Self {
            starts: starts.into(),
            end: source.text.len(),
            positions: source.positions.clone(),
            native_starts,
            characters,
            native_end,
        })
    }

    /// Reject malformed line and Unicode indexes before they can become rustc source registrations.
    fn validate(&self) -> Result<(), ExecutableRepresentationError> {
        if self.starts.len() < 2
            || self.starts[0] < 0
            || self.starts.windows(2).any(|lines| lines[0] >= lines[1])
            || self.starts.last().and_then(|end| usize::try_from(*end).ok()) != self.end.checked_add(1)
            || self.native_starts.is_empty()
            || self.native_starts.windows(2).any(|lines| lines[0] >= lines[1])
            || self.native_starts.last().is_some_and(|start| *start > self.native_end)
            || self.characters.iter().any(|character| {
                !(2..=4).contains(&character.width)
                    || character
                        .offset
                        .checked_add(usize::from(character.width))
                        .is_none_or(|end| end > self.native_end)
            })
            || self
                .characters
                .windows(2)
                .any(|pair| pair[0].offset + usize::from(pair[0].width) > pair[1].offset)
        {
            return Err(malformed("invalid published body source coordinates"));
        }
        Ok(())
    }
}

/// Serialize the shared value's existing shape without requiring Serde's optional reference-counting feature.
fn serialize_shared<T: ?Sized + Serialize, S: Serializer>(value: &Arc<T>, serializer: S) -> Result<S::Ok, S::Error> {
    value.as_ref().serialize(serializer)
}

/// Restore one owning index, which declaration preparation subsequently shares with its frames.
fn deserialize_shared<'de, T: Deserialize<'de>, D: Deserializer<'de>>(deserializer: D) -> Result<Arc<T>, D::Error> {
    T::deserialize(deserializer).map(Arc::new)
}

/// Restore the same line-offset sequence directly into shared slice storage.
fn deserialize_starts<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Arc<[i64]>, D::Error> {
    Vec::<i64>::deserialize(deserializer).map(Arc::from)
}
