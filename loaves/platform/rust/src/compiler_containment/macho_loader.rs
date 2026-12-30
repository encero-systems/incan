//! Bounded Mach-O load-command reads. Universal files contribute every slice's recorded folders.

use std::io;
use std::path::Path;

use super::native_file::{NativeFile, invalid, le32, le64};

const MH_MAGIC_64: u32 = 0xfeed_facf;
const LC_RPATH: u32 = 0x8000_001c;

/// Every slice's recorded folders. Non-Mach-O files add none; malformed recognized metadata refuses the launch.
/// Universal magic with more than 44 slices is another file kind, including Java class files sharing that magic.
pub(super) fn read(path: &Path) -> io::Result<Vec<String>> {
    let mut file = NativeFile::open(path)?;
    if file.size < 4 {
        return Ok(Vec::new());
    }
    let magic = file.header::<4>(0, file.size)?;
    let mut folders = Vec::new();
    for (start, end) in slices(&mut file, magic)? {
        folders.extend(commands(&mut file, start, end)?);
    }
    Ok(folders)
}

/// Validate every universal record's range, irrespective of CPU type or subtype. Both header widths and byte orders
/// are supported. At most 44 ranges are retained until their commands are read from this same file handle.
fn slices(file: &mut NativeFile, magic: [u8; 4]) -> io::Result<Vec<(u64, u64)>> {
    if u32::from_le_bytes(magic) == MH_MAGIC_64 {
        return Ok(vec![(0, file.size)]);
    }
    let (wide, little) = match magic {
        [0xca, 0xfe, 0xba, 0xbe] => (false, false),
        [0xbe, 0xba, 0xfe, 0xca] => (false, true),
        [0xca, 0xfe, 0xba, 0xbf] => (true, false),
        [0xbf, 0xba, 0xfe, 0xca] => (true, true),
        // A 64-bit swapped Mach-O is recognized but cannot be native on supported hosts.
        [0xfe, 0xed, 0xfa, 0xcf] => return Err(invalid()),
        _ => return Ok(Vec::new()),
    };
    let header = file.header::<8>(0, file.size)?;
    let count = u64::from(number32(&header[4..8], little)?);
    if count > 44 {
        return Ok(Vec::new());
    }
    let width = if wide { 32 } else { 20 };
    let table_end = NativeFile::range(8, count * width, file.size)?;
    let mut selected = Vec::new();
    for index in 0..count {
        let position = 8 + index * width;
        let (start, size) = if wide {
            let arch = file.header::<32>(position, table_end)?;
            (number64(&arch[8..16], little)?, number64(&arch[16..24], little)?)
        } else {
            let arch = file.header::<20>(position, table_end)?;
            (
                u64::from(number32(&arch[8..12], little)?),
                u64::from(number32(&arch[12..16], little)?),
            )
        };
        let end = NativeFile::range(start, size, file.size)?;
        if start < table_end {
            return Err(invalid());
        }
        selected.push((start, end));
    }
    Ok(selected)
}

/// Read each command within the slice's declared command region, including foreign 32-bit and byte-swapped slices.
/// LC_RPATH strings must lie wholly inside their own command and be terminated Unicode; neither padding nor another
/// command can supply a missing terminator.
fn commands(file: &mut NativeFile, start: u64, end: u64) -> io::Result<Vec<String>> {
    let header = file.header::<28>(start, end)?;
    let (wide, little) = match &header[..4] {
        [0xcf, 0xfa, 0xed, 0xfe] => (true, true),
        [0xfe, 0xed, 0xfa, 0xcf] => (true, false),
        [0xce, 0xfa, 0xed, 0xfe] => (false, true),
        [0xfe, 0xed, 0xfa, 0xce] => (false, false),
        _ => return Err(invalid()),
    };
    let count = number32(&header[16..20], little)?;
    let bytes = u64::from(number32(&header[20..24], little)?);
    let mut position = NativeFile::range(start, if wide { 32 } else { 28 }, end)?;
    let limit = NativeFile::range(position, bytes, end)?;
    if u64::from(count) > bytes / 8 {
        return Err(invalid());
    }
    let mut folders = Vec::new();
    for _ in 0..count {
        let command = file.header::<8>(position, limit)?;
        let size = u64::from(number32(&command[4..8], little)?);
        if size < 8 || size % (if wide { 8 } else { 4 }) != 0 {
            return Err(invalid());
        }
        let next = NativeFile::range(position, size, limit)?;
        if number32(&command[..4], little)? == LC_RPATH {
            let rpath = file.header::<12>(position, next)?;
            let offset = u64::from(number32(&rpath[8..12], little)?);
            if offset < 12 {
                return Err(invalid());
            }
            folders.push(file.string(NativeFile::range(position, offset, next)?, next)?);
        }
        position = next;
    }
    if position != limit {
        return Err(invalid());
    }
    Ok(folders)
}

/// Decode one universal-header 32-bit value in its declared byte order.
fn number32(bytes: &[u8], little: bool) -> io::Result<u32> {
    if little {
        le32(bytes)
    } else {
        Ok(u32::from_be_bytes(bytes.try_into().map_err(|_| invalid())?))
    }
}

/// Decode one universal-header 64-bit value in its declared byte order.
fn number64(bytes: &[u8], little: bool) -> io::Result<u64> {
    if little {
        le64(bytes)
    } else {
        Ok(u64::from_be_bytes(bytes.try_into().map_err(|_| invalid())?))
    }
}

#[cfg(test)]
mod tests;
