//! Native serde boundary for checked executable publication (RFC 179).
//!
//! The kernel owns the checked types. The Incan binding owns the Crumb model and its physical envelope. This adapter
//! projects the kernel's existing serde contract into standard Crumb metadata without another persisted codec.

mod deserialize;
mod serialize;
mod table;

use std::borrow::Cow;
use std::io::Read;

use incan_publication_codec::{Metadata, decode_publication_taking, encode_executable_publication};
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::{ExecutableRepresentationError, malformed};

const HEADER: &[u8] = b"CRMB\x01\x01\x00";

/// The exact executable record model selected at a native publication boundary.
#[derive(Clone, Copy)]
pub(super) enum Kind {
    Index,
    Declaration,
    CheckedBody,
    BodyCatalog,
    Module,
    NativeDeclarations,
}

impl Kind {
    /// Body records share their nested checked values within the same independently readable range.
    fn shares_values(self) -> bool {
        matches!(self, Self::Declaration | Self::CheckedBody)
    }

    /// Register the selector and model path for each compiler-owned executable value.
    fn model(self) -> (&'static [u8], &'static str) {
        match self {
            Self::Index => (b"exindx\0", "compiler.library.executable-index/1"),
            Self::Declaration => (b"exdecl\0", "compiler.library.executable-declaration/2"),
            Self::CheckedBody => (b"exbody\0", "compiler.library.checked-body/2"),
            Self::BodyCatalog => (b"excat_\0", "compiler.library.checked-body-catalog/1"),
            Self::Module => (b"exmodu\0", "compiler.library.checked-module/1"),
            Self::NativeDeclarations => (b"exnatd\0", "compiler.native-receipt.checked-declarations/1"),
        }
    }
}

/// The native projection must preserve the checked type's complete declared value.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct ProjectionError(String);

impl serde::ser::Error for ProjectionError {
    /// Retain the checked serializer's refusal at its source boundary.
    fn custom<T: std::fmt::Display>(message: T) -> Self {
        Self(message.to_string())
    }
}

impl serde::de::Error for ProjectionError {
    /// Retain the selected native reader's reason for refusing a checked value.
    fn custom<T: std::fmt::Display>(message: T) -> Self {
        Self(message.to_string())
    }
}

/// Encode one owned or borrowed checked value under its compiler-owned Crumb model.
pub(super) fn write<T: ?Sized + Serialize>(kind: Kind, value: &T) -> Result<Vec<u8>, ExecutableRepresentationError> {
    let (selector, model) = kind.model();
    let projection = value
        .serialize(serialize::Project::<false>)
        .map_err(|error| malformed(error.to_string()))?;
    let projection = if kind.shares_values() {
        table::write(projection)?
    } else {
        projection
    };
    encode_executable_publication(&selector.to_vec(), model.to_owned(), &projection)
        .map_err(|error| malformed(format!("{model}: {error}")))
}

/// Project checked library fields and tagged alternatives directly into the Crumb metadata grammar.
/// The caller binds the value to its library fact model and owns the envelope.
pub fn project_named_record<T: ?Sized + Serialize>(value: &T) -> Result<Metadata, String> {
    value
        .serialize(serialize::Project::<true>)
        .map_err(|error| error.to_string())
}

/// Admit the expected model, moving an owned frame into Crumb's backing before restoring its checked value.
pub(super) fn read<'a, T: DeserializeOwned>(
    kind: Kind,
    bytes: impl Into<Cow<'a, [u8]>>,
) -> Result<T, ExecutableRepresentationError> {
    let (selector, model) = kind.model();
    let mut backing = bytes.into().into_owned();
    let projection =
        decode_publication_taking(&selector.to_vec(), &model.to_owned(), &mut backing).map_err(malformed)?;
    let projection = if kind.shares_values() {
        table::read(projection)?
    } else {
        projection
    };
    T::deserialize(deserialize::Restore(projection)).map_err(|error| malformed(format!("{model}: {error}")))
}

/// Inspect the stored table before restoration expands its shared nodes into logical values.
#[cfg(test)]
pub(super) fn assert_distinct_body_slots(bytes: &[u8], repeated_name: &str) -> Result<(), String> {
    let (selector, model) = Kind::CheckedBody.model();
    let mut backing = bytes.to_vec();
    let projection = decode_publication_taking(&selector.to_vec(), &model.to_owned(), &mut backing)?;
    let Metadata::List(table) = projection else {
        return Err("checked body is missing its shared value table".into());
    };
    let [Metadata::List(slots), Metadata::Integer(_)] = table.as_slice() else {
        return Err("checked body is missing its slots or root reference".into());
    };
    for (position, value) in slots.iter().enumerate() {
        assert!(
            !slots[..position].contains(value),
            "checked slot {position} duplicates an earlier value"
        );
    }
    let occurrences = slots
        .iter()
        .filter(|value| matches!(value, Metadata::Text(name) if name == repeated_name));
    assert_eq!(
        occurrences.count(),
        1,
        "the callable and its canonical identity share one name slot"
    );
    Ok(())
}

/// Whether a prefix announces the standard Crumb row envelope used by this representation.
pub(super) fn is_crumb(bytes: &[u8]) -> bool {
    bytes.starts_with(HEADER)
}

/// Select the leading standard Crumb row and leave the following declaration payloads untouched.
pub(super) fn split(bytes: &[u8], maximum: u64) -> Result<(&[u8], &[u8]), ExecutableRepresentationError> {
    if !is_crumb(bytes) {
        return Err(malformed("expected a Crumb executable record"));
    }
    let (prefix, body) = extent(bytes.iter().skip(HEADER.len()).copied(), maximum)?;
    let size = HEADER
        .len()
        .checked_add(prefix)
        .and_then(|length| length.checked_add(body))
        .ok_or_else(|| malformed("executable record extent overflow"))?;
    bytes
        .split_at_checked(size)
        .ok_or_else(|| malformed("truncated Crumb executable record"))
}

/// Read exactly one bounded Crumb row from a positioned artifact reader.
pub(super) fn read_prefix(reader: &mut impl Read, maximum: u64) -> Result<Vec<u8>, ExecutableRepresentationError> {
    let failure = |error: std::io::Error| malformed(error.to_string());
    let mut prefix = [0; 7];
    reader.read_exact(&mut prefix).map_err(failure)?;
    if prefix != HEADER {
        return Err(malformed("expected a Crumb executable record"));
    }
    let mut bytes = prefix.to_vec();
    for _ in 0..10 {
        let mut octet = [0];
        reader.read_exact(&mut octet).map_err(failure)?;
        bytes.push(octet[0]);
        if octet[0] < 128 {
            let (_, length) = extent(bytes.iter().skip(HEADER.len()).copied(), maximum)?;
            let start = bytes.len();
            bytes.resize(
                start
                    .checked_add(length)
                    .ok_or_else(|| malformed("executable record extent overflow"))?,
                0,
            );
            reader.read_exact(&mut bytes[start..]).map_err(failure)?;
            return Ok(bytes);
        }
    }
    Err(malformed("Crumb executable record length overflow"))
}

/// Discover a shortest Crumb length without decoding or allocating the bounded payload.
fn extent(octets: impl Iterator<Item = u8>, maximum: u64) -> Result<(usize, usize), ExecutableRepresentationError> {
    let mut length = 0_u64;
    for (index, octet) in octets.take(10).enumerate() {
        let payload = u64::from(octet & 127);
        if index == 9 && payload > 1 {
            return Err(malformed("Crumb executable record length overflow"));
        }
        length |= payload << (index * 7);
        if octet < 128 {
            if (index > 0 && payload == 0) || length > maximum {
                return Err(malformed("invalid or oversized Crumb executable record length"));
            }
            let body = usize::try_from(length).map_err(|_| malformed("executable record exceeds host length"))?;
            return Ok((index + 1, body));
        }
    }
    Err(malformed("invalid Crumb executable record length"))
}
