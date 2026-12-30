//! Physical build names shared by the native adapter and Oven; semantic identities remain complete and unchanged.

use sha2::{Digest, Sha256};

/// Maximum bytes in the readable part. The full digest adds 65 bytes, leaving 62 for fixed suffixes within 143.
const READABLE_BYTES: usize = 16;
/// Portable limit for a user-facing file component, before any filesystem operation.
pub const FILE_NAME_BYTES: usize = 255;

/// Name generated state with a readable ASCII prefix and the full digest of its complete identity.
///
/// The prefix is decorative: readers must never recover identity from it. Callers with several identity fields
/// length-delimit them before calling; physical placements must not replace semantic keys. The result is at most
/// 81 bytes, contains no path separators, and leaves room for fixed suffixes in the 143-byte component budget.
pub fn component(identity: &str) -> String {
    let mut name = String::with_capacity(READABLE_BYTES + 65);
    for byte in identity.bytes().take(READABLE_BYTES) {
        name.push(if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_') {
            char::from(byte)
        } else {
            '_'
        });
    }
    name.push('-');
    let digest = Sha256::digest(identity.as_bytes());
    for byte in digest {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        name.push(char::from(HEX[usize::from(byte >> 4)]));
        name.push(char::from(HEX[usize::from(byte & 15)]));
    }
    name
}

/// A public output whose exact spelling cannot fit the portable filesystem component limit.
#[derive(Debug, thiserror::Error)]
#[error("file name `{name}` is {bytes} bytes; the limit is {FILE_NAME_BYTES} bytes")]
pub struct NameTooLong {
    /// The complete requested file name, including any required companion suffix.
    pub name: String,
    /// Its UTF-8 byte length, rather than its character count.
    pub bytes: usize,
}

/// Keep a user-facing file's spelling and reject an overlong component with its name, byte length and limit.
pub fn require_file_name(name: &str) -> Result<(), NameTooLong> {
    if name.len() > FILE_NAME_BYTES {
        return Err(NameTooLong {
            name: name.to_owned(),
            bytes: name.len(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{component, require_file_name};

    /// Arbitrary UTF-8 and equal readable prefixes cannot leak separators, exceed the budget or alias identities.
    #[test]
    fn complete_identities_name_bounded_components() -> Result<(), Box<dyn std::error::Error>> {
        for identity in ["a".repeat(200), "scope/".repeat(200), "é/".repeat(200), String::new()] {
            let name = component(&identity);
            assert!(name.len() + ".rustc-incremental".len() + 1 <= 143);
            assert!(
                name.bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            );
            assert_eq!(component(&identity), name);
            assert_ne!(component(&format!("{identity}a")), component(&format!("{identity}b")));
        }
        require_file_name(&"a".repeat(255))?;
        let error = require_file_name(&"é".repeat(128))
            .err()
            .ok_or("an overlong public name was accepted")?;
        assert_eq!(error.bytes, 256);
        assert!(error.to_string().contains("256 bytes; the limit is 255 bytes"));
        Ok(())
    }
}
