//! Read the linked program's coordinate data when a panic needs it.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

const MAGIC: &[u8; 8] = b"INCNPOS1";
const FOOTER_LENGTH: usize = 16;
const MAX_POSITION_BYTES: usize = 64 * 1024 * 1024;

/// Open the executable itself. Oven includes the map inside its signed Mach-O string table or at the end of the
/// native file on other targets. The stable code image and an executable without projected Loaves have no table.
pub(super) fn read(caller: usize) -> Option<String> {
    let path = std::env::current_exe().ok()?;
    let mut image = File::open(path).ok()?;
    let file_length = image.metadata().ok()?.len();
    if super::native_cells::contains(&mut image, file_length, caller) {
        return None;
    }
    image.rewind().ok()?;
    let end = if cfg!(target_os = "macos") {
        macho_string_table_end(&mut image, file_length)?
    } else {
        file_length
    };
    read_table(&mut image, end)
}

/// Read a bounded footer and its UTF-8 bytes. Mach-O signing may append alignment zeros to the string table.
fn read_table(image: &mut File, end: u64) -> Option<String> {
    let mut tail = [0; FOOTER_LENGTH + 16];
    let avail = usize::try_from(end.min(tail.len() as u64)).ok()?;
    let offset = end.checked_sub(avail as u64)?;
    image.seek(SeekFrom::Start(offset)).ok()?;
    image.read_exact(&mut tail[..avail]).ok()?;
    let magic_end = tail[..avail].iter().rposition(|byte| *byte != 0)? + 1;
    let magic_start = magic_end.checked_sub(MAGIC.len())?;
    if tail.get(magic_start..magic_end)? != MAGIC {
        return None;
    }
    let footer = magic_end.checked_sub(FOOTER_LENGTH)?;
    let length = usize::try_from(u64::from_le_bytes(tail.get(footer..magic_start)?.try_into().ok()?)).ok()?;
    if length > MAX_POSITION_BYTES {
        return None;
    }
    let start = (offset + footer as u64).checked_sub(length as u64)?;
    image.seek(SeekFrom::Start(start)).ok()?;
    let mut rows = vec![0; length];
    image.read_exact(&mut rows).ok()?;
    String::from_utf8(rows).ok()
}

/// Locate the end of the little-endian Mach-O symbol string table without reading code or debug sections.
fn macho_string_table_end(image: &mut File, file_length: u64) -> Option<u64> {
    const MACHO_64: u32 = 0xfeed_facf;
    const LC_SYMTAB: u32 = 2;
    let mut header = [0; 32];
    image.read_exact(&mut header).ok()?;
    if u32_le(&header, 0)? != MACHO_64 {
        return None;
    }
    let command_count = u32_le(&header, 16)?;
    let command_end = 32 + u64::from(u32_le(&header, 20)?);
    let mut cursor = 32_u64;
    if command_end > file_length || u64::from(command_count) > (command_end - cursor) / 8 {
        return None;
    }
    for _ in 0..command_count {
        image.seek(SeekFrom::Start(cursor)).ok()?;
        let mut command = [0; 8];
        image.read_exact(&mut command).ok()?;
        let size = u64::from(u32_le(&command, 4)?);
        if size < 8 || cursor + size > command_end {
            return None;
        }
        if u32_le(&command, 0)? == LC_SYMTAB && size == 24 {
            let mut fields = [0; 16];
            image.read_exact(&mut fields).ok()?;
            let end = u64::from(u32_le(&fields, 8)?) + u64::from(u32_le(&fields, 12)?);
            return (end <= file_length).then_some(end);
        }
        cursor += size;
    }
    None
}

/// Read one exact 32-bit field from an already bounded Mach-O structure.
fn u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(offset..offset + 4)?.try_into().ok()?))
}
