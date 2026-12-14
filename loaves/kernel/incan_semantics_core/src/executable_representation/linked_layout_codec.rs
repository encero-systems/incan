//! The linked-layout witness attached to a checked executable declaration.

use std::sync::Arc;

use super::{ExecutableDeclaration, ExecutableRepresentationError, malformed};

const DIGEST_PREFIX: &[u8] = b"sha256:";
const DIGEST_BYTES: usize = DIGEST_PREFIX.len() + 64;

/// The two authenticated digest strings retained by a selected layout witness.
pub const LINKED_LAYOUT_WITNESS_BYTES: usize = LINKED_LAYOUT_DIGEST_BYTES;
/// Payload bytes retained in the two owned digest strings after decoding a witness.
pub const LINKED_LAYOUT_DIGEST_BYTES: usize = 2 * DIGEST_BYTES;

/// Check both published digests before including the witness in its declaration record.
pub(super) fn validate(specialization: &str, version: &str) -> Result<(), ExecutableRepresentationError> {
    checked_digest(specialization)?;
    checked_digest(version)
}

/// Attach the already selected witness to its checked declaration, sharing any previously admitted digest pair.
pub(super) fn restore(
    declaration: &mut ExecutableDeclaration,
    encoded: Option<(String, String)>,
    admitted: Option<&crate::body_ir::LinkedLayoutWitness>,
) -> Result<(), ExecutableRepresentationError> {
    let Some(encoded) = encoded else {
        return Ok(());
    };
    validate(&encoded.0, &encoded.1)?;
    let witness = admitted.map_or_else(|| Arc::new(encoded), Arc::clone);
    if let Some(model) = declaration.nominal_mut() {
        model.linked_layout_witness = Some(witness);
    } else if let Some(enumeration) = declaration.enum_layout_mut() {
        enumeration.linked_layout_witness = Some(witness);
    } else {
        return Err(malformed("linked-layout witness has no layout owner"));
    }
    Ok(())
}

/// Require the semantic digest's canonical prefixed SHA-256 spelling.
fn checked_digest(digest: &str) -> Result<(), ExecutableRepresentationError> {
    let bytes = digest.as_bytes();
    if bytes.len() != DIGEST_BYTES
        || !bytes.starts_with(DIGEST_PREFIX)
        || !bytes[DIGEST_PREFIX.len()..]
            .iter()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
    {
        return Err(malformed("invalid linked-layout digest"));
    }
    Ok(())
}
