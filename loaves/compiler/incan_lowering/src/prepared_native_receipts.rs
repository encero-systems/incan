//! The declared receipt adapter, independent of staged executable and module page payloads.

use super::super::staged_products::StagedProducts;
use super::NativeBodies;
use super::frame_rows::NativeFrames;
use crate::plan_modules::PlanAdmissions;
use crate::runtime_calls::RuntimeRedirects;
use internal_models::{NativeBodiesReceipt, SettledNativeFrame};
use std::io::Write;

const MAGIC: &[u8] = b"incan.settled-native-bodies/2\n";

impl NativeBodies {
    /// Capture the receipt's metadata once and publish its exact declared model; staged products remain separate.
    pub(super) fn write_receipt(&self, mut writer: impl Write) -> Result<(), String> {
        // Selected-page handles and staged product caches stay request-local; the receipt names their extents.
        let Self {
            frames,
            library_input,
            redirects,
            source_enums,
            modules,
            generation,
            admissions,
            selected_pages: _,
            products: _,
        } = self;
        let value = NativeBodiesReceipt {
            frames: (0..frames.len())
                .map(|position| {
                    let super::NativeFrame { input, product } = frames.get(position)?;
                    Ok(SettledNativeFrame {
                        input: input.clone(),
                        product: product.capture_receipt()?,
                    })
                })
                .collect::<Result<_, String>>()?,
            library_input: library_input.map(|digest| digest.to_vec()),
            redirects: redirects.capture_receipt()?,
            source_enums: *source_enums,
            modules: modules.iter().map(|value| value.capture_receipt()).collect(),
            generation: generation.clone(),
            admissions: admissions.capture_receipt()?,
        };
        let encoded = super::frame_rows::encode(value)?;
        writer
            .write_all(MAGIC)
            .and_then(|_| writer.write_all(&encoded))
            .map_err(|why| format!("cannot write native bodies receipt: {why}; rebuild the native request"))
    }

    /// Snapshot a borrowed fixture before exercising the same owned receipt admission as production.
    #[cfg(test)]
    pub(super) fn read_receipt(encoded: &[u8]) -> Result<Self, String> {
        Self::read_owned_receipt(encoded.to_vec())
    }

    /// Admit the moved current receipt without copying its prefix or payload; selected owners remain lazy.
    pub(super) fn read_owned_receipt(encoded: Vec<u8>) -> Result<Self, String> {
        if !encoded.starts_with(MAGIC) {
            return Err("native bodies receipt has an unsupported format; rebuild the native request".into());
        }
        let (value, frames, view, admission_ranges) = NativeFrames::open(encoded, MAGIC.len())?;
        Ok(Self {
            frames,
            library_input: value
                .library_input
                .map(|digest| {
                    digest.try_into().map_err(|_| {
                        "native library input digest must have 32 bytes; rebuild the native request".to_owned()
                    })
                })
                .transpose()?,
            redirects: RuntimeRedirects::restore_receipt(value.redirects)?,
            source_enums: value.source_enums,
            modules: value
                .modules
                .into_iter()
                .map(super::super::positioned_modules::ModuleLease::restore_receipt)
                .collect::<Result<_, _>>()?,
            generation: value.generation,
            admissions: PlanAdmissions::restore_stored_receipt(value.admissions, view, admission_ranges)?,
            selected_pages: Vec::new(),
            products: StagedProducts::default(),
        })
    }
}

#[cfg(test)]
#[path = "prepared_native_receipt_tests.rs"]
mod tests;
#[cfg(test)]
pub(crate) use tests::verify_native_receipt;
