//! Transient serde adaptation and bounded framing for declared executable records (RFC 179).
//!
//! Checked owners cross this boundary once. Only the closed typed-pool writer may publish them; named metadata
//! projections remain transient inputs to established semantic digests and the separately owned invocation receipt.

mod deserialize;
mod serialize;
#[cfg(test)]
mod twin_tests;

use std::io::Read;

use incan_crumb_codec::crumb::rows::Meta;
use incan_publication_codec::{Metadata, MetadataEntry};
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::{ExecutableRepresentationError, malformed};

const HEADER: &[u8] = b"INCPOL\x01";

/// The exact executable record model selected at a native publication boundary.
#[derive(Clone, Copy)]
pub(super) enum Kind {
    Index,
    Declaration,
    CheckedBody,
    BodyCatalog,
    Module,
}

impl Kind {
    /// Select a compiler-owned root in the closed Incan declaration roster.
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Index => "index",
            Self::Declaration => "declaration",
            Self::CheckedBody => "body",
            Self::BodyCatalog => "catalog",
            Self::Module => "module",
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

/// Project checked fields for transient canonical identities and the separately owned invocation manifest receipt.
/// This adapter does not publish compiler records; their writers bind the concrete declared models.
pub fn project_named_record<T: ?Sized + Serialize>(value: &T) -> Result<Metadata, String> {
    value
        .serialize(serialize::Project::<true>)
        .map(fact_metadata)
        .map_err(|error| error.to_string())
}

/// Move a projected library fact into the metadata its Incan record model holds.
fn fact_metadata(value: Meta) -> Metadata {
    match value {
        Meta::Null => Metadata::Null,
        Meta::Boolean(flag) => Metadata::Boolean(flag),
        Meta::Integer(number) => Metadata::Integer(number),
        Meta::Text(text) => Metadata::Text(text),
        Meta::Binary(bytes) => Metadata::Binary(bytes),
        Meta::Symbol(name) => Metadata::Symbol(name),
        Meta::List(items) => Metadata::List(items.into_iter().map(fact_metadata).collect()),
        Meta::Map(fields) => Metadata::Map(
            fields
                .into_iter()
                .map(|(key, value)| MetadataEntry {
                    key,
                    value: fact_metadata(value),
                })
                .collect(),
        ),
    }
}

/// Restore only the selected typed record; predecessor generic projections have no decoder.
pub(super) fn read<T: DeserializeOwned>(kind: Kind, bytes: &[u8]) -> Result<T, ExecutableRepresentationError> {
    super::typed_pools::read(kind, bytes)
}

/// Inspect the typed string pool without expanding a body or constructing a second projection.
#[cfg(test)]
pub(super) fn assert_distinct_body_slots(bytes: &[u8], repeated_name: &str) -> Result<(), String> {
    super::typed_pools::assert_distinct_body_slots(bytes, repeated_name).map_err(|error| error.to_string())
}

/// Wrap already typed Crumb items in the bounded executable stream framing, without a metadata value field.
pub(super) fn frame(body: &[u8]) -> Result<Vec<u8>, ExecutableRepresentationError> {
    if body.len() > 1_073_741_824 {
        return Err(malformed("oversized Crumb executable record"));
    }
    let mut output = HEADER.to_vec();
    super::typed_pools::frame_length(&mut output, body.len());
    output.extend_from_slice(body);
    Ok(output)
}

/// Borrow the payload of exactly one bounded executable frame; no encoded field is copied or interpreted here.
pub(super) fn body(record: &[u8]) -> Result<&[u8], ExecutableRepresentationError> {
    let (selected, rest) = split(record, 1_073_741_824)?;
    if !rest.is_empty() {
        return Err(malformed("trailing typed executable bytes"));
    }
    let (prefix, _) = extent(selected.iter().skip(HEADER.len()).copied(), 1_073_741_824)?;
    Ok(&selected[HEADER.len() + prefix..])
}

/// Whether a prefix announces the composed typed-item executable stream, distinct from a Crumb row envelope.
pub(super) fn is_typed(bytes: &[u8]) -> bool {
    bytes.starts_with(HEADER)
}

/// Select the leading typed directory frame and leave the following declaration payloads untouched.
pub(super) fn split(bytes: &[u8], maximum: u64) -> Result<(&[u8], &[u8]), ExecutableRepresentationError> {
    if !is_typed(bytes) {
        return Err(malformed("expected a typed executable item stream"));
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

/// Read exactly one bounded typed directory frame from a positioned artifact reader.
pub(super) fn read_prefix(reader: &mut impl Read, maximum: u64) -> Result<Vec<u8>, ExecutableRepresentationError> {
    let failure = |error: std::io::Error| malformed(error.to_string());
    let mut prefix = [0; 7];
    reader.read_exact(&mut prefix).map_err(failure)?;
    if prefix != HEADER {
        return Err(malformed("expected a typed executable item stream"));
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

/// Adapt the checked owner's existing serde contract in memory; this function cannot publish a stored record.
pub(super) fn project_checked<T: ?Sized + Serialize>(value: &T) -> Result<Meta, ExecutableRepresentationError> {
    value
        .serialize(serialize::Project::<false>)
        .map_err(|error| malformed(error.to_string()))
}

/// Move an already admitted typed projection into the checked owner that selected it.
pub(super) fn restore_checked<T: DeserializeOwned>(value: Meta) -> Result<T, ExecutableRepresentationError> {
    T::deserialize(deserialize::Restore(value)).map_err(|error| malformed(error.to_string()))
}
