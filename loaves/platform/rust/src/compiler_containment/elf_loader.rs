//! The loader an ELF program names in its header. The reading runs on every host, so its tests run everywhere; only a
//! Linux launch acts on it.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

/// The ELF program header type of the entry that names the program's interpreter.
const PT_INTERP: u32 = 3;

/// The host loader `program` starts through, as its header names it: on Linux, the ELF interpreter of a dynamically
/// linked program, and `None` for a statically linked one or a file that is not a native ELF program, whose launch
/// refuses it. Other hosts name none. A contained launch that may start its own program holds this loader too, since
/// starting the program runs it.
pub fn own_program_loader(program: String) -> io::Result<Option<String>> {
    if !cfg!(target_os = "linux") {
        return Ok(None);
    }
    match program_interpreter(Path::new(&program)) {
        Err(error) if error.kind() == io::ErrorKind::Unsupported => Ok(None),
        named => named,
    }
}

/// Read only the native ELF program headers needed to tell a static entry from an interpreter invocation. A file that
/// is not a 64-bit little-endian ELF program is refused as unsupported.
pub(super) fn program_interpreter(program: &Path) -> io::Result<Option<String>> {
    let mut file = File::open(program)?;
    let unsupported = || io::Error::new(io::ErrorKind::Unsupported, "expected native 64-bit little-endian ELF");
    let mut header = [0; 64];
    // A file shorter than an ELF header, such as a script, is no ELF program.
    file.read_exact(&mut header).map_err(|error| match error.kind() {
        io::ErrorKind::UnexpectedEof => unsupported(),
        _ => error,
    })?;
    if header[..6] != *b"\x7fELF\x02\x01" || header[54..56] != 56u16.to_le_bytes() {
        return Err(unsupported());
    }
    let offset = u64::from_le_bytes(header[32..40].try_into().map_err(io::Error::other)?);
    let count = u16::from_le_bytes(header[56..58].try_into().map_err(io::Error::other)?);
    for index in 0..count {
        let position = offset
            .checked_add(u64::from(index) * 56)
            .ok_or(io::ErrorKind::InvalidData)?;
        let mut segment = [0; 56];
        file.seek(SeekFrom::Start(position))?;
        file.read_exact(&mut segment)?;
        if segment[..4] == PT_INTERP.to_le_bytes() {
            let start = u64::from_le_bytes(segment[8..16].try_into().map_err(io::Error::other)?);
            let size = u64::from_le_bytes(segment[32..40].try_into().map_err(io::Error::other)?);
            let mut path = [0; 256];
            let length = usize::try_from(size).map_err(io::Error::other)?;
            let bytes = path.get_mut(..length).ok_or(io::ErrorKind::InvalidData)?;
            file.seek(SeekFrom::Start(start))?;
            file.read_exact(bytes)?;
            let name = std::ffi::CStr::from_bytes_with_nul(bytes).map_err(io::Error::other)?;
            return Ok(Some(name.to_str().map_err(io::Error::other)?.to_owned()));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOADER: &str = "/lib64/ld-linux-x86-64.so.2";

    /// A minimal 64-bit little-endian ELF header with one program header of `kind`, whose contents, when it is the
    /// interpreter entry, name `LOADER`.
    fn fixture(kind: u32) -> Vec<u8> {
        let mut file = vec![0u8; 64 + 56];
        file[..6].copy_from_slice(b"\x7fELF\x02\x01");
        file[32..40].copy_from_slice(&64u64.to_le_bytes());
        file[54..56].copy_from_slice(&56u16.to_le_bytes());
        file[56..58].copy_from_slice(&1u16.to_le_bytes());
        let named = format!("{LOADER}\0");
        let segment = &mut file[64..120];
        segment[..4].copy_from_slice(&kind.to_le_bytes());
        segment[8..16].copy_from_slice(&120u64.to_le_bytes());
        segment[32..40].copy_from_slice(&(named.len() as u64).to_le_bytes());
        file.extend_from_slice(named.as_bytes());
        file
    }

    fn written(name: &str, contents: &[u8]) -> io::Result<std::path::PathBuf> {
        let folder = std::env::temp_dir().join(format!("incan-elf-loader-{}", std::process::id()));
        std::fs::create_dir_all(&folder)?;
        let path = folder.join(name);
        std::fs::write(&path, contents)?;
        Ok(path)
    }

    /// The loader is read from a dynamically linked program's header; a static program names none, and a file that
    /// is not a native ELF program, shorter than an ELF header or not, is refused, as its launch refuses it.
    #[test]
    fn the_loader_is_read_from_the_program_header() -> Result<(), Box<dyn std::error::Error>> {
        let dynamic = written("dynamic", &fixture(PT_INTERP))?;
        let fixed = written("static", &fixture(1))?;
        let text = written("text", b"#!/bin/sh\nexit 0\n")?;
        let long = written("long", &[b'#'; 128])?;
        let readings = [
            program_interpreter(&dynamic),
            program_interpreter(&fixed),
            program_interpreter(&text),
            program_interpreter(&long),
        ];
        let own = own_program_loader(dynamic.to_string_lossy().into_owned());
        let own_text = own_program_loader(text.to_string_lossy().into_owned());
        if let Some(folder) = dynamic.parent() {
            std::fs::remove_dir_all(folder)?;
        }
        let [dynamic, fixed, text, long] = readings;
        assert_eq!(dynamic?, Some(LOADER.to_owned()));
        assert_eq!(fixed?, None);
        for refused in [text, long] {
            assert!(refused.is_err_and(|error| error.kind() == io::ErrorKind::Unsupported));
        }
        let expected = cfg!(target_os = "linux").then(|| LOADER.to_owned());
        assert_eq!(own?, expected, "the own-program loader on this host");
        assert_eq!(own_text?, None, "a file that is not an ELF program names a loader");
        Ok(())
    }
}
