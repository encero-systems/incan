//! Diagnostic coordinates in an authenticated governed-body fragment.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{CoverageReason, ExecutableRepresentationError, malformed};
use crate::{CanonicalSymbolId, HirSourceSpan};

/// Authenticated diagnostic facts from the dependency declarations selected for one compilation.
#[derive(Debug, Default)]
pub struct ExecutableDiagnosticFacts {
    /// Producer positions for the executable bodies that were loaded.
    pub sources: BTreeMap<CanonicalSymbolId, PublishedSource>,
    /// A declaration without a body can participate in context discovery until a checked call needs it.
    pub uncovered: BTreeMap<CanonicalSymbolId, CoverageReason>,
}

/// A producer-relative path and the byte offsets needed to locate forms within one published body.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishedSource {
    /// Path within the producing Loaf, never the build machine's absolute path.
    pub file: String,
    first_line: usize,
    starts: Vec<usize>,
    end: usize,
}

/// A producer source lent to the executable publisher.
pub struct PublicationSource<'a> {
    /// Producer-relative path selected by the compilation.
    pub file: &'a str,
    /// The exact text from which the producer's spans were minted.
    pub text: &'a str,
}

/// Zero is reserved for tagged trailers. Tag one belongs to linked layouts.
const HEADER: &[u8] = &[0, 2];

impl PublishedSource {
    /// Map an authored byte offset through the producer's line index.
    pub fn location(&self, offset: usize) -> Option<(usize, usize)> {
        if offset > self.end {
            return None;
        }
        let line = self.starts.partition_point(|start| *start <= offset).checked_sub(1)?;
        Some((self.first_line + line, (offset - self.starts[line]).checked_add(1)?))
    }

    /// Store only lines intersecting the declaration, using the index shared by all bodies in its module.
    pub fn from_index(file: &str, starts: &[usize], span: HirSourceSpan) -> Self {
        let first = starts.partition_point(|start| *start <= span.start).saturating_sub(1);
        let end = starts.partition_point(|start| *start <= span.end);
        Self {
            file: file.to_owned(),
            first_line: first + 1,
            starts: starts[first..end].to_vec(),
            end: span.end,
        }
    }

    /// Encode the bounded index slice in its own trailer.
    pub(super) fn append(&self, bytes: &mut Vec<u8>) -> Result<(), ExecutableRepresentationError> {
        bytes.extend(HEADER);
        bytes.extend(postcard::to_allocvec(self).map_err(|error| malformed(error.to_string()))?);
        Ok(())
    }

    /// Read the optional trailer without touching any other fragment.
    pub(super) fn read(bytes: &[u8]) -> Result<(Option<Self>, &[u8]), ExecutableRepresentationError> {
        let Some(encoded) = bytes.strip_prefix(HEADER) else {
            return Ok((None, bytes));
        };
        let (source, remainder): (Self, _) =
            postcard::take_from_bytes(encoded).map_err(|error| malformed(error.to_string()))?;
        if source.file.is_empty()
            || source.first_line == 0
            || source.first_line.checked_add(source.starts.len()).is_none()
            || source.starts.is_empty()
            || source.starts.windows(2).any(|lines| lines[0] >= lines[1])
            || source.starts.last().is_some_and(|start| *start > source.end)
        {
            return Err(malformed("invalid published body source coordinates"));
        }
        Ok((Some(source), remainder))
    }
}

/// Build one line index from the producer's own checked source.
pub(super) fn line_starts(text: &str) -> Vec<usize> {
    std::iter::once(0)
        .chain(
            text.bytes()
                .enumerate()
                .filter_map(|(offset, byte)| (byte == b'\n').then_some(offset + 1)),
        )
        .collect()
}
