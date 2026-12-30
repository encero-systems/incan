//! Recognize a live caller cell whose position the executable view already bound.

#[cfg(not(all(any(target_os = "macos", windows), target_pointer_width = "64")))]
use std::fs::File;
#[cfg(target_os = "linux")]
use std::io::{Read, Seek, SeekFrom};

const CELL_BYTES: usize = 24;

/// Test the actual Rust allocation against the live address of the compiler-owned section of this executable.
pub(super) fn contains((start, size): (usize, usize), address: usize) -> bool {
    address
        .checked_sub(start)
        .is_some_and(|offset| offset <= size && CELL_BYTES <= size - offset)
}

/// Resolve the executable's mapped Mach-O section through the slide of the main image, even when the hook lives in a
/// dylib.
#[cfg(all(target_os = "macos", target_pointer_width = "64"))]
pub(super) fn live_section(image: &'static [u8]) -> Option<(usize, usize)> {
    use super::mapped_image::{commands, u32_le, u64_le};
    use incan_std_primitives::__private::main_executable_slide;

    const SEGMENT_64: u32 = 0x19;
    const SECTION_BYTES: usize = 80;
    for (kind, segment) in commands(image) {
        if kind != SEGMENT_64 || segment.len() < 72 || segment.get(8..24)? != b"__DATA\0\0\0\0\0\0\0\0\0\0" {
            continue;
        }
        let sections = usize::try_from(u32_le(segment, 64)?).ok()?;
        if sections.checked_mul(SECTION_BYTES)? != segment.len() - 72 {
            return None;
        }
        for section in segment[72..].chunks_exact(SECTION_BYTES) {
            if section.get(..16)? == b"__incan_loc\0\0\0\0\0" {
                let base = usize::try_from(u64_le(section, 32)?).ok()?;
                let width = usize::try_from(u64_le(section, 40)?).ok()?;
                return Some((base.checked_add_signed(main_executable_slide())?, width));
            }
        }
    }
    None
}

/// Resolve the executable's allocated ELF section relative to its process load bias.
#[cfg(all(target_os = "linux", target_pointer_width = "64", target_endian = "little"))]
pub(super) fn live_section(image: &mut File, length: u64) -> Option<(usize, usize)> {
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

/// Resolve the mapped COFF section of the running Windows program: `image` holds its headers and section table, and
/// `base` is where Windows mapped it. A COFF section name holds at most 8 characters, so the compiler shortens it.
#[cfg(all(windows, target_pointer_width = "64"))]
pub(super) fn live_section(image: &[u8], base: usize) -> Option<(usize, usize)> {
    const SECTION_BYTES: usize = 40;
    const INITIALIZED_DATA: u32 = 0x40;
    if image.get(..2)? != b"MZ" {
        return None;
    }
    let start = usize::try_from(u32_le(image, 0x3C)?).ok()?;
    let header = image.get(start..)?;
    if header.get(..4)? != b"PE\0\0" {
        return None;
    }
    let count = usize::from(u16_le(header, 6)?);
    let table = 24 + usize::from(u16_le(header, 20)?);
    let sections = header.get(table..table + count * SECTION_BYTES)?;
    let section = sections
        .chunks_exact(SECTION_BYTES)
        .find(|section| section.starts_with(b".incnloc"))?;
    if u32_le(section, 36)? & INITIALIZED_DATA == 0 {
        return None;
    }
    let size = usize::try_from(u32_le(section, 8)?).ok()?;
    let address = usize::try_from(u32_le(section, 12)?).ok()?;
    Some((base.checked_add(address)?, size))
}

/// Other target formats do not publish the caller-location section.
#[cfg(not(any(
    all(any(target_os = "macos", windows), target_pointer_width = "64"),
    all(target_os = "linux", target_pointer_width = "64", target_endian = "little")
)))]
pub(super) fn live_section(_: &mut File, _: u64) -> Option<(usize, usize)> {
    None
}

/// Read exactly one already selected header or section name within the running executable.
#[cfg(target_os = "linux")]
fn read_at(image: &mut File, offset: u64, bytes: &mut [u8]) -> Option<()> {
    image.seek(SeekFrom::Start(offset)).ok()?;
    image.read_exact(bytes).ok()
}

/// Open one exact little-endian 16-bit field from an ELF or COFF header.
#[cfg(any(target_os = "linux", all(windows, target_pointer_width = "64")))]
fn u16_le(bytes: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(offset..offset + 2)?.try_into().ok()?))
}

/// Open one exact little-endian 32-bit field from the bounded image header data.
#[cfg(any(target_os = "linux", all(windows, target_pointer_width = "64")))]
fn u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(offset..offset + 4)?.try_into().ok()?))
}

/// Open one exact little-endian 64-bit section address or extent.
#[cfg(target_os = "linux")]
fn u64_le(bytes: &[u8], offset: usize) -> Option<u64> {
    Some(u64::from_le_bytes(bytes.get(offset..offset + 8)?.try_into().ok()?))
}

#[cfg(all(test, windows, target_pointer_width = "64"))]
mod tests {
    use super::live_section;

    /// A DOS and PE header followed by the 40-byte section headers of `sections`: name, size, address and flags.
    fn image(sections: &[(&[u8; 8], u32, u32, u32)]) -> Result<Vec<u8>, std::num::TryFromIntError> {
        let mut bytes = vec![0; 0x80 + 24 + 240];
        bytes[..2].copy_from_slice(b"MZ");
        bytes[0x3C..0x40].copy_from_slice(&0x80_u32.to_le_bytes());
        bytes[0x80..0x84].copy_from_slice(b"PE\0\0");
        bytes[0x86..0x88].copy_from_slice(&u16::try_from(sections.len())?.to_le_bytes());
        bytes[0x94..0x96].copy_from_slice(&240_u16.to_le_bytes());
        for (name, size, address, flags) in sections {
            let mut section = [0; 40];
            section[..8].copy_from_slice(*name);
            section[8..12].copy_from_slice(&size.to_le_bytes());
            section[12..16].copy_from_slice(&address.to_le_bytes());
            section[36..].copy_from_slice(&flags.to_le_bytes());
            bytes.extend(section);
        }
        Ok(bytes)
    }

    /// The section is found by its whole name at its address from the base, and every malformed image is refused.
    #[test]
    fn a_malformed_program_has_no_cells() -> Result<(), std::num::TryFromIntError> {
        let text = (b".text\0\0\0", 0x500, 0x1000, 0x20);
        let good = image(&[text, (b".incnloc", 0x30, 0x2000, 0x40)])?;
        assert_eq!(live_section(&good, 0x10_0000), Some((0x10_2000, 0x30)));
        assert_eq!(
            live_section(&good, usize::MAX),
            None,
            "an address past the end of memory"
        );
        assert_eq!(live_section(&good[..good.len() - 1], 0), None, "a cut section table");
        assert_eq!(live_section(&image(&[text])?, 0), None, "no cell section");
        let shorter = image(&[(b".incnlo\0", 0x30, 0x2000, 0x40)])?;
        assert_eq!(live_section(&shorter, 0), None, "another name");
        let empty = image(&[(b".incnloc", 0x30, 0x2000, 0x80)])?;
        assert_eq!(live_section(&empty, 0), None, "a section without data in the file");
        for at in [0, 0x3F, 0x80] {
            let mut wrong = good.clone();
            wrong[at] ^= 0x40;
            assert_eq!(live_section(&wrong, 0), None, "a damaged header at {at}");
        }
        assert_eq!(live_section(&[], 0), None);
        Ok(())
    }
}
