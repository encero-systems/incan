//! Read open dictionary keys using their declared wire carrier and visit their values at the original names.

use std::collections::HashMap;
use std::hash::Hash;

use super::{DecodeFailure, DecodeInput, JsonInput, PathCursor, wrong_type};

/// Interpret an object name as a key and keep its spelling available to the value's diagnostics.
pub trait DecodeKey: Sized {
    /// Storage for the original spelling, when it differs from the key's own carrier.
    type Spelling;

    /// Select the key's wire form. A refused key returns its original input name.
    fn decode_key(name: String) -> Result<(Self, Self::Spelling), String>;

    /// Lend the original name while visiting the corresponding value.
    fn key_spelling<'a>(&'a self, spelling: &'a Self::Spelling) -> &'a str;
}

impl DecodeKey for String {
    type Spelling = ();

    /// Transfer the text key without duplicating its name.
    fn decode_key(name: String) -> Result<(Self, Self::Spelling), String> {
        Ok((name, ()))
    }

    /// Read the exact name from the dictionary's owned key.
    fn key_spelling<'a>(&'a self, _spelling: &'a Self::Spelling) -> &'a str {
        self
    }
}

macro_rules! mapped_keys {
    ($mapper:ident, $($ty:ty),+ $(,)?) => {$ (
        impl DecodeKey for $ty {
            type Spelling = String;

            /// Parse the canonical JSON spelling before the dictionary reads the selected value.
            fn decode_key(name: String) -> Result<(Self, Self::Spelling), String> {
                match $mapper(&name) {
                    Some(key) => Ok((key, name)),
                    None => Err(name),
                }
            }

            /// Lend the exact text that selected this checked key.
            fn key_spelling<'a>(&'a self, spelling: &'a Self::Spelling) -> &'a str {
                spelling
            }
        }
    )+ };
}

/// Serde dictionary integers require canonical decimal names with no sign on zero.
fn integer_key<T: std::str::FromStr>(name: &str) -> Option<T> {
    let digits = name.strip_prefix('-').unwrap_or(name);
    if name == "0"
        || matches!(digits.as_bytes().first(), Some(b'1'..=b'9')) && digits.bytes().all(|byte| byte.is_ascii_digit())
    {
        name.parse().ok()
    } else {
        None
    }
}

/// Serde boolean keys have two exact spellings.
fn boolean_key(name: &str) -> Option<bool> {
    name.parse().ok()
}

mapped_keys!(
    integer_key,
    i8,
    i16,
    i32,
    i64,
    i128,
    isize,
    u8,
    u16,
    u32,
    u64,
    u128,
    usize
);
mapped_keys!(boolean_key, bool);

impl<K: DecodeKey + Eq + Hash, V: DecodeInput> DecodeInput for HashMap<K, V> {
    /// Decode each occurrence, retaining Serde's last value for equal dictionary keys.
    fn decode(input: JsonInput, path: &PathCursor<'_>, failures: &mut Vec<DecodeFailure>) -> Option<Self> {
        let JsonInput::Object(entries) = input else {
            return wrong_type(path, failures, "an object");
        };
        let mut output = HashMap::with_capacity(entries.len());
        let mut complete = true;
        for (index, (name, input)) in entries.into_iter().enumerate() {
            let (key, spelling) = match K::decode_key(name) {
                Ok(key) => key,
                Err(name) => {
                    wrong_type::<()>(&path.member(&name, index), failures, "a key of the declared type");
                    complete = false;
                    continue;
                }
            };
            let name = key.key_spelling(&spelling);
            if let Some(value) = V::decode(input, &path.member(name, index), failures) {
                output.insert(key, value);
            } else {
                complete = false;
            }
        }
        complete.then_some(output)
    }
}
