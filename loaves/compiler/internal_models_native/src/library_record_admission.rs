//! Borrowed publication admission of a fixed compiler record root, without a second payload representation (#4619).

use incan_crumb_codec::crumb::columns::Budget;
use incan_crumb_codec::crumb::rows::{PreparedRecordRoot, read_description};
use internal_models_bindings::Description;
use std::sync::Arc;

mod ordinary;
pub(crate) use ordinary::registered;

/// One compiler-owned current dictionary, encoded and admitted once for all records of its registered model.
pub(crate) struct RecordAdmission {
    root: Arc<[u8]>,
    prepared: PreparedRecordRoot,
}

impl RecordAdmission {
    /// Share the model's canonical descriptions with the normal writer and retain only their small fixed schema
    /// values. Payload bytes and logical values are never retained by this model-level admission state.
    pub(crate) fn prepare(root: &[u8], descriptions: &[Description]) -> Result<Self, String> {
        let dictionary = crate::encoded_descriptions::encoded_descriptions(descriptions)?;
        let supplied = dictionary
            .iter()
            .map(|(bytes, _)| read_description(bytes).ok_or_else(|| {
                format!("compiler publication root {} has an invalid declared description; rebuild the compiler before publishing records", crate::hex_text::hexlify(root))
            }))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            // Copy this small selector once; the registry shares its handle as the lookup key.
            root: Arc::from(root),
            prepared: PreparedRecordRoot::prepare(supplied, root, &mut Budget::new(1_073_741_824, 16_777_216, 512))
                .map_err(|reason| {
                    format!(
                        "compiler publication root {}: {reason}; rebuild the compiler",
                        crate::hex_text::hexlify(root)
                    )
                })?,
        })
    }

    /// Check the exact current dictionary, sole root selector and field index by borrowing the producer's bytes.
    /// Every nested value remains unopened until its selected typed reader asks for it.
    pub(crate) fn admits(&self, bytes: &[u8]) -> bool {
        let mut budget = Budget::new(1_073_741_824, 16_777_216, 512);
        self.prepared.admit(bytes, &mut budget).is_ok()
    }
}
