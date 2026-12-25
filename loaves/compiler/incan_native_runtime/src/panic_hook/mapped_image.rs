//! Read the running macOS program's own Mach-O image where the kernel mapped it.
//!
//! The main executable's header, its load commands and its `__LINKEDIT` segment stay mapped for the life of the
//! process. The hook reads them from memory, so it needs no file, path or right, and a program whose file was moved or
//! deleted after it started still finds its positions. The standard primitives own the raw reads, each bounded by the
//! image itself; this module walks the load commands, once, and parses the bytes the primitives return.
//!
//! Windows has no such mapped table: Oven appends it to the program's file, which Windows never maps, so the hook reads
//! the file there, at the path the running program has now.

pub(super) use incan_std_primitives::__private::main_executable_load_commands as load_commands;
use incan_std_primitives::__private::main_executable_mapped_segment;

const HEADER_BYTES: usize = 32;
const LC_SEGMENT_64: u32 = 0x19;
const LC_SYMTAB: u32 = 0x2;
const SEGMENT_BYTES: usize = 72;
const SYMTAB_BYTES: usize = 24;
const LINKEDIT: &[u8; 16] = b"__LINKEDIT\0\0\0\0\0\0";

/// Each load command of `image` as its kind and its bytes; the walk ends at the first malformed command.
pub(super) fn commands(image: &[u8]) -> impl Iterator<Item = (u32, &[u8])> {
    let count = u32_le(image, 16).unwrap_or(0);
    let mut cursor = HEADER_BYTES;
    (0..count).map_while(move |_| {
        let size = usize::try_from(u32_le(image, cursor.checked_add(4)?)?).ok()?;
        if size < 8 {
            return None;
        }
        let command = image.get(cursor..cursor.checked_add(size)?)?;
        cursor += size;
        Some((u32_le(command, 0)?, command))
    })
}

/// The mapped `__LINKEDIT` bytes from the segment's start to the end of the string table, where Oven puts the position
/// footer; `None` when the table does not end inside the segment's mapped size.
pub(super) fn position_region() -> Option<&'static [u8]> {
    let (segment, length) = table_extent(load_commands()?)?;
    main_executable_mapped_segment(segment)?.get(..length)
}

/// The `__LINKEDIT` segment command of a header and its load commands, `image`, and how far into that segment the
/// string table ends, from one walk of the commands. `None` when the commands are malformed, either command is missing,
/// or the table ends before the segment starts or past its mapped size.
fn table_extent(image: &[u8]) -> Option<(&[u8], usize)> {
    let mut segment = None;
    let mut table_end = None;
    for (kind, command) in commands(image) {
        if kind == LC_SEGMENT_64 && command.len() >= SEGMENT_BYTES && command.get(8..24)? == LINKEDIT {
            segment = Some(command);
        }
        if kind == LC_SYMTAB && command.len() == SYMTAB_BYTES {
            table_end = u64::from(u32_le(command, 16)?).checked_add(u64::from(u32_le(command, 20)?));
        }
    }
    let segment = segment?;
    let length = table_end?.checked_sub(u64_le(segment, 40)?)?;
    if length > u64_le(segment, 32)? {
        return None;
    }
    Some((segment, usize::try_from(length).ok()?))
}

/// Read one exact little-endian 32-bit field from bounded Mach-O bytes.
pub(super) fn u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(offset..offset.checked_add(4)?)?.try_into().ok()?,
    ))
}

/// Read one exact little-endian 64-bit field from bounded Mach-O bytes.
pub(super) fn u64_le(bytes: &[u8], offset: usize) -> Option<u64> {
    Some(u64::from_le_bytes(
        bytes.get(offset..offset.checked_add(8)?)?.try_into().ok()?,
    ))
}

#[cfg(test)]
mod tests {
    use super::{LC_SEGMENT_64, LC_SYMTAB, LINKEDIT, table_extent};

    /// How far into the link-edit segment the string table of `image` ends.
    fn table_length(image: &[u8]) -> Option<usize> {
        table_extent(image).map(|(_, length)| length)
    }

    /// A header with `count` commands followed by them; `sizeofcmds` is their whole length.
    fn image(count: u32, commands: &[Vec<u8>]) -> Vec<u8> {
        let body = commands.concat();
        let mut bytes = vec![0; 32];
        bytes[..4].copy_from_slice(&0xfeed_facf_u32.to_le_bytes());
        bytes[16..20].copy_from_slice(&count.to_le_bytes());
        bytes[20..24].copy_from_slice(&(body.len() as u32).to_le_bytes());
        bytes.extend(body);
        bytes
    }

    /// A 72-byte `LC_SEGMENT_64` with `name`, its address, mapped size and file offset.
    fn segment(name: &[u8; 16], address: u64, mapped: u64, offset: u64) -> Vec<u8> {
        let mut bytes = vec![0; 72];
        bytes[..4].copy_from_slice(&LC_SEGMENT_64.to_le_bytes());
        bytes[4..8].copy_from_slice(&72_u32.to_le_bytes());
        bytes[8..24].copy_from_slice(name);
        bytes[24..32].copy_from_slice(&address.to_le_bytes());
        bytes[32..40].copy_from_slice(&mapped.to_le_bytes());
        bytes[40..48].copy_from_slice(&offset.to_le_bytes());
        bytes
    }

    /// A 24-byte `LC_SYMTAB` whose string table starts at `strings` and holds `size` bytes.
    fn symtab(strings: u32, size: u32) -> Vec<u8> {
        let mut bytes = vec![0; 24];
        bytes[..4].copy_from_slice(&LC_SYMTAB.to_le_bytes());
        bytes[4..8].copy_from_slice(&24_u32.to_le_bytes());
        bytes[16..20].copy_from_slice(&strings.to_le_bytes());
        bytes[20..24].copy_from_slice(&size.to_le_bytes());
        bytes
    }

    /// The table's length runs from the segment start to the table's end, and every malformed image is refused.
    #[test]
    fn the_position_region_is_bounded_by_the_mapped_segment() {
        let linkedit = segment(LINKEDIT, 0x1_0000, 0x4000, 0x8000);
        let good = image(2, &[linkedit.clone(), symtab(0x8100, 0x1000)]);
        assert_eq!(table_length(&good), Some(0x1100));
        let past = image(2, &[linkedit.clone(), symtab(0x8100, 0x4000)]);
        assert_eq!(table_length(&past), None, "a table that ends past the mapped size");
        let before = image(2, &[segment(LINKEDIT, 0x1_0000, 0x4000, 0x9000), symtab(0x8000, 0x100)]);
        assert_eq!(
            table_length(&before),
            None,
            "a table that ends before the segment starts"
        );
        let mut short = symtab(0x8100, 0x1000);
        short[4..8].copy_from_slice(&4_u32.to_le_bytes());
        assert_eq!(
            table_length(&image(2, &[linkedit.clone(), short])),
            None,
            "a command size under 8"
        );
        let mut overlong = symtab(0x8100, 0x1000);
        overlong[4..8].copy_from_slice(&48_u32.to_le_bytes());
        assert_eq!(
            table_length(&image(2, &[linkedit.clone(), overlong])),
            None,
            "a command past `sizeofcmds`"
        );
        let text = image(
            2,
            &[
                segment(b"__TEXT\0\0\0\0\0\0\0\0\0\0", 0, 0x4000, 0x8000),
                symtab(0x8100, 1),
            ],
        );
        assert_eq!(table_length(&text), None, "no link-edit segment");
        let mut wrong = symtab(0x8100, 0x1000);
        wrong.extend_from_slice(&[0; 8]);
        wrong[4..8].copy_from_slice(&32_u32.to_le_bytes());
        assert_eq!(
            table_length(&image(2, &[linkedit, wrong])),
            None,
            "a string-table command of the wrong size"
        );
    }

    /// The test executable itself is mapped, so its own load commands and link-edit region are readable.
    #[test]
    fn the_running_image_is_read_from_memory() -> Result<(), String> {
        let image = super::load_commands().ok_or("the main executable's header is not mapped")?;
        assert!(super::commands(image).any(|(kind, _)| kind == LC_SYMTAB));
        let region =
            super::position_region().ok_or("the string table does not end inside the mapped link-edit segment")?;
        assert!(!region.is_empty());
        Ok(())
    }

    /// A segment command that is not one of the running image's own load commands maps nothing.
    #[test]
    fn only_the_images_own_segment_command_is_mapped() {
        let copied = segment(LINKEDIT, 0x1_0000, 0x4000, 0x8000);
        assert!(incan_std_primitives::__private::main_executable_mapped_segment(&copied).is_none());
    }
}
