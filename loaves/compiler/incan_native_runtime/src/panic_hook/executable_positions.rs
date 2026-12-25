//! Read the linked program's coordinate data once, when the first panic needs it.

use std::sync::OnceLock;

use super::position_index::PositionIndex;

/// 2: each point of a row holds its line, byte column and character column; 1 held a line and a character column.
const MAGIC: &[u8; 8] = b"INCNPOS2";
const FOOTER_LENGTH: usize = 16;
const TAIL_BYTES: usize = FOOTER_LENGTH + 16;
const MAX_POSITION_BYTES: usize = 64 * 1024 * 1024;

/// The authored point of a native caller location, or `None` when the executable already bound it or has no table.
///
/// The running executable does not change, so its caller-cell section and its indexed table are each read at most
/// once per process and shared by every later panic on every thread.
pub(super) fn authored(caller: usize, source: &str, native: (i64, i64)) -> Option<(i64, i64)> {
    static CELLS: OnceLock<Option<(usize, usize)>> = OnceLock::new();
    static TABLE: OnceLock<Option<PositionIndex>> = OnceLock::new();
    let cells = *CELLS.get_or_init(live_cells);
    if cells.is_some_and(|section| super::native_cells::contains(section, caller)) {
        return None;
    }
    TABLE.get_or_init(index).as_ref()?.authored(source, native)
}

/// The caller-cell section of the image dyld mapped.
#[cfg(all(target_os = "macos", target_pointer_width = "64"))]
fn live_cells() -> Option<(usize, usize)> {
    super::native_cells::live_section(super::mapped_image::load_commands()?)
}

/// Oven puts the table at the end of the signed Mach-O string table, which dyld maps with `__LINKEDIT`.
/// The stable code image and an executable without projected Loaves have no table.
#[cfg(all(target_os = "macos", target_pointer_width = "64"))]
fn index() -> Option<PositionIndex> {
    let region = super::mapped_image::position_region()?;
    let offset = region.len().saturating_sub(TAIL_BYTES);
    let (start, length) = footer(&region[offset..], offset as u64)?;
    let start = usize::try_from(start).ok()?;
    PositionIndex::parse(std::str::from_utf8(region.get(start..start.checked_add(length)?)?).ok()?)
}

/// The caller-cell section named by the headers Windows mapped with the program.
#[cfg(all(windows, target_pointer_width = "64"))]
fn live_cells() -> Option<(usize, usize)> {
    use incan_std_primitives::__private::{main_executable_base, main_executable_headers};

    super::native_cells::live_section(main_executable_headers()?, main_executable_base()?)
}

/// The caller-cell section named by the running program's file.
#[cfg(not(all(any(target_os = "macos", windows), target_pointer_width = "64")))]
fn live_cells() -> Option<(usize, usize)> {
    let (mut image, length) = open()?;
    super::native_cells::live_section(&mut image, length)
}

/// Oven appends the table to the end of the native file on targets other than macOS. A signed Windows program has its
/// certificate table appended after it, so the search ends where that table starts.
#[cfg(not(all(target_os = "macos", target_pointer_width = "64")))]
fn index() -> Option<PositionIndex> {
    use std::io::{Read, Seek, SeekFrom};

    let (mut image, length) = open()?;
    let mut header = vec![0; PE_HEADER_BYTES.min(usize::try_from(length).ok()?)];
    image.read_exact(&mut header).ok()?;
    let end = certificate_start(&header, length).unwrap_or(length);
    let mut tail = [0; TAIL_BYTES];
    let avail = usize::try_from(end.min(TAIL_BYTES as u64)).ok()?;
    let offset = end - avail as u64;
    image.seek(SeekFrom::Start(offset)).ok()?;
    image.read_exact(&mut tail[..avail]).ok()?;
    let (start, length) = footer(&tail[..avail], offset)?;
    image.seek(SeekFrom::Start(start)).ok()?;
    let mut rows = vec![0; length];
    image.read_exact(&mut rows).ok()?;
    PositionIndex::parse(&String::from_utf8(rows).ok()?)
}

/// Open the running program with its length. On Linux that is `/proc/self/exe`, the inode the kernel runs, which no
/// rename or replacement of the program's path can change. On Windows it is the path the running file has now, as a
/// running program can be moved there and another put in its place.
#[cfg(not(all(target_os = "macos", target_pointer_width = "64")))]
fn open() -> Option<(std::fs::File, u64)> {
    #[cfg(target_os = "linux")]
    let program = std::path::PathBuf::from("/proc/self/exe");
    #[cfg(windows)]
    let program = incan_std_primitives::__private::main_executable_path().ok()?;
    #[cfg(not(any(target_os = "linux", windows)))]
    let program = std::env::current_exe().ok()?;
    let image = std::fs::File::open(program).ok()?;
    let length = image.metadata().ok()?.len();
    Some((image, length))
}

/// How much of the file's start [`certificate_start`] reads: the DOS header and, at the offset it names, the PE
/// headers up to the certificate table's entry.
const PE_HEADER_BYTES: usize = 4096;

/// Where a PE file's certificate table starts, when the file has one that ends the file: the table a code signature
/// appends, whose data-directory entry holds a file offset rather than an address. `None` for any other file, an ELF
/// program among them, and for a header that does not fit in `header`.
fn certificate_start(header: &[u8], length: u64) -> Option<u64> {
    const CERTIFICATE_ENTRY: usize = 4;
    if header.get(..2)? != b"MZ" {
        return None;
    }
    let pe = usize::try_from(u32::from_le_bytes(header.get(0x3C..0x40)?.try_into().ok()?)).ok()?;
    if header.get(pe..pe.checked_add(4)?)? != b"PE\0\0" {
        return None;
    }
    let optional = pe + 24;
    let (count_at, directories) = match u16::from_le_bytes(header.get(optional..optional + 2)?.try_into().ok()?) {
        0x10B => (optional + 92, optional + 96),
        0x20B => (optional + 108, optional + 112),
        _ => return None,
    };
    let count = u32::from_le_bytes(header.get(count_at..count_at + 4)?.try_into().ok()?);
    if usize::try_from(count).ok()? <= CERTIFICATE_ENTRY {
        return None;
    }
    let entry = directories + CERTIFICATE_ENTRY * 8;
    let start = u64::from(u32::from_le_bytes(header.get(entry..entry + 4)?.try_into().ok()?));
    let size = u64::from(u32::from_le_bytes(header.get(entry + 4..entry + 8)?.try_into().ok()?));
    (start > 0 && size > 0 && start.checked_add(size)? == length).then_some(start)
}

/// Locate the rows of the footer that ends `tail`, which starts at `offset` and may end in Mach-O alignment zeros:
/// their offset in the same coordinates and their length.
fn footer(tail: &[u8], offset: u64) -> Option<(u64, usize)> {
    let magic_end = tail.iter().rposition(|byte| *byte != 0)? + 1;
    let magic_start = magic_end.checked_sub(MAGIC.len())?;
    if tail.get(magic_start..magic_end)? != MAGIC {
        return None;
    }
    let footer = magic_end.checked_sub(FOOTER_LENGTH)?;
    let length = usize::try_from(u64::from_le_bytes(tail.get(footer..magic_start)?.try_into().ok()?)).ok()?;
    if length > MAX_POSITION_BYTES {
        return None;
    }
    Some(((offset + footer as u64).checked_sub(length as u64)?, length))
}

#[cfg(test)]
mod tests {
    /// The source of the row in the table that the test below appends.
    #[cfg(windows)]
    const SOURCE: &str = "source/loaves/models/src/keys.incn";

    /// Exit with 7 when the running program carries the table the test below appends, and with 8 when it does not.
    #[cfg(windows)]
    #[test]
    #[ignore = "started as a program of its own by a_program_reads_the_table_appended_to_its_file"]
    fn reads_its_own_table() {
        let found = super::authored(0, SOURCE, (40, 3));
        std::process::exit(if found == Some((3, 5)) { 7 } else { 8 });
    }

    /// A Windows program finds the table appended to the file it runs from, also when a signature's certificate table,
    /// at the next multiple of eight bytes, follows it. The same program without a table finds none.
    #[cfg(windows)]
    #[test]
    fn a_program_reads_the_table_appended_to_its_file() -> Result<(), Box<dyn std::error::Error>> {
        let rows = format!("{SOURCE}\t3\t5\t5\t3\t9\t9\t40\t1\t1\t40\t12\t12\n");
        let mut table = rows.clone().into_bytes();
        table.extend((rows.len() as u64).to_le_bytes());
        table.extend(super::MAGIC);
        let plain = std::fs::read(std::env::current_exe()?)?;
        let mut positioned = plain.clone();
        positioned.extend(&table);
        let appended = positioned.clone();
        positioned.resize(positioned.len().next_multiple_of(8), 0);
        let start = u32::try_from(positioned.len())?;
        let header = usize::try_from(u32::from_le_bytes(positioned[0x3C..0x40].try_into()?))?;
        let entry = header + 24 + 112 + 4 * 8;
        positioned[entry..entry + 4].copy_from_slice(&start.to_le_bytes());
        positioned[entry + 4..entry + 8].copy_from_slice(&24_u32.to_le_bytes());
        positioned.extend([0x5A; 24]);
        let programs = [
            ("plain", plain, 8),
            ("positioned", appended, 7),
            ("signed", positioned, 7),
        ];

        let folder = std::env::temp_dir().join(format!("incan-positions-{}", std::process::id()));
        std::fs::create_dir_all(&folder)?;
        let mut ended = Vec::new();
        for (name, image, _) in &programs {
            let program = folder.join(format!("{name}.exe"));
            std::fs::write(&program, image)?;
            let status = std::process::Command::new(&program)
                .args(["--ignored", "--exact"])
                .arg("panic_hook::executable_positions::tests::reads_its_own_table")
                .stdout(std::process::Stdio::null())
                .status();
            ended.push(status.map(|status| (*name, status.code())));
        }
        let _ = std::fs::remove_dir_all(&folder);
        for (status, (name, _, code)) in ended.into_iter().zip(&programs) {
            assert_eq!(status?, (*name, Some(*code)));
        }
        Ok(())
    }

    /// A table of the earlier form, whose points hold one column, is not read: its magic names no table, and its rows
    /// under the current magic are refused rather than read as other positions.
    #[test]
    fn a_table_of_the_earlier_form_is_not_read() {
        let rows = b"src/a.incn\t3\t5\t3\t9\t40\t1\t40\t12\n";
        let table = |magic: &[u8; 8]| {
            let mut image = b"code".to_vec();
            image.extend_from_slice(rows);
            image.extend_from_slice(&(rows.len() as u64).to_le_bytes());
            image.extend_from_slice(magic);
            image
        };
        let earlier = table(b"INCNPOS1");
        let offset = earlier.len() - super::TAIL_BYTES.min(earlier.len());
        assert_eq!(super::footer(&earlier[offset..], offset as u64), None);
        let current = table(super::MAGIC);
        assert_eq!(super::footer(&current[offset..], offset as u64), Some((4, rows.len())));
        let text = std::str::from_utf8(rows).unwrap_or_default();
        assert!(super::PositionIndex::parse(text).is_none());
    }

    /// A footer names the rows before it, and Mach-O alignment zeros after its magic are skipped.
    #[test]
    fn a_footer_names_its_rows_through_trailing_zeros() {
        let mut image = b"code".to_vec();
        image.extend_from_slice(b"rows");
        image.extend_from_slice(&4_u64.to_le_bytes());
        image.extend_from_slice(super::MAGIC);
        image.extend_from_slice(&[0; 6]);
        let offset = image.len() - super::TAIL_BYTES.min(image.len());
        assert_eq!(super::footer(&image[offset..], offset as u64), Some((4, 4)));
        image[1] ^= 1;
        assert_eq!(
            super::footer(&image[offset..], offset as u64),
            Some((4, 4)),
            "the rows are not inspected"
        );
        let mut longer = image.clone();
        longer[8..16].copy_from_slice(&9_u64.to_le_bytes());
        assert_eq!(
            super::footer(&longer[offset..], offset as u64),
            None,
            "rows that start before the table"
        );
        let last = image.len() - 7;
        image[last] = b'X';
        assert_eq!(super::footer(&image[offset..], offset as u64), None);
    }

    /// Build a PE32+ header whose certificate table starts at `start` with `size` bytes.
    fn pe_header(start: u32, size: u32) -> Vec<u8> {
        let mut header = vec![0; 512];
        header[..2].copy_from_slice(b"MZ");
        header[0x3C..0x40].copy_from_slice(&0x80_u32.to_le_bytes());
        header[0x80..0x84].copy_from_slice(b"PE\0\0");
        let optional = 0x80 + 24;
        header[optional..optional + 2].copy_from_slice(&0x20B_u16.to_le_bytes());
        header[optional + 108..optional + 112].copy_from_slice(&16_u32.to_le_bytes());
        let entry = optional + 112 + 4 * 8;
        header[entry..entry + 4].copy_from_slice(&start.to_le_bytes());
        header[entry + 4..entry + 8].copy_from_slice(&size.to_le_bytes());
        header
    }

    /// A signed program's position table is found before the certificate table that ends the file; an unsigned PE
    /// program, a certificate table that does not end the file, and an ELF program are searched to their end.
    #[test]
    fn a_signed_windows_program_is_searched_before_its_certificate_table() {
        assert_eq!(super::certificate_start(&pe_header(9000, 1000), 10_000), Some(9000));
        assert_eq!(super::certificate_start(&pe_header(0, 0), 10_000), None);
        assert_eq!(super::certificate_start(&pe_header(8000, 1000), 10_000), None);
        let mut elf = pe_header(9000, 1000);
        elf[..4].copy_from_slice(b"\x7fELF");
        assert_eq!(super::certificate_start(&elf, 10_000), None);
        assert_eq!(super::certificate_start(b"MZ", 10_000), None);
    }
}
