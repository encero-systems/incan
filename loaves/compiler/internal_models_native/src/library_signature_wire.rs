//! Compact typed signature cells backed by one verified compiler dictionary per signature model.

use sha2::{Digest, Sha256};

use crate::crumb_rows::operation_budget;
use crate::library_declaration_cells::{read_frame, write_length};
use crate::namespace_rows::{NamespaceAtom, decode_prepared_checked_projection, encode_complete_checked_projection};
use crate::plan_wire_rows::PreparedWireReader;

const REFERENCE: &[u8] = b"CRMB\x01\x01\x00";
pub(super) const CHECKED_SIGNATURE: &[u8] = b"INCSIG01";
pub(super) const ROOT_SIGNATURE: &[u8] = b"INCEXP01";

/// The compiler shares this fixed dictionary across all signatures of the same model.
pub(super) struct SignatureWire {
    prefix: &'static [u8],
    reader: PreparedWireReader,
    dictionary: Vec<u8>,
    model: [u8; 32],
}

impl SignatureWire {
    /// Bind the model identity to the complete typed Crumb description closure, once per compiler.
    pub(super) fn prepare(prefix: &'static [u8], reader: PreparedWireReader) -> Result<Self, String> {
        let envelope = reader.empty_envelope(&mut operation_budget(0)?)?;
        let (&count, dictionary) = payload(&envelope)?
            .split_last()
            .ok_or("compiled signature has no reference dictionary")?;
        if count != 0 {
            return Err("compiled signature dictionary contains a value".into());
        }
        let model = Sha256::digest(dictionary).into();
        Ok(Self {
            prefix,
            reader,
            dictionary: dictionary.to_vec(),
            model,
        })
    }

    /// Retain the checked dictionary's identity and the exact typed row, without repeating its descriptions.
    pub(super) fn encode(&self, value: &NamespaceAtom) -> Result<Vec<u8>, String> {
        let encoded = encode_complete_checked_projection(&self.reader, value)?;
        let row = payload(&encoded)?
            .strip_prefix(self.dictionary.as_slice())
            .ok_or("compiled signature differs from its fixed dictionary")?;
        let mut compact = Vec::with_capacity(self.prefix.len() + self.model.len() + row.len());
        compact.extend_from_slice(self.prefix);
        compact.extend_from_slice(&self.model);
        compact.extend_from_slice(row);
        Ok(compact)
    }

    /// Identify the selected current dictionary before decoding any payload; unknown dictionaries are refused.
    pub(super) fn matches(&self, encoded: &[u8]) -> bool {
        encoded
            .strip_prefix(self.prefix)
            .is_some_and(|body| body.starts_with(&self.model))
    }

    /// Name the selected current form without decoding any cells, for explicit selection refusals.
    pub(super) fn form(&self) -> String {
        format!(
            "{}:{}",
            String::from_utf8_lossy(self.prefix),
            crate::hex_text::hexlify(&self.model)
        )
    }

    /// Report the observed prefix and model identity, including truncated or earlier generic forms.
    pub(super) fn observed(encoded: &[u8]) -> String {
        crate::hex_text::hexlify(encoded.get(..40).unwrap_or(encoded))
    }

    /// Restore the exact model dictionary before authenticating the selected record with the normal Crumb reader.
    pub(super) fn decode(&self, encoded: &[u8]) -> Result<NamespaceAtom, String> {
        let envelope = self.envelope(encoded)?;
        decode_prepared_checked_projection(&self.reader, &envelope)
    }

    /// Hash the admitted typed value using its declared noncanonical field flags, without a second logical projection.
    pub(super) fn canonical_digest(&self, encoded: &[u8]) -> Result<Vec<u8>, String> {
        use internal_models_bindings::{Projection, crumb_message, value_hash};
        let envelope = self.envelope(encoded)?;
        let mut budget = crate::graph_crumb_fields::graph_read_budget_at_depth(512)?;
        let value = self.reader.read(&envelope, &mut budget)?;
        value_hash(value, &Projection::Canonical, &mut budget, false)
            .map(|hash| hash.digest)
            .map_err(|error| crumb_message(&error))
    }

    /// Reconstruct only the admitted compact form's reference envelope, shared by restoration and canonical hashing.
    fn envelope(&self, encoded: &[u8]) -> Result<Vec<u8>, String> {
        let row = encoded
            .strip_prefix(self.prefix)
            .and_then(|value| value.strip_prefix(self.model.as_slice()))
            .ok_or("compiled signature differs from its selected model dictionary")?;
        let size = self
            .dictionary
            .len()
            .checked_add(row.len())
            .ok_or("compiled signature extent overflow")?;
        let mut envelope = Vec::with_capacity(REFERENCE.len() + 8 + size);
        envelope.extend_from_slice(REFERENCE);
        write_length(&mut envelope, size);
        envelope.extend_from_slice(&self.dictionary);
        envelope.extend_from_slice(row);
        Ok(envelope)
    }
}

/// Select the reference envelope's exact dictionary and row extent.
fn payload(bytes: &[u8]) -> Result<&[u8], String> {
    let mut framed = bytes
        .strip_prefix(REFERENCE)
        .ok_or("invalid compiled signature envelope")?;
    let payload = read_frame(&mut framed)?;
    if !framed.is_empty() {
        return Err("compiled signature envelope contains trailing bytes".into());
    }
    Ok(payload)
}

/// Recognize compact typed Incan signature profiles without inspecting their stored values.
pub fn is_incan_typed(bytes: &[u8]) -> bool {
    bytes.starts_with(CHECKED_SIGNATURE) || bytes.starts_with(ROOT_SIGNATURE)
}

/// Detect the exact reference model of a signature that can be shared as an independently checked extent.
pub(crate) fn is_typed(bytes: &[u8]) -> bool {
    is_incan_typed(bytes) || bytes.starts_with(REFERENCE) || crate::library_native_macro_signature::matches(bytes)
}
