//! Translate checked source coordinates across the documentation ranges omitted from native code.

use std::ops::Range;

use serde::{Deserialize, Serialize};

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

/// One checked documentation range and its fixed one-column stand-in.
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
    /// Build the map from the checker's ordered UTF-8 byte ranges and the very same source it checked.
    pub fn from_documentation(source: &str, documentation: Vec<Range<usize>>) -> Result<Self, String> {
        let mut elisions = Vec::with_capacity(documentation.len());
        let mut previous = 0;
        let mut authored = SourceCoordinate::START;
        let mut native = SourceCoordinate::START;
        for bytes in documentation {
            let code = source
                .get(previous..bytes.start)
                .ok_or("unordered documentation ranges")?;
            let document = source
                .get(bytes.clone())
                .ok_or("documentation is outside the checked source")?;
            if !document.starts_with(['"', '\'']) {
                return Err("documentation range does not start at a string literal".into());
            }
            // Scan retained code once. If it has a newline both coordinates return to the same scalar column.
            let authored_start = authored.after(code);
            let native_start = authored_start.at(authored, native);
            let authored_end = authored_start.after(document);
            let native_end = SourceCoordinate {
                column: native_start.column + 1,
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

    /// Replace checked documentation by one ASCII space, preserving all other byte sequences.
    pub fn project_text(&self, source: String) -> Result<String, String> {
        if self.elisions.is_empty() {
            return Ok(source);
        }
        let removed = self.elisions.iter().map(|range| range.bytes.len() - 1).sum::<usize>();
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
            let documentation = source.get(range.bytes.clone()).ok_or("unmatched documentation range")?;
            if !documentation.starts_with(['"', '\'']) {
                return Err("documentation range differs from checked source".into());
            }
            write(code);
            write(" ");
            previous = range.bytes.end;
        }
        write(source.get(previous..).ok_or("truncated native source capture")?);
        Ok(())
    }

    /// Project an authored position to the native source, using the last preceding documentation replacement.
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

#[cfg(test)]
mod tests {
    use super::{NativePositionMap, SourceCoordinate};

    /// Docstrings with matching code retain native bytes and code positions across newlines and Unicode scalars.
    #[test]
    fn native_positions_round_trip_after_documentation_edits() -> Result<(), String> {
        let map = |documentation: &str| {
            let code = format!(
                "def first() -> int:\n    {documentation}\n    return 1\n\ndef second() -> int:\n    return 2\n"
            );
            let start = code.find(documentation).ok_or("missing documentation")?;
            let range = start..start + documentation.len();
            Ok::<_, String>((NativePositionMap::from_documentation(&code, vec![range])?, code))
        };
        let (original, one_line) = map("\"\"\"Résumé\"\"\"")?;
        let (edited, three_lines) = map("\"\"\"Résumé\n\n    文𐀀\"\"\"")?;
        assert_eq!(original.project_text(one_line)?, edited.project_text(three_lines)?);
        let point = |line, column| SourceCoordinate { line, column };
        assert_eq!(original.native(point(5, 5)), point(5, 5));
        assert_eq!(edited.native(point(7, 5)), point(5, 5));
        assert_eq!(edited.authored(point(5, 5)), point(7, 5));
        assert_eq!(edited.authored(edited.native(point(4, 10))), point(4, 10));
        assert_eq!(edited.native(point(3, 1)), point(2, 5));
        assert_eq!(edited.authored(point(2, 5)), point(2, 5));
        Ok(())
    }
}
