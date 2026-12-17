//! Source locations beside a declaration's canonical checked signature.

use internal_models_native::library_fact_values::{
    Metadata, MetadataEntry, encode_embedded, project, read_embedded, restore,
};
use serde::{Serialize, de::DeserializeOwned};

/// Store the signature once. A sparse overlay follows only branches with source locations.
pub(super) fn split<T: Serialize>(signature: &T) -> Result<(Vec<u8>, Option<Vec<u8>>, Option<Vec<u8>>), String> {
    let mut fields = project(signature)?;
    let payload_names = take_enum_payload_names(&mut fields)?;
    strip_documentation(&mut fields);
    let locations = take_positions(&mut fields)
        .map(|value| encode_embedded(&value))
        .transpose()?;
    Ok((encode_embedded(&fields)?, locations, payload_names))
}

/// Extract enum payload names from the existing signature projection into their own typed record.
fn take_enum_payload_names(fields: &mut Metadata) -> Result<Option<Vec<u8>>, String> {
    let Some(variants) = enum_variants(fields) else {
        return Ok(None);
    };
    let mut names = Vec::with_capacity(variants.len());
    for variant in variants {
        let entry = variant.extract_if(.., |field| field.key == "field_names").next();
        let fields = match entry {
            Some(MetadataEntry {
                value: Metadata::List(names),
                ..
            }) => names
                .into_iter()
                .map(|value| match value {
                    Metadata::Text(name) => Ok(name),
                    _ => Err("invalid named payload field"),
                })
                .collect::<Result<Vec<_>, _>>()?,
            None => Vec::new(),
            _ => return Err("invalid named payload fields".into()),
        };
        names.push(fields);
    }
    names
        .iter()
        .any(|fields| !fields.is_empty())
        .then(|| internal_models_native::library_enum_payloads::encode(names))
        .transpose()
}

/// Access the enum variant inventory of either a root export or a scoped API declaration.
fn enum_variants(fields: &mut Metadata) -> Option<impl ExactSizeIterator<Item = &mut Vec<MetadataEntry>>> {
    let Metadata::Map(fields) = fields else { return None };
    let Metadata::List(variants) = &mut fields.iter_mut().find(|field| field.key == "variants")?.value else {
        return None;
    };
    variants
        .iter_mut()
        .map(|variant| match variant {
            Metadata::Map(fields) => Some(fields),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()
        .map(Vec::into_iter)
}

/// Join the names to their checked types only while restoring the in-memory API.
pub(super) fn decode_enum<T: DeserializeOwned>(
    signature: Vec<u8>,
    locations: Option<Vec<u8>>,
    payload_names: Option<&[u8]>,
) -> Result<T, String> {
    let Some(payload_names) = payload_names else {
        return decode(signature, locations);
    };
    let mut fields = read_embedded(signature)?;
    if let Some(locations) = locations {
        apply_positions(&mut fields, read_embedded(locations)?)?;
    }
    let names = internal_models_native::library_enum_payloads::decode(payload_names)?;
    let variants = enum_variants(&mut fields).ok_or("missing enum variants")?;
    if variants.len() != names.len() {
        return Err("named payload record does not match the variant count".into());
    }
    for (fields, names) in variants.zip(names) {
        if names.is_empty() {
            continue;
        }
        let count = fields.iter().find_map(|field| match (&field.key[..], &field.value) {
            ("fields", Metadata::List(types)) => Some(types.len()),
            _ => None,
        });
        if count != Some(names.len())
            || names.iter().any(String::is_empty)
            || names.iter().collect::<std::collections::BTreeSet<_>>().len() != names.len()
        {
            return Err("named payload fields do not match the checked payload".into());
        }
        fields.push(MetadataEntry {
            key: "field_names".into(),
            value: Metadata::List(names.into_iter().map(Metadata::Text).collect()),
        });
    }
    restore(fields)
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
