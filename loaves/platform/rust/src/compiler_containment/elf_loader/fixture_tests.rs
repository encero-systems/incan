use super::{DT_RPATH, DT_RUNPATH, DT_STRSZ, DT_STRTAB, PT_DYNAMIC, PT_LOAD, read};
use std::io;

/// Build two dynamic search entries with a file-backed virtual-address string table.
fn fixture() -> io::Result<Vec<u8>> {
    let mut file = vec![0; 64 + 112 + 80];
    file[..6].copy_from_slice(b"\x7fELF\x02\x01");
    file[32..40].copy_from_slice(&64u64.to_le_bytes());
    file[54..56].copy_from_slice(&56u16.to_le_bytes());
    file[56..58].copy_from_slice(&2u16.to_le_bytes());
    file[64..68].copy_from_slice(&PT_LOAD.to_le_bytes());
    file[80..88].copy_from_slice(&0x1000u64.to_le_bytes());
    file[120..124].copy_from_slice(&PT_DYNAMIC.to_le_bytes());
    file[128..136].copy_from_slice(&176u64.to_le_bytes());
    file[136..144].copy_from_slice(&0x10b0u64.to_le_bytes());
    file[152..160].copy_from_slice(&80u64.to_le_bytes());
    let strings = b"$ORIGIN/lib:/absolute\0${ORIGIN}/other:relative:\0";
    let table = 256u64;
    for (index, (tag, value)) in [
        (DT_STRTAB, 0x1000 + table),
        (DT_STRSZ, u64::try_from(strings.len()).map_err(io::Error::other)?),
        (DT_RPATH, 0),
        (DT_RUNPATH, 22),
        (0, 0),
    ]
    .into_iter()
    .enumerate()
    {
        let start = 176 + index * 16;
        file[start..start + 8].copy_from_slice(&tag.to_le_bytes());
        file[start + 8..start + 16].copy_from_slice(&value.to_le_bytes());
    }
    file.extend_from_slice(strings);
    let size = u64::try_from(file.len()).map_err(io::Error::other)?;
    file[96..104].copy_from_slice(&size.to_le_bytes());
    Ok(file)
}

/// Extend the existing interpreter case with bounded dynamic-section, mapping, string, and Unicode checks.
pub(super) fn recorded_folders() -> io::Result<()> {
    let root = crate::test_folder::TestFolder::new("elf-folders")?;
    let path = root.path().join("file");
    let check = |bytes: &[u8]| -> io::Result<Vec<String>> {
        std::fs::write(&path, bytes)?;
        Ok(read(&path)?.ok_or(io::ErrorKind::InvalidData)?.folders)
    };
    let good = fixture()?;
    assert_eq!(check(&good)?, ["$ORIGIN/lib:/absolute", "${ORIGIN}/other:relative:"]);
    for (offset, value) in [
        (32, u64::MAX),
        (128, u64::MAX),
        (136, 0x10c0),
        (136, u64::MAX),
        (152, u64::MAX),
        (152, 79),
        (184, u64::MAX),
        (200, u64::MAX),
        (216, u64::MAX),
        (248, 1),
    ] {
        let mut bad = good.clone();
        bad[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
        // DT_NULL's value is immaterial; replace the tag to remove its terminator.
        if offset == 248 {
            bad[240..248].copy_from_slice(&1u64.to_le_bytes());
        }
        assert!(check(&bad).is_err(), "field {offset}");
    }
    for length in [4, 63, 119, 175, 255, good.len() - 1] {
        assert!(check(&good[..length]).is_err(), "length {length}");
    }
    let mut bad = good.clone();
    bad[256] = 0xff;
    assert!(check(&bad).is_err());
    bad = good.clone();
    if let Some(last) = bad.last_mut() {
        *last = b'x';
    }
    assert!(check(&bad).is_err());

    for (length, accepted) in [(4095, true), (4096, true), (4097, false)] {
        let mut bounded = good[..256].to_vec();
        bounded.extend(std::iter::repeat_n(b'x', length));
        bounded.push(0);
        let size = u64::try_from(bounded.len()).map_err(io::Error::other)?;
        bounded[96..104].copy_from_slice(&size.to_le_bytes());
        bounded[200..208].copy_from_slice(&u64::try_from(length + 1).map_err(io::Error::other)?.to_le_bytes());
        // Both RPATH and RUNPATH select the same bounded string.
        bounded[232..240].copy_from_slice(&0u64.to_le_bytes());
        assert_eq!(check(&bounded).is_ok(), accepted, "ELF string length {length}");
    }
    Ok(())
}
