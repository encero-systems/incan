//! Member names in the three `ar` forms rustc writes: BSD for Darwin, GNU for Linux and COFF for Windows.
//!
//! A BSD archive stores a long name at the start of its member (`#1/<length>`). GNU and COFF archives store long
//! names in a `//` name table and name a member by its offset there (`/<offset>`); GNU ends each table name with
//! `/\n`, COFF with a NUL byte. A COFF archive also opens with two linker members, both named `/`. Short names sit in
//! the header itself and end with `/` in the GNU and COFF forms. The table's form is read from its own bytes, never
//! from the target or the host.

use std::io::Read;

/// How a `//` name table ends each of its names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NameTableForm {
    /// The GNU form, as rustc writes for Linux: each name ends with `/\n`.
    Gnu,
    /// The COFF form, as rustc writes for Windows: each name ends with a NUL byte.
    Coff,
}

impl NameTableForm {
    /// The bytes that end each name in this form.
    fn terminator(self) -> &'static [u8] {
        match self {
            Self::Gnu => b"/\n",
            Self::Coff => b"\0",
        }
    }

    /// The form's name in a message.
    fn label(self) -> &'static str {
        match self {
            Self::Gnu => "GNU",
            Self::Coff => "Windows (COFF)",
        }
    }
}

/// An archive's `//` name table: where its bytes start in the archive, the bytes, and the form they end names in.
pub(super) struct NameTable {
    start: u64,
    names: Vec<u8>,
    form: NameTableForm,
}

impl NameTable {
    /// Read the table's form from how its first name ends: a NUL byte (COFF) or `/\n` (GNU), whichever comes first.
    pub(super) fn new(start: u64, names: Vec<u8>) -> Result<Self, String> {
        let form = names
            .iter()
            .enumerate()
            .find_map(|(index, byte)| match byte {
                0 => Some(NameTableForm::Coff),
                b'/' if names.get(index + 1) == Some(&b'\n') => Some(NameTableForm::Gnu),
                _ => None,
            })
            .ok_or("rlib name table ends no name, neither with `/\\n` (GNU) nor with NUL (Windows COFF)")?;
        Ok(Self { start, names, form })
    }

    /// The form the table ends its names in.
    pub(super) fn form(&self) -> NameTableForm {
        self.form
    }

    /// The name at `position` and where its bytes sit in the archive.
    fn name_at(&self, position: usize) -> Result<(&[u8], u64), String> {
        let label = self.form.label();
        let rest = self
            .names
            .get(position..)
            .filter(|rest| !rest.is_empty())
            .ok_or_else(|| format!("rlib long member name lies outside its {label} name table"))?;
        let terminator = self.form.terminator();
        let length = rest
            .windows(terminator.len())
            .position(|window| window == terminator)
            .ok_or_else(|| format!("rlib long member name is unterminated in its {label} name table"))?;
        let offset = u64::try_from(position)
            .ok()
            .and_then(|position| self.start.checked_add(position))
            .ok_or("rlib name table offset overflow")?;
        Ok((&rest[..length], offset))
    }
}

/// One member's name, where its bytes sit in the archive, and how many leading payload bytes it occupies.
pub(super) struct MemberName {
    pub(super) name: Vec<u8>,
    /// Where a long name's bytes sit, so a replacement of the same length can overwrite them; none for a header name.
    pub(super) offset: Option<u64>,
    /// Payload bytes the name takes: a BSD long name precedes the member's own data.
    pub(super) embedded: u64,
}

/// Read one member's name from its header's name `field`, in any of the three forms. `archive` stands at the
/// member's data, which starts at `data_start` and holds `size` bytes; `table` is the `//` table read before it.
/// The two COFF linker members and the GNU symbol table are named `/` and read as an empty name.
pub(super) fn member_name(
    archive: &mut impl Read,
    field: &str,
    data_start: u64,
    size: u64,
    table: Option<&NameTable>,
) -> Result<MemberName, Box<dyn std::error::Error>> {
    if let Some(length) = field.strip_prefix("#1/") {
        let length = length.trim().parse::<usize>()?;
        let embedded = u64::try_from(length)?;
        if embedded > size {
            return Err("rlib member name exceeds its member size".into());
        }
        let mut name = vec![0_u8; length];
        archive.read_exact(&mut name)?;
        name.truncate(name.iter().rposition(|byte| *byte != 0).map_or(0, |end| end + 1));
        return Ok(MemberName {
            name,
            offset: Some(data_start),
            embedded,
        });
    }
    let position = field
        .strip_prefix('/')
        .filter(|digits| !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()));
    if let Some(position) = position {
        let table = table.ok_or("rlib names a long member name before its name table")?;
        let (name, offset) = table.name_at(position.parse::<usize>()?)?;
        return Ok(MemberName {
            name: name.to_vec(),
            offset: Some(offset),
            embedded: 0,
        });
    }
    Ok(MemberName {
        name: field.trim_end_matches('/').as_bytes().to_vec(),
        offset: None,
        embedded: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::{NameTable, NameTableForm, member_name};
    use std::io::Cursor;

    /// A Windows rlib whose member names all fit their headers: rustc's `-Zno-codegen` output for a `no_std` crate.
    const SHORT_NAMES: &[u8] = include_bytes!("../fixtures/windows_rlib/short-names.rlib");
    /// A Windows rlib whose one object name needs the `//` table: rustc's output for a one-function crate.
    const NAME_TABLE: &[u8] = include_bytes!("../fixtures/windows_rlib/name-table.rlib");
    const COFF_OBJECT: &str = "coff_names.coff_names.7e3357fd3590ffb0-cgu.0.rcgu.o";

    /// One member as the archive walk reads it: the name, its stored offset, and the payload bytes the name takes.
    type MemberRead = (String, Option<u64>, u64);

    /// Walk every member of an archive the way the canonicalizer does, keeping the `//` table for the members after it.
    fn members(archive: &[u8]) -> Result<(Vec<MemberRead>, Option<NameTableForm>), Box<dyn std::error::Error>> {
        if !archive.starts_with(b"!<arch>\n") {
            return Err("fixture has no archive magic".into());
        }
        let mut offset = 8_usize;
        let mut table = None;
        let mut read = Vec::new();
        while offset < archive.len() {
            let header = archive.get(offset..offset + 60).ok_or("fixture header is truncated")?;
            let size = std::str::from_utf8(&header[48..58])?.trim().parse::<usize>()?;
            let field = std::str::from_utf8(&header[..16])?.trim();
            let data_start = offset + 60;
            let data = archive
                .get(data_start..data_start + size)
                .ok_or("fixture member is truncated")?;
            if field == "//" {
                table = Some(NameTable::new(u64::try_from(data_start)?, data.to_vec())?);
            } else {
                let mut cursor = Cursor::new(data);
                let member = member_name(
                    &mut cursor,
                    field,
                    u64::try_from(data_start)?,
                    u64::try_from(size)?,
                    table.as_ref(),
                )?;
                read.push((String::from_utf8(member.name)?, member.offset, member.embedded));
            }
            offset = data_start + size + size % 2;
        }
        Ok((read, table.map(|table| table.form())))
    }

    /// One `ar` member header: the name field, zero times and owners, mode 644 and the payload size.
    fn header(name: &str, size: usize) -> Vec<u8> {
        format!("{name:<16}{:<12}{:<6}{:<6}{:<8}{size:<10}`\n", 0, 0, 0, 644).into_bytes()
    }

    /// An archive with the given `//` table bytes and one member per name field, each holding `payload`.
    fn table_archive(table: &[u8], fields: &[&str], payload: &[u8]) -> Vec<u8> {
        let mut bytes = b"!<arch>\n".to_vec();
        bytes.extend(header("//", table.len()));
        bytes.extend(table);
        bytes.extend(std::iter::repeat_n(b'\n', table.len() % 2));
        for field in fields {
            bytes.extend(header(field, payload.len()));
            bytes.extend(payload);
            bytes.extend(std::iter::repeat_n(b'\n', payload.len() % 2));
        }
        bytes
    }

    /// rustc's Windows rlib without a name table: two linker members named `/`, then the metadata members.
    #[test]
    fn a_windows_archive_with_header_names_reads_every_member() -> Result<(), Box<dyn std::error::Error>> {
        let (read, form) = members(SHORT_NAMES)?;
        let names: Vec<&str> = read.iter().map(|(name, _, _)| name.as_str()).collect();
        assert_eq!(names, ["", "", "lib.rmeta", "lib.rmeta-link"]);
        assert!(
            read.iter()
                .all(|(_, offset, embedded)| offset.is_none() && *embedded == 0)
        );
        assert_eq!(form, None);
        Ok(())
    }

    /// rustc's Windows rlib whose object name sits in a NUL-terminated `//` table: the name and where it is stored.
    #[test]
    fn a_windows_archive_reads_its_object_name_from_the_nul_table() -> Result<(), Box<dyn std::error::Error>> {
        let (read, form) = members(NAME_TABLE)?;
        assert_eq!(form, Some(NameTableForm::Coff));
        let names: Vec<&str> = read.iter().map(|(name, _, _)| name.as_str()).collect();
        assert_eq!(names, ["", "", "lib.rmeta", "lib.rmeta-link", COFF_OBJECT]);
        let (_, offset, embedded) = &read[4];
        let offset = usize::try_from(offset.ok_or("the object name has no stored offset")?)?;
        assert_eq!(&NAME_TABLE[offset..offset + COFF_OBJECT.len()], COFF_OBJECT.as_bytes());
        assert_eq!(NAME_TABLE[offset + COFF_OBJECT.len()], 0);
        assert_eq!(*embedded, 0);
        Ok(())
    }

    /// The COFF table as rustc pads it (NUL, then `\n` to an even size) with two names, the second at a nonzero offset.
    #[test]
    fn a_windows_name_table_names_each_member_by_offset() -> Result<(), Box<dyn std::error::Error>> {
        let archive = table_archive(b"first-unit.rcgu.o\0second-unit.rcgu.o\0\n", &["/0", "/18"], b"object");
        let (read, form) = members(&archive)?;
        assert_eq!(form, Some(NameTableForm::Coff));
        let names: Vec<&str> = read.iter().map(|(name, _, _)| name.as_str()).collect();
        assert_eq!(names, ["first-unit.rcgu.o", "second-unit.rcgu.o"]);
        assert_eq!(read[1].1, Some(68 + 18));
        Ok(())
    }

    /// The GNU table, as rustc writes for Linux, keeps its `/\n` names.
    #[test]
    fn a_gnu_name_table_names_each_member_by_offset() -> Result<(), Box<dyn std::error::Error>> {
        let archive = table_archive(
            b"first-unit.rcgu.o/\nsecond-unit.rcgu.o/\n",
            &["/0", "/19", "short.o/"],
            b"object",
        );
        let (read, form) = members(&archive)?;
        assert_eq!(form, Some(NameTableForm::Gnu));
        let names: Vec<&str> = read.iter().map(|(name, _, _)| name.as_str()).collect();
        assert_eq!(names, ["first-unit.rcgu.o", "second-unit.rcgu.o", "short.o"]);
        assert_eq!(read[1].1, Some(68 + 19));
        Ok(())
    }

    /// The BSD form, as rustc writes for Darwin: the name precedes the data inside the member.
    #[test]
    fn a_bsd_member_name_precedes_its_data() -> Result<(), Box<dyn std::error::Error>> {
        let mut cursor = Cursor::new(b"unit.rcgu.o\0object".as_slice());
        let member = member_name(&mut cursor, "#1/12", 68, 18, None)?;
        assert_eq!(member.name, b"unit.rcgu.o");
        assert_eq!((member.offset, member.embedded), (Some(68), 12));
        Ok(())
    }

    /// A table that ends no name in either form is refused, naming both forms; so is a name whose terminator is lost.
    #[test]
    fn a_damaged_name_table_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let refusal = NameTable::new(68, b"unit.rcgu.o".to_vec())
            .err()
            .ok_or("an unterminated table was accepted")?;
        assert!(refusal.contains("GNU") && refusal.contains("COFF"), "{refusal}");
        let archive = table_archive(b"first-unit.rcgu.o\0second-unit.rcgu.o", &["/18"], b"object");
        let refusal = members(&archive)
            .err()
            .ok_or("a name without its NUL was accepted")?
            .to_string();
        assert_eq!(
            refusal,
            "rlib long member name is unterminated in its Windows (COFF) name table"
        );
        let archive = table_archive(b"first-unit.rcgu.o\0\n", &["/40"], b"object");
        let refusal = members(&archive)
            .err()
            .ok_or("an offset past the table was accepted")?
            .to_string();
        assert_eq!(
            refusal,
            "rlib long member name lies outside its Windows (COFF) name table"
        );
        Ok(())
    }
}
