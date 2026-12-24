//! Encode one D metadata tree: tags, sorted unique property-name map keys and exact framing, charged as the Incan
//! writer charges them.

use std::collections::HashSet;

use super::Meta;
use crate::crumb::columns::{Budget, Refused};
use crate::crumb::{Encoded, wide_count};

/// Why D refused to encode a metadata tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetadataRefusal {
    /// The caller's allowance ran out; `Budget::cause` names the resource.
    Limit,
    /// A map key is not a property name.
    KeyName,
    /// A map names one key twice.
    DuplicateKey,
}

impl MetadataRefusal {
    /// The rule the tree broke, as `metadata.emit_map` words it; empty for a spent allowance.
    pub fn rule(self) -> &'static str {
        match self {
            Self::Limit => "",
            Self::KeyName => "metadata map key is not a property name",
            Self::DuplicateKey => "duplicate metadata key",
        }
    }
}

impl From<Refused> for MetadataRefusal {
    /// Encoding meets a category only when the allowance refuses a charge.
    fn from(_: Refused) -> Self {
        Self::Limit
    }
}

impl From<MetadataRefusal> for Refused {
    /// The row boundary's category for each refusal.
    fn from(refusal: MetadataRefusal) -> Self {
        match refusal {
            MetadataRefusal::Limit => "limit_exceeded",
            MetadataRefusal::KeyName | MetadataRefusal::DuplicateKey => "invalid_description",
        }
    }
}

/// Encode D under a row boundary, which reports a refusal by its category alone.
pub fn encode_metadata(value: &Meta, output: &mut Vec<u8>, budget: &mut Budget) -> Result<(), Refused> {
    write_metadata(value, output, budget).map_err(Refused::from)
}

/// Encode D: tags, sorted unique property-name map keys and exact framing.
pub fn write_metadata(value: &Meta, output: &mut Vec<u8>, budget: &mut Budget) -> Result<(), MetadataRefusal> {
    budget.elements(1)?;
    budget.enter()?;
    let result = write_metadata_inner(value, output, budget);
    budget.leave();
    result
}

/// Encode one D node.
fn write_metadata_inner(value: &Meta, output: &mut Vec<u8>, budget: &mut Budget) -> Result<(), MetadataRefusal> {
    match value {
        Meta::Null => hash_write(output, &[0], budget)?,
        Meta::Boolean(flag) => hash_write(output, &[1, u8::from(*flag)], budget)?,
        Meta::Integer(number) => {
            hash_write(output, &[2], budget)?;
            hash_encoded(output, &crate::crumb::encode_native_signed(*number), budget)?;
        }
        Meta::Text(text) => {
            hash_write(output, &[3], budget)?;
            hash_text(output, text, budget)?;
        }
        Meta::Binary(data) => {
            hash_write(output, &[4], budget)?;
            hash_frame(output, data, budget)?;
        }
        Meta::Symbol(name) => {
            hash_write(output, &[7], budget)?;
            hash_text(output, name, budget)?;
        }
        Meta::List(items) => {
            hash_write(output, &[5], budget)?;
            hash_unsigned(output, items.len(), budget)?;
            for item in items {
                write_metadata(item, output, budget)?;
            }
        }
        Meta::Map(entries) => {
            let mut seen = HashSet::new();
            let mut keyed = Vec::with_capacity(entries.len());
            for (key, item) in entries {
                budget.elements(1)?;
                budget.bytes(16)?;
                if !property_name(key) {
                    return Err(MetadataRefusal::KeyName);
                }
                let characters = key.chars().count();
                charge_repeated(characters, 12, budget)?;
                // A single key cannot repeat.
                if entries.len() > 1 && !seen.insert(key.as_str()) {
                    return Err(MetadataRefusal::DuplicateKey);
                }
                keyed.push((key.as_bytes(), characters, item));
            }
            keyed.sort_unstable_by_key(|(key, ..)| *key);
            hash_write(output, &[6], budget)?;
            hash_unsigned(output, keyed.len(), budget)?;
            for (key, characters, item) in keyed {
                charge_repeated(characters, 4, budget)?;
                hash_frame(output, key, budget)?;
                write_metadata(item, output, budget)?;
            }
        }
    }
    Ok(())
}

/// Charge bytes before feeding them to one metadata hash output.
fn hash_write(output: &mut Vec<u8>, data: &[u8], budget: &mut Budget) -> Result<(), Refused> {
    budget.bytes(data.len())?;
    output.extend_from_slice(data);
    Ok(())
}

/// Encode a shortest unsigned value, charging its codec work and its output write.
fn hash_unsigned(output: &mut Vec<u8>, value: usize, budget: &mut Budget) -> Result<(), Refused> {
    hash_encoded(output, &crate::crumb::encode_native_unsigned(wide_count(value)), budget)
}

/// Charge one encoded integer's codec work, then its output write.
fn hash_encoded(output: &mut Vec<u8>, encoded: &Encoded, budget: &mut Budget) -> Result<(), Refused> {
    budget.bytes(encoded.byte_charge)?;
    budget.elements(encoded.element_charge)?;
    hash_write(output, &encoded.data, budget)
}

/// Charge a text's character count `times` over, one charge at a time, so a refusal leaves what the twin's leaves.
pub(super) fn charge_repeated(characters: usize, times: usize, budget: &mut Budget) -> Result<(), Refused> {
    (0..times).try_for_each(|_| budget.bytes(characters))
}

/// Frame known bytes through the charged metadata output.
fn hash_frame(output: &mut Vec<u8>, data: &[u8], budget: &mut Budget) -> Result<(), Refused> {
    hash_unsigned(output, data.len(), budget)?;
    hash_write(output, data, budget)
}

/// Charge a UTF-8 upper bound before framing one metadata text value or map key.
fn hash_text(output: &mut Vec<u8>, text: &str, budget: &mut Budget) -> Result<(), Refused> {
    charge_repeated(text.chars().count(), 4, budget)?;
    hash_frame(output, text.as_bytes(), budget)
}

/// One identifier-shaped property name.
fn property_name(value: &str) -> bool {
    crate::unicode_names::is_xid_name(value) && crate::unicode_names::first_nfc_difference(value) < 0
}
