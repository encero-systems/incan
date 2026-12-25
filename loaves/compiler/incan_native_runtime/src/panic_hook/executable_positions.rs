//! Read the linked program's coordinate data once, when the first panic needs it.

use std::sync::OnceLock;

use super::position_index::PositionIndex;

const MAGIC: &[u8; 8] = b"INCNPOS1";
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

/// Oven appends the table to the end of the native file on targets other than macOS.
#[cfg(not(all(target_os = "macos", target_pointer_width = "64")))]
fn index() -> Option<PositionIndex> {
    use std::io::{Read, Seek, SeekFrom};

    let (mut image, end) = open()?;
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
}
