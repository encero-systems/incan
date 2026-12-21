//! Source locations beside a declaration's canonical checked signature.

use internal_models_native::library_fact_values::{
    Metadata, MetadataEntry, encode_embedded, project, read_embedded, restore,
};
use serde::{Serialize, de::DeserializeOwned};

/// Store the signature once. A sparse overlay follows only branches with source locations.
pub(super) fn split<T: Serialize>(signature: &T) -> Result<(Vec<u8>, Option<Vec<u8>>), String> {
    let mut fields = project(signature)?;
    strip_documentation(&mut fields);
    let locations = take_positions(&mut fields)
        .map(|value| encode_embedded(&value))
        .transpose()?;
    Ok((encode_embedded(&fields)?, locations))
}

/// Keep authored documentation in its own records, including for declarations added to the install directory.
fn strip_documentation(value: &mut Metadata) {
    match value {
        Metadata::Map(fields) => {
            for field in fields {
                if matches!(field.key.as_str(), "docstring" | "docstring_sections") {
                    field.value = Metadata::Null;
                } else {
                    strip_documentation(&mut field.value);
                }
            }
        }
        Metadata::List(items) => items.iter_mut().for_each(strip_documentation),
        _ => {}
    }
}

/// The checked API's authored type spellings. They are presentation, like a docstring, and never a compile fact.
const PRESENTATION_SPELLINGS: [&str; 2] = ["return_surface_type_name", "target_surface_type_name"];

/// Remove the authored type spellings of return types and alias targets in place, at any depth.
pub(super) fn strip_presentation_spellings(value: &mut Metadata) -> bool {
    match value {
        Metadata::Map(fields) => {
            let original = fields.len();
            fields.retain(|field| !PRESENTATION_SPELLINGS.contains(&field.key.as_str()));
            let mut changed = original != fields.len();
            for field in fields {
                changed |= strip_presentation_spellings(&mut field.value);
            }
            changed
        }
        Metadata::List(items) => {
            let mut changed = false;
            for item in items {
                changed |= strip_presentation_spellings(item);
            }
            changed
        }
        _ => false,
    }
}

/// Move the sparse source locations into their selected signature before restoring the checked type.
pub(super) fn decode<T: DeserializeOwned>(signature: Vec<u8>, locations: Option<Vec<u8>>) -> Result<T, String> {
    let mut fields = read_embedded(signature)?;
    if let Some(locations) = locations {
        apply_positions(&mut fields, read_embedded(locations)?)?;
    }
    restore(fields)
}

/// Remove source locations in place while preserving all fields needed for semantics.
pub(super) fn strip(value: &mut Metadata) -> bool {
    match value {
        Metadata::Map(fields) => {
            let original = fields.len();
            fields.retain(|field| !position(&field.key, &field.value));
            let mut changed = original != fields.len();
            for field in fields {
                changed |= strip(&mut field.value);
            }
            changed
        }
        Metadata::List(items) => {
            let mut changed = false;
            for item in items {
                changed |= strip(item);
            }
            changed
        }
        _ => false,
    }
}

/// Move source locations out of the selected value without duplicating signature fields.
fn take_positions(value: &mut Metadata) -> Option<Metadata> {
    match value {
        Metadata::Map(fields) => {
            let mut locations = fields
                .extract_if(.., |field| position(&field.key, &field.value))
                .collect::<Vec<_>>();
            locations.extend(fields.iter_mut().filter_map(|field| {
                let value = take_positions(&mut field.value)?;
                Some(MetadataEntry {
                    key: field.key.clone(),
                    value,
                })
            }));
            (!locations.is_empty()).then_some(Metadata::Map(locations))
        }
        Metadata::List(items) => {
            let locations = items
                .iter_mut()
                .enumerate()
                .filter_map(|(slot, item)| {
                    let value = take_positions(item)?;
                    Some(Metadata::List(vec![Metadata::Integer(slot as i128), value]))
                })
                .collect::<Vec<_>>();
            (!locations.is_empty()).then_some(Metadata::List(locations))
        }
        _ => None,
    }
}

/// Restore only admitted locations. The overlay cannot replace any canonical field or add compile facts.
fn apply_positions(value: &mut Metadata, locations: Metadata) -> Result<(), String> {
    match (value, locations) {
        (Metadata::Map(fields), Metadata::Map(locations)) => {
            for field in locations {
                if let Some(existing) = fields.iter_mut().find(|existing| existing.key == field.key) {
                    apply_positions(&mut existing.value, field.value)?;
                } else if position(&field.key, &field.value) {
                    fields.push(field);
                } else {
                    return Err(format!("invalid source locations field `{}`", field.key));
                }
            }
            Ok(())
        }
        (Metadata::List(items), Metadata::List(locations)) => {
            let mut previous = None;
            for location in locations {
                let Metadata::List(parts) = location else {
                    return Err("invalid source locations list entry".into());
                };
                let Ok([Metadata::Integer(slot), delta]) = <[Metadata; 2]>::try_from(parts) else {
                    return Err("invalid source locations list entry".into());
                };
                let slot = usize::try_from(slot).map_err(|error| error.to_string())?;
                let item = items
                    .get_mut(slot)
                    .filter(|_| previous.is_none_or(|value| slot > value))
                    .ok_or("source locations slots must be in bounds and increasing")?;
                apply_positions(item, delta)?;
                previous = Some(slot);
            }
            Ok(())
        }
        _ => Err("source locations do not match the selected signature".into()),
    }
}

/// The metadata fields the checked API uses for source coordinates.
fn position(key: &str, value: &Metadata) -> bool {
    matches!(key, "span" | "declaration_span")
        || matches!(value, Metadata::Map(fields) if fields.len() == 3
            && ["start", "end", "expansion"].iter().all(|key| fields.iter().any(|field| field.key == *key)))
}
