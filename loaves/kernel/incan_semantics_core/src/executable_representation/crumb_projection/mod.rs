//! Native serde boundary for checked executable publication (RFC 179).
//!
//! The kernel owns the checked types. The Incan binding owns the Crumb model and its physical envelope. This adapter
//! projects the kernel's existing serde contract into standard Crumb metadata without another persisted codec. The
//! metadata tree is built, encoded and read in the native Crumb codec, under the allowance the binding sets.

mod deserialize;
mod serialize;
mod table;
#[cfg(test)]
mod twin_tests;

use std::borrow::Cow;
use std::io::Read;

use incan_crumb_codec::crumb::columns::Budget;
use incan_crumb_codec::crumb::rows::{Meta, read_metadata, write_metadata};
use incan_publication_codec::{
    Metadata, MetadataEntry, PublicationAllowance, open_publication_taking, publication_allowance,
    publish_encoded_value, refused_publication, refused_restoration,
};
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
    /// Body records and their catalog share nested checked values within the same independently readable range.
    fn shares_values(self) -> bool {
        matches!(self, Self::Declaration | Self::CheckedBody | Self::BodyCatalog)
    }

    /// Register the selector and model path for each compiler-owned executable value.
    fn model(self) -> (&'static [u8], &'static str) {
        match self {
            Self::Index => (b"exindx\0", "compiler.library.executable-index/1"),
            Self::Declaration => (b"exdecl\0", "compiler.library.executable-declaration/2"),
            Self::CheckedBody => (b"exbody\0", "compiler.library.checked-body/3"),
            Self::BodyCatalog => (b"excat_\0", "compiler.library.checked-body-catalog/2"),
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
    publish(selector, model, &projection).map_err(|error| malformed(format!("{model}: {error}")))
}

/// Encode a projected value and store it in its model's envelope, both under one record's allowance.
fn publish(selector: &[u8], model: &str, value: &Meta) -> Result<Vec<u8>, String> {
    let mut budget = native_budget(&publication_allowance());
    let encoded = encode(value, &mut budget)?;
    publish_encoded_value(&selector.to_vec(), model.to_owned(), &encoded, &remaining(&budget))
}

/// Encode a projected value, charging what `metadata_values.encode` charges and refusing in its words.
fn encode(value: &Meta, budget: &mut Budget) -> Result<Vec<u8>, String> {
    let mut encoded = Vec::new();
    let written = write_metadata(value, &mut encoded, budget)
        // The Incan encoder charges its finished output once more.
        .and_then(|()| Ok(budget.bytes(encoded.len())?));
    match written {
        Ok(()) => Ok(encoded),
        Err(refusal) => Err(refused_publication(
            refusal.rule().to_owned(),
            budget.cause().unwrap_or_default().to_owned(),
        )),
    }
}

/// The native form of the binding's allowance. A negative amount allows nothing.
fn native_budget(allowance: &PublicationAllowance) -> Budget {
    let amount = |value: i64| u64::try_from(value).unwrap_or_default();
    Budget::new(
        amount(allowance.bytes),
        amount(allowance.elements),
        amount(allowance.depth),
    )
}

/// What a native codec step left of the allowance it was given.
fn remaining(budget: &Budget) -> PublicationAllowance {
    let amount = |value: u64| i64::try_from(value).unwrap_or(i64::MAX);
    let (bytes, elements) = budget.left();
    PublicationAllowance {
        bytes: amount(bytes),
        elements: amount(elements),
        depth: amount(budget.depth()),
    }
}

/// Project checked library fields and tagged alternatives directly into the Crumb metadata grammar.
/// The caller binds the value to its library fact model and owns the envelope.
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

/// Admit the expected model, moving an owned frame into Crumb's backing before restoring its checked value.
pub(super) fn read<'a, T: DeserializeOwned>(
    kind: Kind,
    bytes: impl Into<Cow<'a, [u8]>>,
) -> Result<T, ExecutableRepresentationError> {
    let (_, model) = kind.model();
    let projection = open(kind, bytes.into().into_owned()).map_err(malformed)?;
    let projection = if kind.shares_values() {
        table::read(projection)?
    } else {
        projection
    };
    T::deserialize(deserialize::Restore(projection)).map_err(|error| malformed(format!("{model}: {error}")))
}

/// Admit one owned record under its model and read its stored tree with the allowance the envelope left.
fn open(kind: Kind, mut backing: Vec<u8>) -> Result<Meta, String> {
    let (selector, model) = kind.model();
    let opened = open_publication_taking(&selector.to_vec(), &model.to_owned(), &mut backing)?;
    restore(model, opened.value.as_bytes(), &mut native_budget(&opened.allowance))
}

/// Read a record's encoded value, charging what `metadata_read.read_metadata` charges and refusing in its words.
fn restore(model: &str, encoded: &[u8], budget: &mut Budget) -> Result<Meta, String> {
    read_metadata(encoded, 0, budget).map_err(|refusal| {
        let offset = i64::try_from(refusal.offset).unwrap_or(i64::MAX);
        refused_restoration(&model.to_owned(), refusal.category.to_owned(), offset)
    })
}

/// Inspect the stored table before restoration expands its shared nodes into logical values.
#[cfg(test)]
pub(super) fn assert_distinct_body_slots(bytes: &[u8], repeated_name: &str) -> Result<(), String> {
    let Meta::List(table) = open(Kind::CheckedBody, bytes.to_vec())? else {
        return Err("checked body is missing its shared value table".into());
    };
    let [Meta::List(slots), Meta::Integer(_)] = table.as_slice() else {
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
        .filter(|value| matches!(value, Meta::Text(name) if name == repeated_name));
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
