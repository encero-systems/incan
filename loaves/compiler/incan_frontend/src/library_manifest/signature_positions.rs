//! Source locations beside a declaration's canonical checked signature.

use incan_semantics_core::HirSourceSpan;
use internal_models_native::library_fact_values::{
    Metadata, MetadataEntry, encode_embedded, project, read_embedded, restore,
};
use internal_models_native::library_signature_positions::{
    self, AuthoredSource, MemberPosition, MemberStep, SignaturePositions,
};
use serde::{Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};

/// Keep the signature and its optional authored member positions under independently typed publications.
pub(super) fn split<T: Serialize>(
    signature: &T,
    source: Option<&AuthoredSource>,
) -> Result<(Vec<u8>, Vec<MemberPosition>), String> {
    let mut fields = project(signature)?;
    strip_documentation(&mut fields);
    let mut positions = Vec::new();
    if source.is_some() {
        take_positions(&mut fields, &mut Vec::new(), &mut positions)?;
        positions.sort_unstable_by(|left, right| left.path.cmp(&right.path));
    }
    Ok((encode_embedded(&fields)?, positions))
}

/// Bind the sparse members to the key and the authored file the checker verified for it.
pub(super) fn encode_positions(
    members: Vec<MemberPosition>,
    declaration: &str,
    source: Option<&AuthoredSource>,
) -> Result<Option<Vec<u8>>, String> {
    if members.is_empty() {
        return Ok(None);
    }
    let source = source.ok_or("signature positions need an authored source receipt")?;
    library_signature_positions::encode(SignaturePositions {
        declaration: declaration.to_owned(),
        source: source.clone(),
        members,
    })
    .map(Some)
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

/// Restore authored positions only from the typed receipt of the selected declaration.
pub(super) fn decode<T: DeserializeOwned>(
    signature: Vec<u8>,
    positions: Option<Vec<u8>>,
    declaration: &str,
) -> Result<T, String> {
    let mut fields = read_embedded(signature)?;
    if let Some(positions) = positions {
        for member in library_signature_positions::decode(&positions, declaration)? {
            apply_position(&mut fields, &member.path, member.span)?;
        }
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

/// Move source locations out of the selected value while recording only field identities and list ordinals.
fn take_positions(
    value: &mut Metadata,
    path: &mut Vec<MemberStep>,
    positions: &mut Vec<MemberPosition>,
) -> Result<(), String> {
    match value {
        Metadata::Map(fields) => {
            for field in fields.extract_if(.., |field| position(&field.key, &field.value)) {
                let key = span_field(&field.key)?;
                path.push(MemberStep::Field(key));
                positions.push(MemberPosition {
                    path: path.clone(),
                    span: restore::<Option<HirSourceSpan>>(field.value)?,
                });
                path.pop();
            }
            for field in fields {
                path.push(MemberStep::Field(field_identity(&field.key)));
                take_positions(&mut field.value, path, positions)?;
                path.pop();
            }
        }
        Metadata::List(items) => {
            for (index, item) in items.iter_mut().enumerate() {
                path.push(MemberStep::Index(
                    u32::try_from(index).map_err(|error| error.to_string())?,
                ));
                take_positions(item, path, positions)?;
                path.pop();
            }
        }
        _ => {}
    }
    Ok(())
}

/// Restore an anchor only into its selected member and only as a previously removed source field.
fn apply_position(value: &mut Metadata, path: &[MemberStep], span: Option<HirSourceSpan>) -> Result<(), String> {
    match (value, path) {
        (Metadata::Map(fields), [MemberStep::Field(identity)]) => {
            let field = ["span", "declaration_span", "anchor"]
                .into_iter()
                .find(|key| field_identity(key) == *identity)
                .ok_or("unregistered declaration span field")?;
            if fields.iter().any(|entry| field_identity(&entry.key) == *identity) {
                return Err("authored span would replace a signature field".into());
            }
            fields.push(MetadataEntry {
                key: field.to_owned(),
                value: project(&span)?,
            });
            Ok(())
        }
        (Metadata::Map(fields), [MemberStep::Field(identity), rest @ ..]) => {
            let mut selected = fields
                .iter_mut()
                .filter(|entry| field_identity(&entry.key) == *identity);
            let field = selected.next().ok_or("authored span member was not selected")?;
            if selected.next().is_some() {
                return Err("authored span selected an ambiguous signature field".into());
            }
            apply_position(&mut field.value, rest, span)
        }
        (Metadata::List(items), [MemberStep::Index(index), rest @ ..]) => {
            let index = usize::try_from(*index).map_err(|error| error.to_string())?;
            let item = items.get_mut(index).ok_or("authored span ordinal is out of bounds")?;
            apply_position(item, rest, span)
        }
        _ => Err("authored span path does not match the selected signature".into()),
    }
}

/// Span leaves are an explicit subset of the checked API and its stable identities.
fn span_field(name: &str) -> Result<u64, String> {
    if matches!(name, "span" | "declaration_span" | "anchor") {
        Ok(field_identity(name))
    } else {
        Err(format!("unregistered declaration span field: {name}"))
    }
}

/// Derive the scoped, stable field identifier used by authored member paths.
fn field_identity(name: &str) -> u64 {
    let mut digest = Sha256::new();
    digest.update(b"incan.signature-member/1\0");
    digest.update(name.as_bytes());
    let bytes = digest.finalize();
    let mut prefix = [0; 8];
    prefix.copy_from_slice(&bytes[..8]);
    u64::from_be_bytes(prefix)
}

/// The metadata fields the checked API uses for source coordinates.
fn position(key: &str, value: &Metadata) -> bool {
    matches!(key, "span" | "declaration_span")
        || matches!(value, Metadata::Map(fields) if fields.len() == 3
            && ["start", "end", "expansion"].iter().all(|key| fields.iter().any(|field| field.key == *key)))
}
