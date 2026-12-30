//! Native request ownership of lazy frame rows; Incan owns their format, admission and typed selection.
//!
//! The generated Incan codec contains an Rc dictionary, so it remains on its calling thread. This existing native
//! boundary keeps only Send + Sync immutable views and OnceLock-selected frame owners across rustc threads (#4619).

use std::sync::OnceLock;

use internal_models::{NativeBodiesDirectory, NativeBodiesReceipt, SettledNativeFrame};
use internal_models_bindings::{MappedView, complete_view, take_mapped_bytes};

use super::super::staged_products::NativeProduct;
use super::NativeFrame;
use crate::plan_modules::PlanAdmissions;

/// Write one declared receipt through the same prepared codec used for native frame selection.
pub(super) fn encode(value: NativeBodiesReceipt) -> Result<Vec<u8>, String> {
    PlanAdmissions::with_receipt_codec(|codec| {
        incan_semantics_core::incan_call!(internal_models::encode_native_bodies_rows(codec, value))
    })
}

/// The producer's frames or the worker's immutable indexed rows, with at most one restored owner per selected frame.
pub(super) enum NativeFrames {
    Owned(Vec<NativeFrame>),
    Stored {
        view: MappedView,
        ranges: Vec<(i64, i64)>,
        selected: Vec<OnceLock<Result<NativeFrame, String>>>,
    },
}

impl From<Vec<NativeFrame>> for NativeFrames {
    /// Keep a producer's already settled frame owners without copying their facts.
    fn from(frames: Vec<NativeFrame>) -> Self {
        Self::Owned(frames)
    }
}

impl NativeFrames {
    /// Move one full receipt into immutable storage and admit only its payload slice after the routing prefix.
    /// Frame and module offsets remain relative to that shared slice; no payload is shifted or copied.
    pub(super) fn open(
        mut encoded: Vec<u8>,
        skip: usize,
    ) -> Result<(NativeBodiesReceipt, Self, MappedView, Vec<(i64, i64)>), String> {
        let payload_len = encoded
            .len()
            .checked_sub(skip)
            .ok_or("native bodies prefix exceeds its extent; rebuild the native request")?;
        let start =
            i64::try_from(skip).map_err(|_| "native bodies prefix exceeds its address; rebuild the native request")?;
        let size = i64::try_from(payload_len)
            .map_err(|_| "native bodies payload exceeds its address; rebuild the native request")?;
        let owner = take_mapped_bytes(&mut encoded)?;
        let whole = complete_view(&owner)
            .ok_or("native bodies receipt has no complete immutable view; rebuild the native request")?;
        let view = incan_semantics_core::incan_call!(internal_models_bindings::slice_view(&whole, start, size))
            .ok_or("native bodies payload lies outside its extent; rebuild the native request")?;
        let NativeBodiesDirectory {
            metadata,
            ranges,
            admission_ranges,
        } = PlanAdmissions::with_receipt_codec(|codec| {
            incan_semantics_core::incan_call!(internal_models::open_native_bodies_rows(codec, &view))
        })?;
        let selected = (0..ranges.len()).map(|_| OnceLock::new()).collect();
        Ok((
            metadata,
            Self::Stored {
                view: view.clone(),
                ranges,
                selected,
            },
            view,
            admission_ranges,
        ))
    }

    /// Count frames from the admitted directory without opening any of them.
    pub(super) fn len(&self) -> usize {
        match self {
            Self::Owned(frames) => frames.len(),
            Self::Stored { ranges, .. } => ranges.len(),
        }
    }

    /// Decide emptiness from the admitted directory only.
    pub(super) fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Restore the selected frame once and lend its retained owner; other row payloads stay unopened.
    pub(super) fn get(&self, position: usize) -> Result<&NativeFrame, String> {
        match self {
            Self::Owned(frames) => frames.get(position).ok_or_else(|| "missing native frame".to_owned()),
            Self::Stored { view, ranges, selected } => {
                let (offset, size) = *ranges.get(position).ok_or("missing native frame")?;
                let cached = selected.get(position).ok_or("missing native frame cache slot")?;
                cached
                    .get_or_init(|| {
                        let frame = PlanAdmissions::with_receipt_codec(|codec| {
                            incan_semantics_core::incan_call!(internal_models::read_native_bodies_frame(
                                codec, view, offset, size,
                            ))
                        })?;
                        restore(frame)
                    })
                    .as_ref()
                    .map_err(Clone::clone)
            }
        }
    }
}

/// Move an admitted frame's exact facts into its native product owner; do not infer missing data.
fn restore(frame: SettledNativeFrame) -> Result<NativeFrame, String> {
    let SettledNativeFrame { input, product } = frame;
    Ok(NativeFrame {
        input,
        product: NativeProduct::restore_receipt(product)?,
    })
}
