//! Translate checked source coordinates across documentation and trivia omitted from native code.

use std::ops::Range;

use serde::{Deserialize, Serialize};

/// The byte offset at which the first line of `source` starts. It is after a UTF-8 byte-order mark, which some editors
/// write at the start of a file: the mark is no part of the program, no editor shows it and rustc removes it, so it
/// takes no column, although every span counts its bytes.
pub fn first_line_start(source: &str) -> usize {
    const BYTE_ORDER_MARK: char = '\u{FEFF}';
    if source.starts_with(BYTE_ORDER_MARK) {
        BYTE_ORDER_MARK.len_utf8()
    } else {
        0
    }
}

/// One-based source position measured in Unicode scalar columns.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SourceCoordinate {
    /// One-based line number.
    pub line: i64,
    /// One-based scalar column within the line.
    pub column: i64,
}

impl SourceCoordinate {
    /// The start of a source file in either coordinate system.
    pub const START: Self = Self { line: 1, column: 1 };

    /// Advance over exact source text in one pass, as the checker counts lines and columns.
    fn after(self, text: &str) -> Self {
        let mut point = self;
        for character in text.chars() {
            if character == '\n' {
                point.line += 1;
                point.column = 1;
            } else {
                point.column += 1;
            }
        }
        point
    }

    /// Translate a retained position relative to a pair of corresponding anchors.
    fn at(self, from: Self, to: Self) -> Self {
        Self {
            line: self.line - from.line + to.line,
            column: if self.line == from.line {
                self.column - from.column + to.column
            } else {
                self.column
            },
        }
    }
}

/// One source elision and the anchors on either side of it in both views.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Elision {
    bytes: Range<usize>,
    authored_start: SourceCoordinate,
    authored_end: SourceCoordinate,
    native_start: SourceCoordinate,
    native_end: SourceCoordinate,
}

/// A source-file position map. Coordinates in retained code are reversible. The elided text maps to its
/// single native anchor, which represents the start of the authored documentation when read back.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativePositionMap {
    elisions: Vec<Elision>,
}

impl NativePositionMap {
    /// Build from checked documentation, ordinary lexer trivia, and the exact source both stages saw.
    pub fn from_checked_source(
        source: &str,
        documentation: impl IntoIterator<Item = Range<usize>>,
        trivia: impl IntoIterator<Item = Range<usize>>,
    ) -> Result<Self, String> {
        let ranges = projection_ranges(source, documentation, trivia);
        let mut elisions = Vec::with_capacity(ranges.len());
        let mut previous = first_line_start(source);
        let mut authored = SourceCoordinate::START;
        let mut native = SourceCoordinate::START;
        for (bytes, retain_space) in ranges {
            let code = source
                .get(previous..bytes.start)
                .ok_or("unordered source elision ranges")?;
            let elided = source
                .get(bytes.clone())
                .ok_or("elision is outside the checked source")?;
            // Scan retained code once. If it has a newline both coordinates return to the same scalar column.
            let authored_start = authored.after(code);
            let native_start = authored_start.at(authored, native);
            let authored_end = authored_start.after(elided);
            let native_end = SourceCoordinate {
                column: native_start.column + i64::from(retain_space),
                ..native_start
            };
            previous = bytes.end;
            authored = authored_end;
            native = native_end;
            elisions.push(Elision {
                bytes,
                authored_start,
                authored_end,
                native_start,
                native_end,
            });
        }
        Ok(Self { elisions })
    }

    /// Whether the authored and native files have identical text and coordinates.
    pub fn is_identity(&self) -> bool {
        self.elisions.is_empty()
    }

    /// Project the captured source, allocating only the retained bytes and documentation placeholders.
    pub fn project_text(&self, source: String) -> Result<String, String> {
        if self.elisions.is_empty() {
            return Ok(source);
        }
        let removed = self
            .elisions
            .iter()
            .map(|range| range.bytes.len() - usize::from(range.native_start != range.native_end))
            .sum::<usize>();
        let mut native = String::with_capacity(source.len().checked_sub(removed).ok_or("native source extent")?);
        self.write_projected(&source, |fragment| native.push_str(fragment))?;
        Ok(native)
    }

    /// Feed the native source bytes without allocating a second copy, for the input receipt and rustc alike.
    pub fn write_projected(&self, source: &str, mut write: impl FnMut(&str)) -> Result<(), String> {
        let mut previous = 0;
        for range in &self.elisions {
            let code = source
                .get(previous..range.bytes.start)
                .ok_or("unmatched native source capture")?;
            source.get(range.bytes.clone()).ok_or("unmatched source elision")?;
            write(code);
            if range.native_start != range.native_end {
                write(" ");
            }
            previous = range.bytes.end;
        }
        write(source.get(previous..).ok_or("truncated native source capture")?);
        Ok(())
    }

    /// Project an authored position to the native source, using the last preceding source elision.
    pub fn native(&self, point: SourceCoordinate) -> SourceCoordinate {
        let index = self.elisions.partition_point(|range| range.authored_start <= point);
        if index == 0 {
            return point;
        }
        let range = &self.elisions[index - 1];
        if point < range.authored_end {
            range.native_start
        } else {
            point.at(range.authored_end, range.native_end)
        }
    }

    /// Positions at the two ends of each elision, in authored and native coordinates.
    pub fn anchors(&self) -> impl Iterator<Item = [SourceCoordinate; 4]> + '_ {
        self.elisions.iter().map(|range| {
            [
                range.authored_start,
                range.authored_end,
                range.native_start,
                range.native_end,
            ]
        })
    }

    /// Byte ranges of the authored elisions, in the same order as their coordinate anchors.
    pub fn elided_ranges(&self) -> impl Iterator<Item = &Range<usize>> {
        self.elisions.iter().map(|range| &range.bytes)
    }

    /// Recover the position in the authored source from the current Loaf's position record.
    pub fn authored(&self, point: SourceCoordinate) -> SourceCoordinate {
        let index = self.elisions.partition_point(|range| range.native_start <= point);
        if index == 0 {
            return point;
        }
        let range = &self.elisions[index - 1];
        if point < range.native_end {
            range.authored_start
        } else {
            point.at(range.native_end, range.authored_end)
        }
    }
}

/// Merge overlapping lexer and parser ranges. Complete documentation and trivia lines disappear altogether.
/// A documentation range sharing its line with code keeps a space to preserve its token boundary.
fn projection_ranges(
    source: &str,
    documentation: impl IntoIterator<Item = Range<usize>>,
    trivia: impl IntoIterator<Item = Range<usize>>,
) -> Vec<(Range<usize>, bool)> {
    let mut ranges: Vec<_> = documentation
        .into_iter()
        .map(|range| {
            let line = complete_documentation_line(source, &range);
            match line {
                Some(line) => (line, false),
                None => (range, true),
            }
        })
        .chain(trivia.into_iter().map(|range| (range, false)))
        .filter(|(range, _)| !range.is_empty())
        .collect();
    ranges.sort_unstable_by_key(|(range, _)| range.start);
    let mut merged: Vec<(Range<usize>, bool)> = Vec::with_capacity(ranges.len());
    for (range, retain_space) in ranges {
        if let Some((previous, previous_space)) = merged.last_mut()
            && range.start < previous.end
        {
            previous.end = previous.end.max(range.end);
            *previous_space |= retain_space;
        } else {
            merged.push((range, retain_space));
        }
    }
    merged
}

/// Cover the full authored line when the checked string occupies it by itself. A prose edit that changes only the
/// string's width then leaves the emitted coordinate anchors equal as well as the native bytes.
fn complete_documentation_line(source: &str, documentation: &Range<usize>) -> Option<Range<usize>> {
    let before = source.get(..documentation.start)?;
    let start = before
        .rfind('\n')
        .map_or_else(|| first_line_start(source), |offset| offset + 1);
    if !before[start..].trim_matches([' ', '\t', '\r']).is_empty() {
        return None;
    }
    let literal = source.get(documentation.clone())?;
    if literal.ends_with('\n') {
        return Some(start..documentation.end);
    }
    let tail = source.get(documentation.end..)?;
    let (remainder, has_newline) = tail.split_once('\n').map_or((tail, false), |(line, _)| (line, true));
    let trailing = remainder.trim_matches([' ', '\t', '\r']);
    if trailing.is_empty() || trailing.starts_with('#') {
        return Some(start..documentation.end + remainder.len() + usize::from(has_newline));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{NativePositionMap, SourceCoordinate};

    /// A byte-order mark takes no column, and documentation on the first line is still a whole line. CRLF line breaks
    /// leave every coordinate and the number of native lines as LF ones do.
    #[test]
    fn a_byte_order_mark_and_crlf_leave_the_coordinates() -> Result<(), String> {
        let lf = "\"\"\"About.\"\"\"\nx = 1 # one\ny = 2\n";
        let anchors = |source: &str| -> Result<(Vec<[SourceCoordinate; 4]>, String), String> {
            let at = |text: &str| source.find(text).ok_or("missing text");
            let (documentation, comment) = (at("\"\"\"")?..at(".\"\"\"")? + 4, at(" # one")?..at(" # one")? + 6);
            let map = NativePositionMap::from_checked_source(source, [documentation], [comment])?;
            Ok((map.anchors().collect(), map.project_text(source.to_owned())?))
        };
        let (expected, text) = anchors(lf)?;
        assert_eq!(text, "x = 1\ny = 2\n");
        let crlf = lf.replace('\n', "\r\n");
        assert_eq!(
            anchors(&format!("\u{FEFF}{lf}"))?,
            (expected.clone(), format!("\u{FEFF}{text}"))
        );
        assert_eq!(anchors(&crlf)?, (expected.clone(), text.replace('\n', "\r\n")));
        assert_eq!(anchors(&format!("\u{FEFF}{crlf}"))?.0, expected);
        Ok(())
    }

    /// Consecutive deleted lines share one native anchor and restore to the retained token after both.
    #[test]
    fn native_positions_round_trip_after_trivia_edits() -> Result<(), String> {
        let source = "    first() # inline\n    # full line\n\n    second()\n";
        let inline = source.find(" # inline").ok_or("inline comment")?;
        let comment = source.find("    # full").ok_or("comment line")?;
        let blank = source.find("\n\n").ok_or("blank line")? + 1;
        let map = NativePositionMap::from_checked_source(
            source,
            [],
            [inline..comment - 1, comment..blank, blank..blank + 1],
        )?;
        assert_eq!(map.project_text(source.into())?, "    first()\n    second()\n");
        let authored = SourceCoordinate { line: 4, column: 5 };
        let native = SourceCoordinate { line: 2, column: 5 };
        assert_eq!(map.native(authored), native);
        assert_eq!(map.authored(native), authored);
        Ok(())
    }

    /// Docstrings with matching code retain native bytes and code positions across newlines and Unicode scalars.
    #[test]
    fn native_positions_round_trip_after_documentation_edits() -> Result<(), String> {
        let map = |documentation: &str| {
            let code = format!(
                "def first() -> int:\n    {documentation}\n    return 1\n\ndef second() -> int:\n    return 2\n"
            );
            let start = code.find(documentation).ok_or("missing documentation")?;
            let range = start..start + documentation.len();
            Ok::<_, String>((NativePositionMap::from_checked_source(&code, [range], [])?, code))
        };
        let (original, one_line) = map("\"\"\"Résumé\"\"\"")?;
        let (longer, _) = map("\"\"\"Much longer text\"\"\"")?;
        assert!(original.anchors().eq(longer.anchors()));
        let (edited, three_lines) = map("\"\"\"Résumé\n\n    文𐀀\"\"\"")?;
        assert_eq!(original.project_text(one_line)?, edited.project_text(three_lines)?);
        let point = |line, column| SourceCoordinate { line, column };
        assert_eq!(original.native(point(5, 5)), point(4, 5));
        assert_eq!(edited.native(point(7, 5)), point(4, 5));
        assert_eq!(edited.authored(point(4, 5)), point(7, 5));
        assert_eq!(edited.authored(edited.native(point(5, 10))), point(5, 10));
        assert_eq!(edited.native(point(3, 1)), point(2, 1));
        assert_eq!(edited.authored(point(2, 5)), point(5, 5));
        Ok(())
    }
}
