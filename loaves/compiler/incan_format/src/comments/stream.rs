//! Locate code in the normalized stream that formatting preserves, so comments follow their code through reflow.
//!
//! Formatting changes whitespace, line breaks, grouping parentheses, trailing commas, line continuations and quote
//! characters, and keeps every other character of the code in order. Removing those from the source and from the
//! formatted text leaves one stream; a source comment's offset in it names the formatted line it belongs beside,
//! however formatting wrapped, joined or reindented the code around it.

use std::collections::{HashMap, VecDeque, hash_map::Entry};

use super::scanner::{StringState, comment_start_index, reset_single_line_string_state};

/// The shortest needle, in stream bytes, that finds a formatted line again after the two streams diverge.
const RESYNC_NEEDLE: usize = 48;

/// How far past the cursor, in stream bytes, a formatted line is searched for after the streams diverge.
const RESYNC_WINDOW: usize = 1 << 16;

/// The stream bytes one formatted line's code covers.
#[derive(Clone, Copy)]
pub(super) struct LineRange {
    /// Offset of the line's first stream byte.
    pub start: usize,
    /// Offset just past the line's last stream byte; equal to `start` for a line such as a lone `)`.
    pub end: usize,
    /// Offset where an inline `match` arm's body starts, after its `=>`.
    pub arm_body: Option<usize>,
}

/// The formatted lines that were found in the source stream, in order, for locating comment offsets.
pub(super) struct AlignedLines {
    lines: Vec<(usize, LineRange)>,
}

impl AlignedLines {
    /// Align each line of `formatted` with the source `stream`.
    ///
    /// 1. Strip each line's comment and normalize its code.
    /// 2. Continue at the cursor when the stream continues with the line.
    /// 3. Otherwise find the line, followed by the lines after it, ahead of the cursor; a line that formatting
    ///    introduced or respelled is found nowhere and stays unaligned.
    pub fn new(stream: &str, formatted: &[&str]) -> Self {
        // 1. Normalized code per line; blank lines have none.
        let codes = LineCodes::new(formatted);
        let mut resync = Resync::new(stream);
        let mut cursor = 0usize;
        let mut lines = Vec::new();
        for (index, line) in codes.lines.iter().enumerate() {
            if !line.has_code {
                continue;
            }
            let code = codes.code(index);
            // 2. The stream continues with this line, or 3. it is found again after a divergence.
            let start = if stream[cursor..].starts_with(code) {
                Some(cursor)
            } else {
                resync.find(cursor, codes.needle(index))
            };
            let Some(start) = start else {
                continue;
            };
            cursor = start + code.len();
            let arm_body = inline_arm_body(formatted[index], start);
            lines.push((
                index,
                LineRange {
                    start,
                    end: cursor,
                    arm_body,
                },
            ));
        }
        Self { lines }
    }

    /// The range of formatted line `index`, when that line was aligned.
    pub fn range(&self, index: usize) -> Option<LineRange> {
        let position = self.lines.partition_point(|(line, _)| *line < index);
        self.lines
            .get(position)
            .filter(|(line, _)| *line == index)
            .map(|(_, range)| *range)
    }

    /// The first formatted line whose code ends after `offset`.
    pub fn ending_after(&self, offset: usize) -> Option<usize> {
        let position = self.lines.partition_point(|(_, range)| range.end <= offset);
        self.lines.get(position).map(|(line, _)| *line)
    }

    /// The first formatted line with no stream code that sits exactly at `offset`, such as a closing bracket.
    pub fn empty_at(&self, offset: usize) -> Option<usize> {
        let position = self.lines.partition_point(|(_, range)| range.end < offset);
        self.lines[position..]
            .iter()
            .take_while(|(_, range)| range.end == offset)
            .find(|(_, range)| range.start == offset)
            .map(|(line, _)| *line)
    }

    /// The last formatted line whose code ends exactly at `offset`, when that line holds code.
    pub fn ending_at(&self, offset: usize) -> Option<usize> {
        let position = self.lines.partition_point(|(_, range)| range.end <= offset);
        position
            .checked_sub(1)
            .and_then(|previous| self.lines.get(previous))
            .filter(|(_, range)| range.end == offset && range.start < offset)
            .map(|(line, _)| *line)
    }
}

/// Normalize code into the stream formatting preserves: no whitespace, parentheses, commas or line continuations, and
/// one quote character.
pub(super) fn normalize_code_for_stream(code: &str) -> String {
    normalized(code).collect()
}

/// Yield the code scalars retained in the comment stream.
fn normalized(code: &str) -> impl Iterator<Item = char> + '_ {
    code.chars()
        .filter(|ch| !ch.is_whitespace() && !matches!(ch, '(' | ')' | ',' | '\\'))
        .map(|ch| if ch == '\'' { '"' } else { ch })
}

struct LineCode {
    end: usize,
    has_code: bool,
}

/// Formatted code in one allocation. A candidate and its lookahead share the same bytes.
struct LineCodes {
    bytes: String,
    lines: Vec<LineCode>,
}

impl LineCodes {
    /// Normalize every line once, keeping the distinction between blank lines and lines containing only punctuation.
    fn new(lines: &[&str]) -> Self {
        let mut bytes = String::new();
        let mut codes = Vec::with_capacity(lines.len());
        let mut state = StringState::None;
        for line in lines {
            let comment = comment_start_index(line, &mut state);
            reset_single_line_string_state(&mut state);
            let code = comment.map_or(*line, |index| &line[..index]);
            bytes.extend(normalized(code));
            codes.push(LineCode {
                end: bytes.len(),
                has_code: !code.trim().is_empty(),
            });
        }
        Self { bytes, lines: codes }
    }

    /// Borrow the normalized text contributed by one formatted line.
    fn code(&self, index: usize) -> &str {
        &self.bytes[self.start(index)..self.lines[index].end]
    }

    /// Borrow a candidate through the first line boundary that completes its lookahead.
    fn needle(&self, index: usize) -> &str {
        let start = self.start(index);
        let target = start.saturating_add(RESYNC_NEEDLE);
        let boundary = self.lines[index..].partition_point(|line| line.end < target) + index;
        let end = self.lines.get(boundary).map_or(self.bytes.len(), |line| line.end);
        &self.bytes[start..end]
    }

    /// The end of the preceding line is the start of this one, even across blank lines.
    fn start(&self, index: usize) -> usize {
        index.checked_sub(1).map_or(0, |previous| self.lines[previous].end)
    }
}

/// Search one source window while unmatched formatted lines leave the source cursor in place.
struct Resync<'a> {
    stream: &'a str,
    stalled_at: Option<usize>,
    first: usize,
    next: usize,
    prefixes: HashMap<&'a [u8], PrefixPositions>,
}

/// Store a unique source position inline and allocate a queue only when the prefix recurs.
enum PrefixPositions {
    One(usize),
    Repeated(VecDeque<usize>),
}

impl PrefixPositions {
    /// Append the next occurrence in source order.
    fn push(&mut self, offset: usize) {
        match self {
            Self::One(first) => *self = Self::Repeated(VecDeque::from([*first, offset])),
            Self::Repeated(offsets) => offsets.push_back(offset),
        }
    }

    /// Retire the oldest occurrence and report whether this prefix has no live positions.
    fn retire(&mut self) -> bool {
        match self {
            Self::One(_) => true,
            Self::Repeated(offsets) => {
                offsets.pop_front();
                offsets.is_empty()
            }
        }
    }
}

impl<'a> Resync<'a> {
    /// Leave the index empty on the normal direct-alignment path.
    fn new(stream: &'a str) -> Self {
        Self {
            stream,
            stalled_at: None,
            first: 0,
            next: 0,
            prefixes: HashMap::new(),
        }
    }

    /// Find a full lookahead match at the earliest candidate in the bounded source window.
    fn find(&mut self, cursor: usize, needle: &str) -> Option<usize> {
        let mut limit = cursor.saturating_add(RESYNC_WINDOW).min(self.stream.len());
        while !self.stream.is_char_boundary(limit) {
            limit += 1;
        }
        if needle.len() > limit - cursor {
            return None;
        }
        if self.stalled_at.replace(cursor) != Some(cursor) || needle.len() < RESYNC_NEEDLE {
            return self.stream[cursor..limit].find(needle).map(|found| cursor + found);
        }
        self.advance_window(cursor, limit);
        let last = limit - needle.len();
        let matches = |start: usize| self.stream.as_bytes()[start..].starts_with(needle.as_bytes());
        match self.prefixes.get(&needle.as_bytes()[..RESYNC_NEEDLE])? {
            PrefixPositions::One(start) => (*start <= last && matches(*start)).then_some(*start),
            PrefixPositions::Repeated(offsets) => offsets
                .iter()
                .copied()
                .take_while(|&start| start <= last)
                .find(|&start| matches(start)),
        }
    }

    /// Retire the expired part and index only the newly covered prefixes of this monotonic window.
    fn advance_window(&mut self, cursor: usize, limit: usize) {
        let bytes = self.stream.as_bytes();
        for offset in self.first..cursor.min(self.next) {
            let prefix = &bytes[offset..offset + RESYNC_NEEDLE];
            if let Entry::Occupied(mut entry) = self.prefixes.entry(prefix)
                && entry.get_mut().retire()
            {
                entry.remove_entry();
            }
        }
        self.first = cursor;
        let end = limit - RESYNC_NEEDLE + 1;
        for offset in self.next.max(cursor)..end {
            let prefix = &bytes[offset..offset + RESYNC_NEEDLE];
            match self.prefixes.entry(prefix) {
                Entry::Vacant(entry) => {
                    entry.insert(PrefixPositions::One(offset));
                }
                Entry::Occupied(mut entry) => entry.get_mut().push(offset),
            }
        }
        self.next = end;
    }
}

/// The stream offset of an inline `match` arm's body on a formatted line that starts at `start`, split where comment
/// reattachment expands the arm.
fn inline_arm_body(line: &str, start: usize) -> Option<usize> {
    let (pattern, _body) = line.rsplit_once(" => ")?;
    Some(start + normalize_code_for_stream(pattern).len() + "=>".len())
}

#[cfg(test)]
mod tests {
    use super::{LineCodes, Resync};

    /// Multi-line lookahead keeps the original acceptance boundary through blank lines and shared UTF-8 prefixes.
    #[test]
    fn resync_checks_complete_candidates_and_moves_forward() {
        let prefix = "é".repeat(24);
        let stream = format!("before{prefix}first{prefix}second");
        let wanted = format!("{prefix}second");
        let mut resync = Resync::new(&stream);
        assert_eq!(resync.find(0, "missing"), None);
        assert_eq!(resync.find(0, &wanted), stream.find(&wanted));
        let later = "before".len() + prefix.len();
        let first = format!("{prefix}first");
        assert_eq!(resync.find(later, &wanted), stream.find(&wanted));
        assert_eq!(resync.find(later, &first), None);

        let codes = LineCodes::new(&["", "match (", "", "    )", "  # comment"]);
        assert!(!codes.lines[0].has_code);
        assert!(codes.lines[3].has_code);
        assert_eq!(codes.needle(1), "match");
    }
}
