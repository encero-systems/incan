use super::{LC_RPATH, MH_MAGIC_64, read};
use std::io;

const CPU_ARM64: u32 = 0x0100_000c;
const CPU_X86_64: u32 = 0x0100_0007;

/// Construct load commands in memory, never store a binary fixture in the repository.
fn fixture(paths: &[&[u8]]) -> io::Result<Vec<u8>> {
    let mut file = vec![0; 32];
    file[..4].copy_from_slice(&MH_MAGIC_64.to_le_bytes());
    file[16..20].copy_from_slice(&u32::try_from(paths.len()).map_err(io::Error::other)?.to_le_bytes());
    for path in paths {
        let size = (12 + path.len() + 1).next_multiple_of(8);
        let mut command = vec![0; size];
        command[..4].copy_from_slice(&LC_RPATH.to_le_bytes());
        command[4..8].copy_from_slice(&u32::try_from(size).map_err(io::Error::other)?.to_le_bytes());
        command[8..12].copy_from_slice(&12u32.to_le_bytes());
        command[12..12 + path.len()].copy_from_slice(path);
        file.extend(command);
    }
    let bytes = u32::try_from(file.len() - 32).map_err(io::Error::other)?;
    file[20..24].copy_from_slice(&bytes.to_le_bytes());
    Ok(file)
}

/// Exercise thin, both universal widths/byte orders, non-native kinds, strings, and malformed bounded ranges.
#[test]
fn recorded_folders_are_bounded_across_all_slices() -> io::Result<()> {
    let root = crate::test_folder::TestFolder::new("macho")?;
    let path = root.path().join("file");
    let check = |bytes: &[u8]| -> io::Result<Vec<String>> {
        std::fs::write(&path, bytes)?;
        read(&path)
    };
    let good = fixture(&[b"@loader_path/lib", b"/recorded"])?;
    assert_eq!(check(&good)?, ["@loader_path/lib", "/recorded"]);
    assert!(check(b"#!/bin/sh\nexit 0\n")?.is_empty());
    assert!(check(&fixture(&[])?)?.is_empty());
    let host = if cfg!(target_arch = "aarch64") {
        CPU_ARM64
    } else {
        CPU_X86_64
    };
    for wide in [false, true] {
        for little in [false, true] {
            let fat = universal(&[(&good, host)], wide, little)?;
            assert_eq!(check(&fat)?, ["@loader_path/lib", "/recorded"]);
            let foreign = universal(&[(&good, CPU_X86_64)], wide, little)?;
            assert_eq!(check(&foreign)?, ["@loader_path/lib", "/recorded"]);
            let second = fixture(&[b"/second"])?;
            let duplicate_cpu = universal(&[(&good, host), (&second, host)], wide, little)?;
            assert_eq!(check(&duplicate_cpu)?, ["@loader_path/lib", "/recorded", "/second"]);
            let foreign_cpu = universal(&[(&second, 12)], wide, little)?;
            assert_eq!(check(&foreign_cpu)?, ["/second"]);
            assert!(check(&universal(&[], wide, little)?)?.is_empty());
            // Every allowed count judges its last slice; 45 belongs to another file kind.
            for count in 33..=45 {
                let mut slices = vec![(good.as_slice(), host); count - 1];
                slices.push((second.as_slice(), host));
                let found = check(&universal(&slices, wide, little)?)?;
                if count <= 44 {
                    assert_eq!(found.len(), (count - 1) * 2 + 1);
                    assert_eq!(found.last().map(String::as_str), Some("/second"));
                } else {
                    assert!(found.is_empty());
                }
            }
            universal_ranges(&check, &good, host, wide, little)?;
            assert!(check(&fat[..fat.len() - 1]).is_err());
        }
    }
    // A foreign slice's format does not depend on the host's CPU or pointer width.
    for little in [true, false] {
        let mut thin = fixture(&[b"/foreign32"])?;
        thin.drain(28..32);
        let magic = 0xfeed_faceu32;
        thin[..4].copy_from_slice(&magic.to_le_bytes());
        if !little {
            for field in [0, 16, 20, 28, 32, 36] {
                thin[field..field + 4].reverse();
            }
        }
        let fat = universal(&[(&thin, 12)], false, false)?;
        assert_eq!(check(&fat)?, ["/foreign32"]);
    }
    let mut malformed = good.clone();
    for (offset, value) in [(16, u32::MAX), (20, u32::MAX), (36, 0), (40, 4), (40, u32::MAX)] {
        malformed.copy_from_slice(&good);
        malformed[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        assert!(check(&malformed).is_err(), "field {offset} value {value}");
    }
    assert!(check(&fixture(&[&[0xff]])?).is_err());
    let mut unterminated = fixture(&[b"abcd"])?;
    unterminated[44..].fill(b'x');
    assert!(check(&unterminated).is_err());
    for length in [4, 8, 31, 39, good.len() - 1] {
        assert!(check(&good[..length]).is_err(), "length {length}");
    }
    for (length, accepted) in [(4095, true), (4096, true), (4097, false)] {
        let entry = vec![b'x'; length];
        assert_eq!(check(&fixture(&[&entry])?).is_ok(), accepted, "string length {length}");
    }
    Ok(())
}

/// Slice ranges may overlap, but none may begin inside the architecture table.
fn universal_ranges(
    check: &impl Fn(&[u8]) -> io::Result<Vec<String>>,
    thin: &[u8],
    cpu: u32,
    wide: bool,
    little: bool,
) -> io::Result<()> {
    let mut bytes = universal(&[(thin, cpu), (thin, cpu)], wide, little)?;
    let width = if wide { 32 } else { 20 };
    let start = 8 + width * 2;
    let put = |bytes: &mut [u8], offset: usize, value: usize| -> io::Result<()> {
        if wide {
            let value = u64::try_from(value).map_err(io::Error::other)?;
            bytes[offset..offset + 8].copy_from_slice(&if little {
                value.to_le_bytes()
            } else {
                value.to_be_bytes()
            });
        } else {
            let value = u32::try_from(value).map_err(io::Error::other)?;
            bytes[offset..offset + 4].copy_from_slice(&if little {
                value.to_le_bytes()
            } else {
                value.to_be_bytes()
            });
        }
        Ok(())
    };
    put(&mut bytes, 8 + width + 8, start)?;
    assert_eq!(
        check(&bytes)?,
        ["@loader_path/lib", "/recorded", "@loader_path/lib", "/recorded"]
    );
    put(&mut bytes, 8 + width + 8, start - 1)?;
    assert!(check(&bytes).is_err());
    Ok(())
}

/// Wrap each thin fixture in a universal architecture record in either supported byte order.
fn universal(slices: &[(&[u8], u32)], wide: bool, little: bool) -> io::Result<Vec<u8>> {
    let magic: u32 = if wide { 0xcafe_babf } else { 0xcafe_babe };
    let width = if wide { 32 } else { 20 };
    let mut bytes = vec![0; 8 + slices.len() * width];
    let word = |value: u32| {
        if little {
            value.to_le_bytes()
        } else {
            value.to_be_bytes()
        }
    };
    bytes[..4].copy_from_slice(&word(magic));
    bytes[4..8].copy_from_slice(&word(u32::try_from(slices.len()).map_err(io::Error::other)?));
    for (index, (thin, cpu)) in slices.iter().enumerate() {
        let record = 8 + index * width;
        bytes[record..record + 4].copy_from_slice(&word(*cpu));
        let start = u64::try_from(bytes.len()).map_err(io::Error::other)?;
        let size = u64::try_from(thin.len()).map_err(io::Error::other)?;
        if wide {
            bytes[record + 8..record + 16].copy_from_slice(&if little {
                start.to_le_bytes()
            } else {
                start.to_be_bytes()
            });
            bytes[record + 16..record + 24].copy_from_slice(&if little {
                size.to_le_bytes()
            } else {
                size.to_be_bytes()
            });
        } else {
            bytes[record + 8..record + 12].copy_from_slice(&word(u32::try_from(start).map_err(io::Error::other)?));
            bytes[record + 12..record + 16].copy_from_slice(&word(u32::try_from(size).map_err(io::Error::other)?));
        }
        bytes.extend_from_slice(thin);
    }
    Ok(bytes)
}
