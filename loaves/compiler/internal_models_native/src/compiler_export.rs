//! The candidate compiler's private installation index preserves the ordered logical membership of a sealed record
//! set.

use crate::crumb_rows::{ModelField, model_description, required_value};
use crate::graph_crumb_fields::{decode_graph_row, encode_graph_row};
use crate::hex_text::{hexlify, unhexlify};
use crate::library_declaration_cells::read_length;
use crate::library_declaration_index::{append_pages, visit_pages};
use internal_models_bindings::{Description, Value};
use sha2::{Digest, Sha256};

const EXPORT: &[u8] = b"cmpexp\x00";
const PAGE: &[u8] = b"cmppag\x00";
const PAGE_MODEL: &str = "incan.compiler-record-export.members/1";
const PAGE_FIELDS: &str = "list<tuple<string,binary>>";
const CRUMB_FRAME: &[u8] = b"CRMB\x01\x01\x00";

/// One key and the lowercase SHA-256 revision naming its exact exported object.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct CompilerExportMember {
    pub key: String,
    pub revision: String,
}
crate::incan_debug::incan_debug!(CompilerExportMember { key, revision });

/// The leading export row authenticates the complete member order across all pages.
fn description() -> Description {
    model_description(
        EXPORT,
        "incan.compiler-record-export/4",
        &[ModelField::new(b"check_", "membership_digest", "binary")],
    )
}

/// Decode a member's revision into its 32 digest bytes, refusing a key not strictly after `previous` or a revision that
/// is not lowercase SHA-256 hex.
fn checked_revision(member: &CompilerExportMember, previous: &str) -> Result<Vec<u8>, String> {
    if member.key.as_str() <= previous {
        return Err("compiler record export requires nonempty keys in unique ascending order".into());
    }
    let revision = unhexlify(&member.revision)?;
    if revision.len() != 32 || hexlify(&revision) != member.revision {
        return Err("compiler record export revision must be a lowercase SHA-256 digest".into());
    }
    Ok(revision)
}

/// Hash the export selector and each member's length-prefixed key and hex revision, so a reordered, renamed or changed
/// roster yields a different digest.
fn membership_digest(members: &[CompilerExportMember]) -> Vec<u8> {
    let mut hasher = Sha256::new();
    hasher.update(EXPORT);
    for member in members {
        let key = member.key.as_bytes();
        hasher.update(key.len().to_string().as_bytes());
        hasher.update(b":");
        hasher.update(key);
        hasher.update(member.revision.as_bytes());
    }
    hasher.finalize().to_vec()
}

/// Bind every logical key to its exact digest in bytewise order, with a work budget for each membership page.
pub fn encode_compiler_export(members: &[CompilerExportMember]) -> Result<Vec<u8>, String> {
    let mut encoded = encode_graph_row(
        EXPORT,
        &description(),
        vec![required_value(b"check_", Value::Binary(membership_digest(members)))],
    )?;
    let mut previous = "";
    let values = members.iter().map(|member| {
        let revision = checked_revision(member, previous)?;
        previous = &member.key;
        Ok(Value::Tuple(vec![
            Value::Text(member.key.clone()),
            Value::Binary(revision),
        ]))
    });
    append_pages(PAGE, PAGE_MODEL, PAGE_FIELDS, values, &mut encoded)?;
    Ok(encoded)
}

/// Verify the full unique ordered roster before any exported object can enter a sealed set.
pub fn decode_compiler_export(encoded: &[u8]) -> Result<Vec<CompilerExportMember>, String> {
    let mut body = encoded
        .strip_prefix(CRUMB_FRAME)
        .ok_or("missing compiler export root")?;
    let length = read_length(&mut body)?;
    let end = (encoded.len() - body.len())
        .checked_add(length)
        .ok_or("compiler export root length overflow")?;
    let (header, pages) = encoded.split_at_checked(end).ok_or("truncated compiler export root")?;
    let fields = decode_graph_row(header, EXPORT, &description(), 1)?;
    let mut members = Vec::new();
    visit_pages(PAGE, PAGE_MODEL, PAGE_FIELDS, pages, |value| {
        let Value::Tuple(pair) = value else {
            return Err("invalid compiler record export member".into());
        };
        let Ok([Value::Text(key), Value::Binary(revision)]) = <[Value; 2]>::try_from(pair) else {
            return Err("invalid compiler record export member fields".into());
        };
        if key.is_empty()
            || members
                .last()
                .is_some_and(|previous: &CompilerExportMember| previous.key >= key)
        {
            return Err("compiler record export keys repeat or are out of order".into());
        }
        if revision.len() != 32 {
            return Err("compiler record export revision has the wrong length".into());
        }
        members.push(CompilerExportMember {
            key,
            revision: hexlify(&revision),
        });
        Ok(())
    })?;
    match &fields[0].value {
        Value::Binary(digest) if *digest == membership_digest(&members) => Ok(members),
        Value::Binary(_) => Err("compiler record export membership digest mismatch".into()),
        _ => Err("compiler record export has no membership digest".into()),
    }
}
