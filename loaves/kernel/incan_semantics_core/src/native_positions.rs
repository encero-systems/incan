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

/// One-based source position inside the compiler: the column counts UTF-8 bytes from the start of the line, as rustc's
/// spans and debug information do and as a slice of the source needs. A position shown to a person is a
/// [`ScalarCoordinate`]; [`scalar_column`] is the one conversion.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SourceCoordinate {
    /// One-based line number.
    pub line: i64,
    /// One-based byte column within the line.
    pub column: i64,
}

/// One-based source position for a person: the column counts Unicode scalar values (characters) from the start of the
/// line, as editors show it. It is made only by [`scalar_column`] or read from a record that stores it beside the byte
/// column.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ScalarCoordinate {
    /// One-based line number.
    pub line: i64,
    /// One-based scalar column within the line.
    pub column: i64,
}

/// The one-based character column of the one-based byte column `column` in `line`, the text of one line from its
/// start. A column past the line's end, or one inside a character, has none: no valid position produces it.
pub fn scalar_column(line: &str, column: i64) -> Option<i64> {
    let before = line.get(..usize::try_from(column.checked_sub(1)?).ok()?)?;
    i64::try_from(before.chars().count()).ok()?.checked_add(1)
}

/// The position a person reads for compiler position `at` of `source`: the same line, its column in characters. A
/// position outside its line, or inside a character, has none.
pub fn scalar_coordinate(source: &str, at: SourceCoordinate) -> Option<ScalarCoordinate> {
    let index = usize::try_from(at.line.checked_sub(1)?).ok()?;
    let line = source.get(first_line_start(source)..)?.split('\n').nth(index)?;
    Some(ScalarCoordinate {
        line: at.line,
        column: scalar_column(line, at.column)?,
    })
}

/// One end of a source elision: its line, and its column both in bytes and in characters, observed in one scan of
/// the line, so either kind of column maps through the anchors of its own kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct AnchorPoint {
    /// The position the compiler uses, in bytes.
    pub bytes: SourceCoordinate,
    /// The same position as a person reads it, in characters.
    pub scalars: ScalarCoordinate,
}

impl AnchorPoint {
    /// The start of a source file in either coordinate system.
    pub const START: Self = Self {
        bytes: SourceCoordinate { line: 1, column: 1 },
        scalars: ScalarCoordinate { line: 1, column: 1 },
    };

    /// Advance over exact source text in one pass, counting each character's bytes and the character itself.
    fn after(self, text: &str) -> Self {
        let mut point = self;
        for character in text.chars() {
            if character == '\n' {
                point.bytes.line += 1;
                point.bytes.column = 1;
                point.scalars.line += 1;
                point.scalars.column = 1;
            } else {
                point.bytes.column += i64::try_from(character.len_utf8()).unwrap_or(4);
                point.scalars.column += 1;
            }
        }
        point
    }

    /// The point `columns` columns of both kinds to the right on the same line; the columns are ASCII spaces.
    fn right(self, columns: i64) -> Self {
        let mut point = self;
        point.bytes.column += columns;
        point.scalars.column += columns;
        point
    }

    /// Translate a retained position relative to a pair of corresponding anchors, each kind of column by its own kind.
    fn at(self, from: Self, to: Self) -> Self {
        let scalars = translate(
            (self.scalars.line, self.scalars.column),
            (from.scalars.line, from.scalars.column),
            (to.scalars.line, to.scalars.column),
        );
        Self {
            bytes: self.bytes.at(from.bytes, to.bytes),
            scalars: ScalarCoordinate {
                line: scalars.0,
                column: scalars.1,
            },
        }
    }
}

impl SourceCoordinate {
    /// The start of a source file.
    pub const START: Self = Self { line: 1, column: 1 };

    /// Translate a retained position relative to a pair of corresponding anchors.
    fn at(self, from: Self, to: Self) -> Self {
        let (line, column) = translate((self.line, self.column), (from.line, from.column), (to.line, to.column));
        Self { line, column }
    }
}

/// Move a `(line, column)` point by the distance between two corresponding anchors: every line moves, and a column
/// moves only on the anchor's own line.
fn translate(point: (i64, i64), from: (i64, i64), to: (i64, i64)) -> (i64, i64) {
    let column = if point.0 == from.0 {
        point.1 - from.1 + to.1
    } else {
        point.1
    };
    (point.0 - from.0 + to.0, column)
}

/// One source elision and the anchors on either side of it in both views.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Elision {
    pub(crate) bytes: Range<usize>,
    pub(crate) authored_start: AnchorPoint,
    pub(crate) authored_end: AnchorPoint,
    pub(crate) native_start: AnchorPoint,
    pub(crate) native_end: AnchorPoint,
}

/// A source-file position map. Coordinates in retained code are reversible. The elided text maps to its
/// single native anchor, which represents the start of the authored documentation when read back.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativePositionMap {
    pub(crate) elisions: Vec<Elision>,
}

impl NativePositionMap {
    /// Restore already checked elision coordinates from a declared compiler record, refusing crossed extents and
    /// endpoints before they can influence a native source registration. No source text is read or reconstructed.
    pub fn from_retained_elisions(elisions: Vec<(Range<usize>, [AnchorPoint; 4])>) -> Result<Self, String> {
        let mut previous_end = 0;
        let mut restored = Vec::with_capacity(elisions.len());
        for (bytes, [authored_start, authored_end, native_start, native_end]) in elisions {
            let points = [authored_start, authored_end, native_start, native_end];
            if bytes.start < previous_end
                || bytes.end <= bytes.start
                || authored_start >= authored_end
                || native_start > native_end
                || points.iter().any(|point| {
                    point.bytes.line < 1 || point.bytes.column < 1 || point.scalars.line < 1 || point.scalars.column < 1
                })
            {
                return Err("invalid retained source elisions; prepare the positioned native request again".into());
            }
            previous_end = bytes.end;
            restored.push(Elision {
                bytes,
                authored_start,
                authored_end,
                native_start,
                native_end,
            });
        }
        Ok(Self { elisions: restored })
    }

    /// Build from checked documentation, ordinary lexer trivia, and the exact source both stages saw.
    pub fn from_checked_source(
        source: &str,
        documentation: impl IntoIterator<Item = Range<usize>>,
        trivia: impl IntoIterator<Item = Range<usize>>,
    ) -> Result<Self, String> {
        let ranges = projection_ranges(source, documentation, trivia);
        let mut elisions = Vec::with_capacity(ranges.len());
        let mut previous = first_line_start(source);
        let mut authored = AnchorPoint::START;
        let mut native = AnchorPoint::START;
        for (bytes, retain_space) in ranges {
            let code = source
                .get(previous..bytes.start)
                .ok_or("unordered source elision ranges")?;
            let elided = source
                .get(bytes.clone())
                .ok_or("elision is outside the checked source")?;
            // Scan retained code once. If it has a newline both views return to the same columns.
            let authored_start = authored.after(code);
            let native_start = authored_start.at(authored, native);
            let authored_end = authored_start.after(elided);
            let native_end = native_start.right(i64::from(retain_space));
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
        let index = self
            .elisions
            .partition_point(|range| range.authored_start.bytes <= point);
        if index == 0 {
            return point;
        }
        let range = &self.elisions[index - 1];
        if point < range.authored_end.bytes {
            range.native_start.bytes
        } else {
            point.at(range.authored_end.bytes, range.native_end.bytes)
        }
    }

    /// Positions at the two ends of each elision, in authored and native coordinates.
    pub fn anchors(&self) -> impl Iterator<Item = [AnchorPoint; 4]> + '_ {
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
        let index = self.elisions.partition_point(|range| range.native_start.bytes <= point);
        if index == 0 {
            return point;
        }
        let range = &self.elisions[index - 1];
        if point < range.native_end.bytes {
            range.authored_start.bytes
        } else {
            point.at(range.native_end.bytes, range.authored_end.bytes)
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
    use super::{AnchorPoint, NativePositionMap, ScalarCoordinate, SourceCoordinate, scalar_column};

    /// A byte-order mark takes no column, and documentation on the first line is still a whole line. CRLF line breaks
    /// leave every coordinate and the number of native lines as LF ones do.
    #[test]
    fn a_byte_order_mark_and_crlf_leave_the_coordinates() -> Result<(), String> {
        let lf = "\"\"\"About.\"\"\"\nx = 1 # one\ny = 2\n";
        let anchors = |source: &str| -> Result<(Vec<[AnchorPoint; 4]>, String), String> {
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

    /// After characters of two, three and four bytes and a combining mark, behind a byte-order mark and with CRLF
    /// breaks, an anchor's byte column counts the bytes before it and its character column the characters, and a
    /// byte position before, between and after them maps through the anchors in bytes.
    #[test]
    fn columns_count_bytes_inside_and_characters_for_a_person() -> Result<(), String> {
        let lf = "x = 1\ny = \"é日😀e\u{301}\" \"\"\"Doc 日.\"\"\" + z\nw = 2\n";
        for source in [
            lf.to_owned(),
            lf.replace('\n', "\r\n"),
            format!("\u{FEFF}{lf}"),
            format!("\u{FEFF}{}", lf.replace('\n', "\r\n")),
        ] {
            let at = |text: &str| source.find(text).ok_or("missing text");
            let documentation = at("\"\"\"Doc")?..at(".\"\"\"")? + 4;
            let map = NativePositionMap::from_checked_source(&source, [documentation], [])?;
            let [authored_start, authored_end, native_start, native_end] = map.anchors().next().ok_or("no anchor")?;
            // `y = "é日😀e\u{301}" ` is 19 bytes and 12 characters; the documentation is 14 bytes and 12 characters.
            let point = |line, bytes, scalars| AnchorPoint {
                bytes: SourceCoordinate { line, column: bytes },
                scalars: ScalarCoordinate { line, column: scalars },
            };
            assert_eq!(authored_start, point(2, 20, 13), "{source:?}");
            assert_eq!(authored_end, point(2, 34, 25), "{source:?}");
            assert_eq!(
                (native_start, native_end),
                (point(2, 20, 13), point(2, 21, 14)),
                "{source:?}"
            );
            let byte = |line, column| SourceCoordinate { line, column };
            for column in [1, 5, 6, 8, 11, 15, 16, 18, 19, 20] {
                assert_eq!(map.native(byte(2, column)), byte(2, column), "{column} in {source:?}");
            }
            // `+` after the documentation: byte 35 authored, byte 22 native, on the same line.
            assert_eq!(map.native(byte(2, 35)), byte(2, 22), "{source:?}");
            assert_eq!(map.authored(byte(2, 22)), byte(2, 35), "{source:?}");
            assert_eq!(map.native(byte(3, 1)), byte(3, 1), "{source:?}");
        }
        let line = "y = \"é日😀e\u{301}\" + z";
        let scalars = [1, 5, 6, 8, 11, 15, 16, 18, 19, 20, 21].map(|column| scalar_column(line, column));
        let expected = [1, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14].map(Some);
        assert_eq!(scalars, expected);
        for inside in [7, 9, 10, 12, 13, 14, 17] {
            assert_eq!(scalar_column(line, inside), None, "{inside}");
        }
        assert_eq!(scalar_column(line, 23), Some(16));
        let source = format!("\u{FEFF}x = 1\r\n{line}\r\n");
        let shown = |line, column| super::scalar_coordinate(&source, SourceCoordinate { line, column });
        assert_eq!(shown(2, 20), Some(ScalarCoordinate { line: 2, column: 13 }));
        assert_eq!(shown(1, 5), Some(ScalarCoordinate { line: 1, column: 5 }));
        assert_eq!(shown(2, 9), None);
        assert_eq!(shown(4, 1), None);
        assert_eq!(scalar_column(line, 24), None);
        assert_eq!(scalar_column(line, 0), None);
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
