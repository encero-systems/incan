//! The host's own text, such as an environment value, as bytes that another process of the same host can read back.

use std::ffi::{OsStr, OsString};
use std::io;

/// The bytes of `text`, without loss: on Unix the text's own bytes, on Windows its UTF-16 units, low byte first.
pub fn os_string_bytes(text: &OsStr) -> Vec<u8> {
    #[cfg(unix)]
    {
        std::os::unix::ffi::OsStrExt::as_bytes(text).to_vec()
    }
    #[cfg(windows)]
    {
        std::os::windows::ffi::OsStrExt::encode_wide(text)
            .flat_map(u16::to_le_bytes)
            .collect()
    }
}

/// The text that [`os_string_bytes`] gave `bytes` for on the same kind of host.
///
/// On Unix any bytes are a text. On Windows so are any units, half a character pair included, and only an odd number of
/// bytes is refused, with [`io::ErrorKind::InvalidData`].
pub fn os_string_from_bytes(bytes: Vec<u8>) -> io::Result<OsString> {
    #[cfg(unix)]
    {
        Ok(std::os::unix::ffi::OsStringExt::from_vec(bytes))
    }
    #[cfg(windows)]
    {
        let (pairs, rest) = bytes.as_chunks::<2>();
        if !rest.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "{} bytes are no Windows text, which has two bytes for each unit",
                    bytes.len()
                ),
            ));
        }
        let units: Vec<u16> = pairs.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
        Ok(std::os::windows::ffi::OsStringExt::from_wide(&units))
    }
}

/// Validate the host transport without constructing or copying an OS string. Unix admits arbitrary bytes; Windows
/// admits arbitrary UTF-16 units, including unpaired surrogates, but refuses an odd byte count.
pub fn validate_os_bytes(bytes: &[u8]) -> io::Result<()> {
    #[cfg(windows)]
    if bytes.len() % 2 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "odd byte count in Windows text",
        ));
    }
    let _ = bytes;
    Ok(())
}

/// Whether a validated host-transport string contains a NUL code unit, without decoding it or copying its payload.
pub fn os_bytes_contain_nul(bytes: &[u8]) -> bool {
    #[cfg(unix)]
    {
        bytes.contains(&0)
    }
    #[cfg(windows)]
    {
        bytes.chunks_exact(2).any(|unit| unit == [0, 0])
    }
}

/// Compare a transported environment name with Unicode text without copying Unix name bytes. Windows decodes its
/// UTF-16 transport and applies the same system name comparison as native environment lookup.
pub fn environment_bytes_named(bytes: &[u8], name: &str) -> bool {
    #[cfg(unix)]
    {
        bytes == name.as_bytes()
    }
    #[cfg(windows)]
    {
        environment_bytes_text(bytes).is_ok_and(|found| crate::same_environment_name(&found, name))
    }
}

/// Decode a borrowed environment value as Unicode on this host. Invalid UTF-8 or UTF-16 is an error; no replacement
/// characters or intermediate OS-string copy are introduced. The returned string owns the one decoded value.
pub fn environment_bytes_text(bytes: &[u8]) -> io::Result<String> {
    #[cfg(unix)]
    {
        std::str::from_utf8(bytes)
            .map(str::to_owned)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }
    #[cfg(windows)]
    {
        let (pairs, rest) = bytes.as_chunks::<2>();
        if !rest.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "odd byte count in Windows text",
            ));
        }
        let units: Vec<u16> = pairs.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
        String::from_utf16(&units).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }
}

#[cfg(test)]
mod tests {
    use super::{os_string_bytes, os_string_from_bytes};
    use std::ffi::OsString;

    /// Every kind of text comes back as it was.
    #[test]
    fn a_text_survives_the_round_trip() -> std::io::Result<()> {
        for text in ["", "PATH", "größe имя 名前", "\u{1F600}", "a\nb", "a\0b"] {
            let text = OsString::from(text);
            let bytes = os_string_bytes(&text);
            super::validate_os_bytes(&bytes)?;
            assert_eq!(
                super::os_bytes_contain_nul(&bytes),
                text.to_string_lossy().contains('\0')
            );
            assert_eq!(super::environment_bytes_text(&bytes)?, text.to_string_lossy());
            assert!(super::environment_bytes_named(&bytes, &text.to_string_lossy()));
            assert!(!super::environment_bytes_named(&bytes, "another name"));
            assert_eq!(os_string_from_bytes(bytes)?, text);
        }
        Ok(())
    }

    /// Bytes that are not UTF-8 are a Unix text, and an odd number of them is no error.
    #[cfg(unix)]
    #[test]
    fn unix_bytes_are_kept_exactly() -> std::io::Result<()> {
        let bytes = vec![b'a', 0xff, 0xfe];
        assert_eq!(os_string_bytes(&os_string_from_bytes(bytes.clone())?), bytes);
        Ok(())
    }

    /// Half a character pair survives, the bytes are the units low byte first, and an odd number is refused.
    #[cfg(windows)]
    #[test]
    fn windows_units_are_kept_exactly() -> std::io::Result<()> {
        use std::os::windows::ffi::OsStringExt;

        let text = OsString::from_wide(&[0x61, 0xd800, 0x62, 0xdc00]);
        let bytes = os_string_bytes(&text);
        assert_eq!(bytes, [0x61, 0, 0, 0xd8, 0x62, 0, 0, 0xdc]);
        assert_eq!(os_string_from_bytes(bytes)?, text);
        let odd = os_string_from_bytes(vec![0x61, 0, 0x62])
            .err()
            .map(|error| error.kind());
        assert_eq!(odd, Some(std::io::ErrorKind::InvalidData));
        Ok(())
    }
}
