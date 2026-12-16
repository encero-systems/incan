//! Preserve the spellings observed by a mixed Loaf when two producers name the same native implementation.

use std::collections::BTreeMap;

use incan_lang::interop::RustImplementedTrait;
use internal_models_native::library_fact_values::{Metadata, project};
use internal_models_native::library_trait_implementation::{
    LEGACY_SPELLING_SUFFIX as LEGACY_SPELLING, TYPED_SPELLING_SUFFIX as TYPED_SPELLING, decode_spellings,
    encode_spellings,
};
use sha2::{Digest, Sha256};

use super::{LibraryDeclarationKey, LibraryDeclarationKind, LibraryDeclarationRow, LibraryManifestError};
use super::{defining_library, fact_value, invalid};
use crate::rust_abi_cache::Implementations;

/// The ordered text slots changed by one checked view of a native template.
pub(super) type Substitutions = Vec<(u32, String)>;
/// Shared names for the different checked views retained in one mixed Loaf.
pub(super) type SpellingAliases = BTreeMap<LibraryDeclarationKey, LibraryDeclarationRow>;

/// Match a native view alias in the compiler's declaration namespace. Source paths cannot spell the suffix.
pub(super) fn is_alias(key: &LibraryDeclarationKey) -> bool {
    key.kind == LibraryDeclarationKind::Alias
        && (key.identity.contains(TYPED_SPELLING) || key.identity.contains(LEGACY_SPELLING))
}

/// Reopen the spelling version selected by its exact declaration key and target.
pub(super) fn decode(
    key: &LibraryDeclarationKey,
    target: &LibraryDeclarationKey,
    signature: Vec<u8>,
) -> Result<Substitutions, LibraryManifestError> {
    let suffix = key
        .identity
        .strip_prefix(&target.identity)
        .ok_or_else(|| invalid("native implementation spelling names another target"))?;
    if let Some(expected) = suffix.strip_prefix(TYPED_SPELLING) {
        if expected != format!("{:x}", Sha256::digest(&signature)) {
            return Err(invalid("typed native implementation spelling differs from its address"));
        }
        return decode_spellings(&signature).map_err(invalid);
    }
    if suffix.starts_with(LEGACY_SPELLING) {
        return fact_value::decode_embedded(signature);
    }
    Err(invalid("unregistered native implementation spelling version"))
}

/// Register one template per identity and one alias per distinct spelling it had in the admitted inputs.
pub(super) fn select<'a>(
    definitions: &mut Implementations<'a>,
    aliases: Option<&mut SpellingAliases>,
    templates: impl IntoIterator<Item = &'a RustImplementedTrait>,
) -> Result<Vec<LibraryDeclarationKey>, LibraryManifestError> {
    let Some(aliases) = aliases else {
        return definitions
            .select(templates)
            .map_err(|error| invalid(error.to_string()));
    };
    let mut references = Vec::new();
    for template in templates {
        let (key, prior) = definitions
            .record(template)
            .map_err(|error| invalid(error.to_string()))?;
        if prior == template {
            references.push(key);
        } else {
            references.push(alias(aliases, key, prior, template)?);
        }
    }
    Ok(references)
}

/// Keep only the changed names on an alias to the existing implementation definition.
fn alias(
    aliases: &mut SpellingAliases,
    definition: LibraryDeclarationKey,
    prior: &RustImplementedTrait,
    template: &RustImplementedTrait,
) -> Result<LibraryDeclarationKey, LibraryManifestError> {
    let mut stored = project(prior).map_err(invalid)?;
    let mut observed = project(template).map_err(invalid)?;
    let mut changes = Vec::new();
    compare(&mut stored, &mut observed, &mut 0, &mut changes).map_err(|()| {
        invalid(format!(
            "conflicting Rust implementation facts for {}",
            definition.identity
        ))
    })?;
    let signature = encode_spellings(changes).map_err(invalid)?;
    let key = LibraryDeclarationKey {
        kind: LibraryDeclarationKind::Alias,
        identity: format!(
            "{}{TYPED_SPELLING}{:x}",
            definition.identity,
            Sha256::digest(&signature)
        ),
    };
    if !aliases.contains_key(&key) {
        aliases.insert(
            key.clone(),
            LibraryDeclarationRow {
                language: "rust".into(),
                library: defining_library(&definition)?.to_owned(),
                exported: false,
                signature,
                signature_positions: None,
                references: vec![definition],
                storage: None,
                body_digest: None,
            },
        );
    }
    Ok(key)
}

/// Compare typed values in Crumb's field order, allowing only the display text of an identical physical template to
/// vary.
fn compare(old: &mut Metadata, new: &mut Metadata, position: &mut u32, changes: &mut Substitutions) -> Result<(), ()> {
    match (old, new) {
        (Metadata::Text(old), Metadata::Text(new)) => {
            if old != new {
                changes.push((*position, std::mem::take(new)));
            }
            *position = position.checked_add(1).ok_or(())?;
        }
        (Metadata::List(old), Metadata::List(new)) if old.len() == new.len() => {
            for (old, new) in old.iter_mut().zip(new) {
                compare(old, new, position, changes)?;
            }
        }
        (Metadata::Map(old), Metadata::Map(new)) if old.len() == new.len() => {
            old.sort_unstable_by(|left, right| left.key.cmp(&right.key));
            new.sort_unstable_by(|left, right| left.key.cmp(&right.key));
            for (old, new) in old.iter_mut().zip(new) {
                if old.key != new.key {
                    return Err(());
                }
                compare(&mut old.value, &mut new.value, position, changes)?;
            }
        }
        (Metadata::Null, Metadata::Null) => {}
        (Metadata::Boolean(old), Metadata::Boolean(new)) if old == new => {}
        (Metadata::Integer(old), Metadata::Integer(new)) if old == new => {}
        (Metadata::Binary(old), Metadata::Binary(new)) if old == new => {}
        (Metadata::Symbol(old), Metadata::Symbol(new)) if old == new => {}
        _ => return Err(()),
    }
    Ok(())
}

/// Apply a selected use's original spellings before projecting its names for the current consumer.
pub(super) fn restore(value: &mut Metadata, changes: &[(u32, String)]) -> Result<(), LibraryManifestError> {
    let mut remaining = changes;
    restore_text(value, &mut 0, &mut remaining);
    if !remaining.is_empty() {
        return Err(invalid("invalid native implementation spelling positions"));
    }
    Ok(())
}

/// Move through the admitted Crumb field order while applying only the supplied text slots.
fn restore_text(value: &mut Metadata, position: &mut u32, remaining: &mut &[(u32, String)]) {
    match value {
        Metadata::Text(text) => {
            if let Some(((slot, spelling), rest)) = remaining.split_first()
                && *slot == *position
            {
                text.clone_from(spelling);
                *remaining = rest;
            }
            *position += 1;
        }
        Metadata::Map(fields) => {
            // Typed projections can arrive in declaration order, while spelling slots use the serialized key order.
            fields.sort_unstable_by(|left, right| left.key.cmp(&right.key));
            for field in fields {
                restore_text(&mut field.value, position, remaining);
            }
        }
        Metadata::List(values) => {
            for value in values {
                restore_text(value, position, remaining);
            }
        }
        _ => {}
    }
}
