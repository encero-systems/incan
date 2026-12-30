//! Stage unchanged publications, consume native groups once, and replay optional report reads.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};

use incan_mir_plan_native::{
    EventReference, WirePositions, capture_native_native_attribute, decode_staged_retained_frame,
    encode_staged_retained_frame, open_plan_function_record, restore_native_native_attribute,
};
use internal_models::{StagedFramePlacement, StagedRetainedFrame};
use internal_models_bindings::{complete_view, take_mapped_bytes};

use super::{FrameProduct, NativeProduct, OpenedBody, ProductExtent, RecordPlacement, RetainedFrame, StagedProducts};
use crate::scalar_store::nominal_references;

/// The exact authenticated extent, including every input that can change the grouped reconstruction.
type RetainedKey = (u64, usize, [u8; 32]);
/// Native consumers share one decode, while each pending member moves to its selected finalizer once.
type RetainedSlot = Arc<OnceLock<Result<Mutex<RetainedGroup>, String>>>;

/// Only unopened owner/helper products remain here; completed executables belong solely to their consumers.
struct RetainedGroup {
    members: Vec<Option<FrameProduct>>,
    remaining: usize,
}

impl RetainedGroup {
    /// Keep a decoded group without redirecting or folding any unopened member.
    fn new(products: Vec<FrameProduct>) -> Self {
        Self {
            remaining: products.len(),
            members: products.into_iter().map(Some).collect(),
        }
    }

    /// Move one selected member out; the driver's placement guard forbids a second native take.
    fn take(&mut self, function: usize) -> Result<FrameProduct, String> {
        let product = self
            .members
            .get_mut(function)
            .ok_or("retained record omits a helper its frame declared; rebuild the native request")?
            .take()
            .ok_or("retained member was already taken; rebuild the native request")?;
        self.remaining -= 1;
        Ok(product)
    }
}

/// One pending group per selected authenticated record in this immutable request, bounded by its file and frame
/// inventory. A final native take removes the group; no completed executable is retained here.
#[derive(Default)]
pub(super) struct RetainedCache {
    rows: BTreeMap<RetainedKey, RetainedSlot>,
}

#[cfg(test)]
impl RetainedCache {
    /// Count pending groups so the lifetime control can prove final native selection releases their cache owners.
    pub(super) fn len(&self) -> usize {
        self.rows.len()
    }
}

/// Capture only placement and declarations at the existing Incan boundary; published function bytes stay unchanged.
pub(super) fn encode(frame: &RetainedFrame) -> Result<Vec<u8>, String> {
    let RetainedFrame {
        placement,
        references,
        declared,
    } = frame;
    let placement = match placement {
        RecordPlacement::Nodes { positions, file, line } => {
            StagedFramePlacement::Nodes(positions.clone(), file.clone(), *line)
        }
        RecordPlacement::Moved { file, line } => StagedFramePlacement::Moved(file.clone(), *line),
        RecordPlacement::Kept => StagedFramePlacement::Kept,
    };
    let declared = declared
        .as_ref()
        .map(|(is_async, attributes)| {
            Ok::<_, String>((
                *is_async,
                attributes
                    .iter()
                    .map(capture_native_native_attribute)
                    .collect::<Result<_, _>>()?,
            ))
        })
        .transpose()?;
    encode_staged_retained_frame(&StagedRetainedFrame {
        placement,
        references: references
            .iter()
            .map(|EventReference { kind, index, name }| (kind.clone(), *index, name.clone()))
            .collect(),
        declared,
    })
}

impl StagedProducts {
    /// Restore one admitted request envelope, keeping its factored body in a mapped owner during native projection.
    fn restore_retained(&self, extent: &ProductExtent) -> Result<Vec<FrameProduct>, String> {
        #[cfg(test)]
        self.counts
            .rows_checked
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut bytes = self.bytes(extent)?;
        let length = bytes
            .get(..8)
            .ok_or("retained frame has no placement extent; rebuild the native request")?;
        let length = usize::try_from(u64::from_le_bytes(
            length
                .try_into()
                .map_err(|_| "invalid retained placement length; rebuild the native request")?,
        ))
        .map_err(|why| why.to_string())?;
        let boundary = 8usize
            .checked_add(length)
            .filter(|end| *end <= bytes.len())
            .ok_or("retained placement lies outside its extent; rebuild the native request")?;
        let value = decode_staged_retained_frame(bytes[8..boundary].to_vec())?;
        let StagedRetainedFrame {
            placement,
            references,
            declared,
        } = value;
        let placement = match placement {
            StagedFramePlacement::Nodes(positions, file, line) => RecordPlacement::Nodes { positions, file, line },
            StagedFramePlacement::Moved(file, line) => RecordPlacement::Moved { file, line },
            StagedFramePlacement::Kept => RecordPlacement::Kept,
        };
        let owner = take_mapped_bytes(&mut bytes)?;
        let view =
            complete_view(&owner).ok_or("retained frame has no complete immutable view; rebuild the native request")?;
        let offset = i64::try_from(boundary).map_err(|why| why.to_string())?;
        let size = i64::try_from(extent.size - boundary).map_err(|why| why.to_string())?;
        let record = incan_semantics_core::incan_call!(internal_models_bindings::slice_view(&view, offset, size))
            .ok_or("retained publication is outside its view; rebuild the native request")?;
        let (_, function) = open_plan_function_record(&record)?;
        let placed = incan_mir_plan_native::records::function::place_mapped_product_record_with_shapes(
            &function,
            &WirePositions::from(&placement),
            self.authority()?.clone(),
        )?;
        let references = references
            .into_iter()
            .map(|(kind, index, name)| EventReference { kind, index, name })
            .collect::<Vec<_>>();
        let (mut owner, externals, helpers) = placed.restore_admitted(&nominal_references(&references)?)?;
        if let Some((is_async, attributes)) = declared {
            owner.is_async = is_async;
            owner.attributes = attributes
                .into_iter()
                .map(restore_native_native_attribute)
                .collect::<Result<_, _>>()?;
        }
        Ok(std::iter::once((owner, externals))
            .chain(helpers.into_iter().map(|helper| (helper, Vec::new())))
            .collect())
    }

    /// Replay one selected publication member for an optional report. The caller bounds completed report bodies
    /// through the ordinary body cache; this read neither consumes nor retains native pending members.
    pub(super) fn read_retained(&self, product: &NativeProduct) -> Result<FrameProduct, String> {
        let (record, function) = self.retained_extent(product)?;
        self.restore_retained(record)?
            .into_iter()
            .nth(function)
            .ok_or_else(|| "retained record omits a helper its frame declared; rebuild the native request".into())
    }

    /// Admit identical immutable extent bounds for native takes and report reads before pending-group lookup or payload
    /// I/O.
    fn retained_extent<'a>(&self, product: &'a NativeProduct) -> Result<(&'a ProductExtent, usize), String> {
        let NativeProduct::Retained { record, function, .. } = product else {
            return Err("retained access received another product kind; rebuild the native request".into());
        };
        let size = u64::try_from(record.size).map_err(|why| why.to_string())?;
        if record.size > 1_073_741_824 || record.offset.checked_add(size).is_none_or(|end| end > self.end) {
            return Err(format!(
                "retained product extent at {} with size {} exceeds immutable products file size {}; rebuild the native request",
                record.offset, record.size, self.end,
            ));
        }
        Ok((record, *function))
    }

    /// Decode a native group once, move only its selected member to the finalizer, and remove the final pending
    /// group owner. The driver takes each member once. Finalization runs outside locks and cannot open another body.
    pub(in super::super) fn take_retained(
        &self,
        product: &NativeProduct,
        build: impl FnOnce(FrameProduct) -> Result<OpenedBody, String>,
    ) -> Result<OpenedBody, String> {
        let (record, function) = self.retained_extent(product)?;
        let key = (record.offset, record.size, record.digest);
        let slot = {
            let mut cache = self
                .retained
                .lock()
                .map_err(|_| "retained body cache lock failed; rebuild the native request")?;
            Arc::clone(cache.rows.entry(key).or_insert_with(|| Arc::new(OnceLock::new())))
        };
        let result = slot.get_or_init(|| Ok(Mutex::new(RetainedGroup::new(self.restore_retained(record)?))));
        let (selected, finished) = {
            let mut group = result
                .as_ref()
                .map_err(Clone::clone)?
                .lock()
                .map_err(|_| "retained group lock failed; rebuild the native request")?;
            let selected = group.take(function)?;
            (selected, group.remaining == 0)
        };
        if finished {
            let mut cache = self
                .retained
                .lock()
                .map_err(|_| "retained body cache lock failed; rebuild the native request")?;
            if cache.rows.get(&key).is_some_and(|current| Arc::ptr_eq(current, &slot)) {
                cache.rows.remove(&key);
            }
        }
        build(selected)
    }
}
