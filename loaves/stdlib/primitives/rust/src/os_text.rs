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

#[cfg(test)]
mod tests {
    use super::{os_string_bytes, os_string_from_bytes};
    use std::ffi::OsString;

    /// Every kind of text comes back as it was.
    #[test]
    fn a_text_survives_the_round_trip() -> std::io::Result<()> {
        for text in ["", "PATH", "größe имя 名前", "\u{1F600}", "a\nb"] {
            let text = OsString::from(text);
            assert_eq!(os_string_from_bytes(os_string_bytes(&text))?, text);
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
