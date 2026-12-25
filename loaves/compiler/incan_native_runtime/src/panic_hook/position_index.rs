//! Index the executable's authored position rows by source file once, for every later panic to search.

use std::collections::HashMap;

/// One authored range and the native range the compiler generated for it, as `(line, column)` points whose columns
/// count characters, as a caller location of the program does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Anchor {
    authored_start: (i64, i64),
    authored_end: (i64, i64),
    native_start: (i64, i64),
    native_end: (i64, i64),
}

/// Each source file's anchors in native order, as the executable's position table lists them.
#[derive(Debug, Default)]
pub(super) struct PositionIndex {
    files: HashMap<Box<str>, Vec<Anchor>>,
}

impl PositionIndex {
    /// Parse every row once. Oven writes only complete rows, so a malformed row refuses the whole table.
    pub(super) fn parse(rows: &str) -> Option<Self> {
        let mut files: HashMap<Box<str>, Vec<Anchor>> = HashMap::new();
        for row in rows.lines() {
            let Some((file, values)) = row.split_once('\t') else {
                continue;
            };
            let anchor = Anchor::parse(values)?;
            match files.get_mut(file) {
                Some(anchors) => anchors.push(anchor),
                None => {
                    files.insert(file.into(), vec![anchor]);
                }
            }
        }
        for anchors in files.values_mut() {
            anchors.sort_by_key(|anchor| anchor.native_start);
        }
        Some(Self { files })
    }

    /// Map a native point to its authored point through the last anchor that starts at or before it.
    pub(super) fn authored(&self, source: &str, native: (i64, i64)) -> Option<(i64, i64)> {
        let anchors = self.files.get(source)?;
        let preceding = anchors.partition_point(|anchor| anchor.native_start <= native);
        let anchor = anchors.get(preceding.checked_sub(1)?)?;
        if native < anchor.native_end {
            return Some(anchor.authored_start);
        }
        let line = native.0 - anchor.native_end.0 + anchor.authored_end.0;
        let column = if native.0 == anchor.native_end.0 {
            native.1 - anchor.native_end.1 + anchor.authored_end.1
        } else {
            native.1
        };
        Some((line, column))
    }
}

impl Anchor {
    /// Read the four points that follow a row's file name, each as its line, its byte column and its character
    /// column, and keep the line and the character column. A row with more or fewer values is refused.
    fn parse(values: &str) -> Option<Self> {
        let mut values = values.split('\t').map(str::parse::<i64>);
        let mut point = || {
            let line = values.next()?.ok()?;
            let _bytes = values.next()?.ok()?;
            Some((line, values.next()?.ok()?))
        };
        let anchor = Self {
            authored_start: point()?,
            authored_end: point()?,
            native_start: point()?,
            native_end: point()?,
        };
        values.next().is_none().then_some(anchor)
    }
}

#[cfg(test)]
mod tests {
    use super::PositionIndex;

    /// Rows of two files, the first file's rows split across two runs as two Loaf records would write them.
    /// Each point is its line, byte column and character column; the byte columns differ where text of several bytes
    /// comes before the point.
    const ROWS: &str = concat!(
        "src/a.incn\t3\t7\t5\t3\t13\t9\t40\t1\t1\t40\t12\t12\n",
        "src/b.incn\t1\t1\t1\t1\t4\t4\t10\t1\t1\t10\t4\t4\n",
        "src/a.incn\t1\t1\t1\t1\t8\t8\t20\t5\t5\t20\t9\t9\n",
        "src/a.incn\t7\t2\t2\t8\t9\t6\t60\t3\t3\t62\t4\t4\n",
    );

    /// A point inside a native range reports its authored start; one after it keeps its offset from the range's end.
    #[test]
    fn a_native_point_maps_through_the_last_preceding_anchor() -> Result<(), &'static str> {
        let index = PositionIndex::parse(ROWS).ok_or("complete rows refused")?;
        assert_eq!(index.authored("src/a.incn", (20, 7)), Some((1, 1)));
        assert_eq!(index.authored("src/a.incn", (40, 11)), Some((3, 5)));
        assert_eq!(index.authored("src/a.incn", (40, 15)), Some((3, 12)));
        assert_eq!(index.authored("src/a.incn", (45, 2)), Some((8, 2)));
        assert_eq!(index.authored("src/a.incn", (62, 9)), Some((8, 11)));
        assert_eq!(index.authored("src/b.incn", (10, 2)), Some((1, 1)));
        Ok(())
    }

    /// A point before a file's first anchor, and a file the table does not list, have no authored position.
    #[test]
    fn unlisted_points_have_no_authored_position() -> Result<(), &'static str> {
        let index = PositionIndex::parse(ROWS).ok_or("complete rows refused")?;
        assert_eq!(index.authored("src/a.incn", (19, 1)), None);
        assert_eq!(index.authored("src/c.incn", (40, 1)), None);
        Ok(())
    }

    /// A row with a missing or unreadable coordinate refuses the table instead of selecting a wrong anchor.
    #[test]
    fn a_malformed_row_refuses_the_table() {
        assert!(PositionIndex::parse("src/a.incn\t1\t1\t1\t1\t8\t8\t20\t5\t5\t20\t9\n").is_none());
        assert!(PositionIndex::parse("src/a.incn\t1\t1\t1\t1\t8\t8\t20\t5\tfive\t20\t9\t9\n").is_none());
        assert!(PositionIndex::parse("src/a.incn\t1\t1\t1\t8\t20\t5\t20\t9\n").is_none());
        assert!(PositionIndex::parse("src/a.incn\t1\t1\t1\t1\t8\t8\t20\t5\t5\t20\t9\t9\t1\n").is_none());
        assert!(PositionIndex::parse("").is_some_and(|index| index.files.is_empty()));
    }
}
