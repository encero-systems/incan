//! The ordinary semantic stream of one immutable frame scope, prepared for this operation only.

use std::sync::Arc;

use super::{DigestError, DigestMode, DigestSerializer, digest_with_scope_bytes};
use crate::body_ir::{Body, SharedIdentities};
use serde::Serialize;

/// One shared scope's exact generic semantic bytes, retaining its immutable owner until frame admission ends.
/// Each body still hashes these bytes at the original field position; no digest profile or frame key changes.
pub struct PreparedFrameScope {
    scope: SharedIdentities,
    bytes: Vec<u8>,
}

impl PreparedFrameScope {
    /// Serialize each nominal binding once through the same serializer that hashes a complete Body.
    /// This allocation is bounded by the scope's semantic encoding and belongs to the calling operation.
    ///
    /// # Errors
    ///
    /// Returns the ordinary scope serializer's error without retaining a partial byte stream.
    pub fn new(scope: &SharedIdentities) -> Result<Self, DigestError> {
        let mut bytes = Vec::new();
        scope.as_ref().serialize(DigestSerializer {
            hasher: &mut bytes,
            scope_bytes: None,
            mode: DigestMode::Meaning,
            body: None,
            layout: false,
        })?;
        Ok(Self {
            scope: Arc::clone(scope),
            bytes,
        })
    }

    /// Hash every body field as before, borrowing only this exact immutable scope's prepared semantic bytes.
    /// A different allocation must prepare its own scope, even when it happens to contain equal bindings.
    ///
    /// # Errors
    ///
    /// Refuses a different immutable scope or a Body field whose own serialization fails.
    pub fn digest(&self, body: &Body) -> Result<String, DigestError> {
        if !Arc::ptr_eq(&self.scope, &body.named_type_identities) {
            return Err(DigestError(
                "prepared frame scope differs from the body's immutable scope".into(),
            ));
        }
        digest_with_scope_bytes(body, Some(&self.bytes))
    }
}
