//! Native ELF64 startup metadata. Parsing runs on every host; Linux consumes the folders and interpreter.

use std::io;
use std::path::Path;

use super::native_file::{NativeFile, invalid, le32, le64};

const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const PT_INTERP: u32 = 3;
const DT_STRTAB: u64 = 5;
const DT_STRSZ: u64 = 10;
const DT_RPATH: u64 = 15;
const DT_RUNPATH: u64 = 29;

/// Metadata owned by one launch inspection; no file bytes or persistent cache survive it.
#[derive(Default)]
pub(super) struct Startup {
    /// Program interpreter, passed directly to Linux admission after startup validation.
    pub(super) interpreter: Option<String>,
    /// Unexpanded search tags; their strings are owned only until this launch is checked.
    #[cfg_attr(not(any(test, target_os = "linux")), allow(dead_code))]
    pub(super) folders: Vec<String>,
}

/// The Linux interpreter needed when a test may start its own program. Other hosts and non-ELF files name none.
pub fn own_program_loader(program: String) -> io::Result<Option<String>> {
    if !cfg!(target_os = "linux") {
        return Ok(None);
    }
    match program_interpreter(Path::new(&program)) {
        Err(error) if error.kind() == io::ErrorKind::Unsupported => Ok(None),
        named => named,
    }
}

/// Read the program's interpreter using the same metadata reader as startup-folder validation.
pub(super) fn program_interpreter(program: &Path) -> io::Result<Option<String>> {
    read(program)?
        .map(|startup| startup.interpreter)
        .ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "expected native 64-bit little-endian ELF"))
}

/// Read program headers, dynamic entries, and their referenced strings from one open file. Unsupported kinds add no
/// folders; recognized ELF metadata must be complete, file-backed, terminated, and Unicode.
pub(super) fn read(path: &Path) -> io::Result<Option<Startup>> {
    let mut file = NativeFile::open(path)?;
    if file.size < 4 || file.header::<4>(0, file.size)? != *b"\x7fELF" {
        return Ok(None);
    }
    let header = file.header::<64>(0, file.size)?;
    if header[..6] != *b"\x7fELF\x02\x01" || header[54..56] != 56u16.to_le_bytes() {
        return Err(invalid());
    }
    let offset = le64(&header[32..40])?;
    let count = u16::from_le_bytes(header[56..58].try_into().map_err(|_| invalid())?);
    NativeFile::range(offset, u64::from(count) * 56, file.size)?;
    let mut startup = Startup::default();
    let mut loads = Vec::new();
    let mut dynamic = None;
    for index in 0..count {
        let segment = file.header::<56>(offset + u64::from(index) * 56, file.size)?;
        let kind = le32(&segment[..4])?;
        if !matches!(kind, PT_LOAD | PT_DYNAMIC | PT_INTERP) {
            continue;
        }
        let start = le64(&segment[8..16])?;
        let size = le64(&segment[32..40])?;
        let end = NativeFile::range(start, size, file.size)?;
        match kind {
            PT_LOAD => loads.push((le64(&segment[16..24])?, start, size)),
            PT_DYNAMIC => {
                if dynamic.replace((start, end, le64(&segment[16..24])?)).is_some() || size % 16 != 0 {
                    return Err(invalid());
                }
            }
            PT_INTERP => {
                if startup.interpreter.is_some() {
                    return Err(invalid());
                }
                startup.interpreter = Some(file.string(start, end)?);
            }
            _ => {}
        }
    }
    if let Some((start, end, address)) = dynamic {
        if mapped_offset(address, end - start, &loads)? != start {
            return Err(invalid());
        }
        startup.folders = dynamic_folders(&mut file, start, end, &loads)?;
    }
    Ok(Some(startup))
}

/// Resolve dynamic string-table virtual addresses through file-backed load segments. Both older and newer search
/// tags are judged, irrespective of which the host loader prefers; incomplete metadata refuses the launch.
fn dynamic_folders(file: &mut NativeFile, start: u64, end: u64, loads: &[(u64, u64, u64)]) -> io::Result<Vec<String>> {
    let mut table = None;
    let mut size = None;
    let mut entries = Vec::new();
    let mut terminated = false;
    for offset in (start..end).step_by(16) {
        let entry = file.header::<16>(offset, end)?;
        let value = le64(&entry[8..])?;
        match le64(&entry[..8])? {
            0 => {
                terminated = true;
                break;
            }
            DT_STRTAB => {
                if table.replace(value).is_some() {
                    return Err(invalid());
                }
            }
            DT_STRSZ => {
                if size.replace(value).is_some() {
                    return Err(invalid());
                }
            }
            DT_RPATH | DT_RUNPATH => entries.push(value),
            _ => {}
        }
    }
    if !terminated {
        return Err(invalid());
    }
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    let address = table.ok_or_else(invalid)?;
    let size = size.ok_or_else(invalid)?;
    let start = mapped_offset(address, size, loads)?;
    let end = NativeFile::range(start, size, file.size)?;
    entries
        .into_iter()
        .map(|offset| {
            if offset >= size {
                return Err(invalid());
            }
            file.string(start + offset, end)
        })
        .collect()
}

/// Map one complete virtual range to exactly one file-backed load segment. Dynamic metadata and its string table
/// use the same mapping; ambiguous or unbacked ranges cannot describe what the loader reads.
fn mapped_offset(address: u64, size: u64, loads: &[(u64, u64, u64)]) -> io::Result<u64> {
    let mut mapped = None;
    for &(base, offset, length) in loads {
        if let Some(relative) = address.checked_sub(base)
            && relative < length
            && size <= length - relative
        {
            let start = offset.checked_add(relative).ok_or_else(invalid)?;
            if mapped.replace(start).is_some() {
                return Err(invalid());
            }
        }
    }
    mapped.ok_or_else(invalid)
}

#[cfg(test)]
mod tests {
    use super::{PT_INTERP, own_program_loader, program_interpreter};
    use std::io;
    use std::path::Path;

    const LOADER: &str = "/lib64/ld-linux-x86-64.so.2";

    /// A minimal 64-bit little-endian ELF header with one program header of `kind`, whose contents, when it is the
    /// interpreter entry, name `LOADER`.
    fn fixture(kind: u32) -> io::Result<Vec<u8>> {
        let mut file = vec![0u8; 64 + 56];
        file[..6].copy_from_slice(b"\x7fELF\x02\x01");
        file[32..40].copy_from_slice(&64u64.to_le_bytes());
        file[54..56].copy_from_slice(&56u16.to_le_bytes());
        file[56..58].copy_from_slice(&1u16.to_le_bytes());
        let named = format!("{LOADER}\0");
        let segment = &mut file[64..120];
        segment[..4].copy_from_slice(&kind.to_le_bytes());
        segment[8..16].copy_from_slice(&120u64.to_le_bytes());
        segment[32..40].copy_from_slice(&u64::try_from(named.len()).map_err(io::Error::other)?.to_le_bytes());
        file.extend_from_slice(named.as_bytes());
        Ok(file)
    }

    /// Write one native metadata fixture in the test-owned folder.
    fn written(folder: &Path, name: &str, contents: &[u8]) -> io::Result<std::path::PathBuf> {
        let path = folder.join(name);
        std::fs::write(&path, contents)?;
        Ok(path)
    }

    /// The loader is read from a dynamically linked program's header; a static program names none, and a file that
    /// is not a native ELF program, shorter than an ELF header or not, is refused, as its launch refuses it.
    #[test]
    fn the_loader_is_read_from_the_program_header() -> Result<(), Box<dyn std::error::Error>> {
        let folder = crate::test_folder::TestFolder::new("elf-loader")?;
        let dynamic = written(folder.path(), "dynamic", &fixture(PT_INTERP)?)?;
        let fixed = written(folder.path(), "static", &fixture(1)?)?;
        let text = written(folder.path(), "text", b"#!/bin/sh\nexit 0\n")?;
        let long = written(folder.path(), "long", &[b'#'; 128])?;
        let readings = [
            program_interpreter(&dynamic),
            program_interpreter(&fixed),
            program_interpreter(&text),
            program_interpreter(&long),
        ];
        let own = own_program_loader(dynamic.to_string_lossy().into_owned());
        let own_text = own_program_loader(text.to_string_lossy().into_owned());
        let [dynamic, fixed, text, long] = readings;
        assert_eq!(dynamic?, Some(LOADER.to_owned()));
        assert_eq!(fixed?, None);
        for refused in [text, long] {
            assert!(refused.is_err_and(|error| error.kind() == io::ErrorKind::Unsupported));
        }
        let expected = cfg!(target_os = "linux").then(|| LOADER.to_owned());
        assert_eq!(own?, expected, "the own-program loader on this host");
        assert_eq!(own_text?, None, "a file that is not an ELF program names a loader");
        super::fixture_tests::recorded_folders()?;
        Ok(())
    }
}

#[cfg(test)]
mod fixture_tests;
