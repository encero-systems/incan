//! Recognize a live caller cell whose position the executable view already bound.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

const CELL_BYTES: usize = 24;

/// Test the actual Rust allocation against the live address of the compiler-owned section of this executable.
pub(super) fn contains(image: &mut File, length: u64, address: usize) -> bool {
    live_section(image, length).is_some_and(|(start, size)| {
        address
            .checked_sub(start)
            .is_some_and(|offset| offset <= size && CELL_BYTES <= size - offset)
    })
}

/// Resolve the executable's Mach-O section through the slide of the main image, even when the hook lives in a dylib.
#[cfg(all(target_os = "macos", target_pointer_width = "64"))]
fn live_section(image: &mut File, length: u64) -> Option<(usize, usize)> {
    use incan_std_primitives::__private::main_executable_slide;

    const MH_MAGIC_64: u32 = 0xfeed_facf;
    const SEGMENT_64: u32 = 0x19;
    const SECTION_BYTES: u64 = 80;
    let mut header = [0; 32];
    read_at(image, 0, &mut header)?;
    if u32_le(&header, 0)? != MH_MAGIC_64 {
        return None;
    }
    let count = u32_le(&header, 16)?;
    let bytes = u64::from(u32_le(&header, 20)?);
    if bytes > length.checked_sub(32)? || u64::from(count) > bytes / 8 {
        return None;
    }
    let end = 32 + bytes;
    let mut cursor = 32;
    for _ in 0..count {
        let mut command = [0; 8];
        read_at(image, cursor, &mut command)?;
        let size = u64::from(u32_le(&command, 4)?);
        if size < 8 || size > end.checked_sub(cursor)? {
            return None;
        }
        if u32_le(&command, 0)? == SEGMENT_64 && size >= 72 {
            let mut segment = [0; 72];
            read_at(image, cursor, &mut segment)?;
            if segment.get(8..24)? == b"__DATA\0\0\0\0\0\0\0\0\0\0" {
                let sections = u64::from(u32_le(&segment, 64)?);
                if sections * SECTION_BYTES != size - 72 {
                    return None;
                }
                for slot in 0..sections {
                    let mut section = [0; 80];
                    read_at(image, cursor + 72 + slot * SECTION_BYTES, &mut section)?;
                    if section.get(..16)? == b"__incan_loc\0\0\0\0\0" {
                        let base = usize::try_from(u64_le(&section, 32)?).ok()?;
                        let width = usize::try_from(u64_le(&section, 40)?).ok()?;
                        return Some((base.checked_add_signed(main_executable_slide())?, width));
                    }
                }
            }
        }
        cursor += size;
    }
    None
}

/// Resolve the executable's allocated ELF section relative to its process load bias.
#[cfg(all(target_os = "linux", target_pointer_width = "64", target_endian = "little"))]
fn live_section(image: &mut File, length: u64) -> Option<(usize, usize)> {
    use incan_std_primitives::__private::main_executable_load_bias;

    const HEADER_BYTES: u64 = 64;
    const SECTION_BYTES: u64 = 64;
    let mut header = [0; 64];
    read_at(image, 0, &mut header)?;
    if header.get(..7)? != b"\x7fELF\x02\x01\x01" || u16_le(&header, 58)? != 64 {
        return None;
    }
    let table = u64_le(&header, 40)?;
    let count = u64::from(u16_le(&header, 60)?);
    let names = u64::from(u16_le(&header, 62)?);
    if table < HEADER_BYTES || count * SECTION_BYTES > length.checked_sub(table)? || names == 0 || names >= count {
        return None;
    }
    let mut section = [0; 64];
    read_at(image, table + names * SECTION_BYTES, &mut section)?;
    let name_offset = u64_le(&section, 24)?;
    let name_size = u64_le(&section, 32)?;
    if u32_le(&section, 4)? != 3 || name_size > length.checked_sub(name_offset)? {
        return None;
    }
    const NAME: &[u8; 11] = b".incan_loc\0";
    let mut name = [0; 11];
    for slot in 1..count {
        read_at(image, table + slot * SECTION_BYTES, &mut section)?;
        let start = u64::from(u32_le(&section, 0)?);
        if NAME.len() as u64 > name_size.saturating_sub(start) {
            continue;
        }
        read_at(image, name_offset + start, &mut name)?;
        if name != *NAME {
            continue;
        }
        if u32_le(&section, 4)? != 1 || u64_le(&section, 8)? & 3 != 3 {
            return None;
        }
        let start = usize::try_from(u64_le(&section, 16)?).ok()?;
        let size = usize::try_from(u64_le(&section, 32)?).ok()?;
        return Some((start.checked_add(main_executable_load_bias()?)?, size));
    }
    None
}

/// Other target formats do not publish the caller-location section.
#[cfg(not(any(
    all(target_os = "macos", target_pointer_width = "64"),
    all(target_os = "linux", target_pointer_width = "64", target_endian = "little")
)))]
fn live_section(_: &mut File, _: u64) -> Option<(usize, usize)> {
    None
}

/// Read exactly one already selected header or section name within the running executable.
fn read_at(image: &mut File, offset: u64, bytes: &mut [u8]) -> Option<()> {
    image.seek(SeekFrom::Start(offset)).ok()?;
    image.read_exact(bytes).ok()
}

/// Open one exact little-endian 16-bit field from an ELF header.
#[cfg(target_os = "linux")]
fn u16_le(bytes: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(offset..offset + 2)?.try_into().ok()?))
}

/// Open one exact little-endian 32-bit field from the bounded image header data.
fn u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(offset..offset + 4)?.try_into().ok()?))
}

/// Open one exact little-endian 64-bit section address or extent.
fn u64_le(bytes: &[u8], offset: usize) -> Option<u64> {
    Some(u64::from_le_bytes(bytes.get(offset..offset + 8)?.try_into().ok()?))
}
