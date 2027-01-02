//! Keep each settled frame's product until rustc asks for it.

use internal_models_bindings::MappedView;
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use incan_mir_plan_native::{
    EventReference, ExternalFunction, Function, NativeAttribute, PositionChange, PositionedFunction, WirePositions,
    unit_cells::named_cells,
};
use incan_semantics_core::wire_digest::WireDigest;

use super::headers::{DeclaredFrame, DeclaredFunction, FrameHeader, distinct_calls};
use crate::declared_content::DeclaredContent;
use crate::positioned_read::read_exact_at;
use crate::trace_channel::frame_body;

#[path = "prepared_staged_product_receipts.rs"]
mod receipts;

#[path = "prepared_staged_retained.rs"]
mod retained;
#[path = "prepared_staged_shapes.rs"]
mod shapes;

use retained::RetainedCache;

/// The file that carries a unit's staged products beside its native handoff.
const PRODUCTS: &str = "native-products";
/// One private format header followed by its canonical schema-only Crumb envelope and bare extent-addressed cells.
const PRODUCTS_MAGIC: &[u8] = b"incan.native-products/3\n";
/// Bound retained selected bodies by their encoded input extents and entry count, independently of total unit size.
const BODY_CACHE_BYTES: usize = 67_108_864;
const BODY_CACHE_ROWS: usize = 64;

/// One caller-owned external inventory accompanies a shared positioned executable.
type OpenedBody = (Arc<PositionedFunction>, Vec<ExternalFunction>);

/// The selected bodies of this immutable request only; generation, redirects and positions cannot change underneath it.
#[derive(Default)]
struct BodyCache {
    rows: BTreeMap<usize, (Arc<OnceLock<Result<OpenedBody, String>>>, usize)>,
    bytes: usize,
}

/// Work counts at the actual schema, extent I/O and selected reconstruction boundaries.
#[cfg(test)]
#[derive(Default)]
struct ProductCounts {
    functions_encoded: AtomicUsize,
    schemas_written: AtomicUsize,
    schemas_admitted: AtomicUsize,
    rows_written: AtomicUsize,
    rows_read: AtomicUsize,
    rows_checked: AtomicUsize,
}

/// A test snapshot distinguishes schema work from selected-row work; no unrelated function is counted as read.
#[cfg(test)]
struct CountSnapshot {
    functions_encoded: usize,
    schemas_written: usize,
    schemas_admitted: usize,
    rows_written: usize,
    rows_read: usize,
    rows_checked: usize,
}

/// One function's product, before any runtime facade redirects its calls.
pub(super) type FrameProduct = (Function, Vec<ExternalFunction>);

/// A record that an earlier build published or kept, as this unit reads it. The record's own bytes follow it.
pub(super) struct RetainedFrame {
    pub(super) placement: RecordPlacement,
    /// The unit's declarations in the order the record names them.
    pub(super) references: Vec<EventReference>,
    /// The coroutine state and native attributes that the record leaves to the checked declaration.
    pub(super) declared: Option<(bool, Vec<NativeAttribute>)>,
}

/// Where the unit's source places a retained record's spans now.
pub(super) enum RecordPlacement {
    /// The record names nodes, which lie at these places relative to the declaration's line.
    Nodes {
        positions: Vec<(i64, i64)>,
        file: String,
        line: i64,
    },
    /// The declaration moved to this line with everything in it.
    Moved { file: String, line: i64 },
    /// The declaration lies where the record places it.
    Kept,
}

impl From<&RecordPlacement> for WirePositions {
    /// Name the coordinate change that places the record.
    fn from(placement: &RecordPlacement) -> Self {
        let change = match placement {
            RecordPlacement::Nodes { positions, file, line } => {
                PositionChange::PlaceAt(positions.as_slice().into(), String::new(), 0, file.clone(), *line)
            }
            RecordPlacement::Moved { file, line } => PositionChange::Relocate(String::new(), 0, file.clone(), *line),
            RecordPlacement::Kept => PositionChange::Preserve,
        };
        Self::new(change)
    }
}

/// Where one staged payload lies in the unit's store, and the digest that admits it there.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct ProductExtent {
    offset: u64,
    size: usize,
    digest: [u8; 32],
    /// The digest of the unit slots of the static cells a lowered or placed payload's function names, which its native
    /// code spells as literals; `None` when it names none, and for a retained record, whose functions carry their own.
    cells: Option<[u8; 32]>,
}

/// The place a settled frame's product is read from.
#[derive(Clone, Copy)]
pub(super) enum NativeProduct {
    /// A function that this build lowered.
    Lowered(ProductExtent),
    /// A function of a retained record: the frame's own first, then the helpers its lowering synthesized.
    Retained {
        record: ProductExtent,
        function: usize,
        /// The digest of the static cell slots this function names, as [`NativeProduct::cells`] gives it.
        cells: Option<[u8; 32]>,
    },
    /// An open callable, already placed under the unit's native positions.
    Placed(ProductExtent),
    /// A member of a module page that the unit admitted whole.
    Positioned { module: usize, member: usize },
}

impl NativeProduct {
    /// One function of a retained record, the frame's own at 0 and its helpers after it, read from the function the
    /// record restored to, so a reused frame names the same cells as the frame this build would lower.
    pub(super) fn retained(record: ProductExtent, function: usize, restored: &Function) -> Result<Self, String> {
        Ok(Self::Retained {
            record,
            function,
            cells: cell_digest(&named_cells(restored))?,
        })
    }

    /// The digest of the static cell slots the frame's product names, which its native code spells as literals.
    pub(super) fn cells(&self) -> Option<[u8; 32]> {
        match self {
            Self::Lowered(extent) | Self::Placed(extent) => extent.cells,
            Self::Retained { cells, .. } => *cells,
            Self::Positioned { .. } => None,
        }
    }

    /// Whether two frames lowered to the same function. Without two lowered products only their headers tell.
    pub(super) fn same_lowering(&self, other: &Self) -> Option<bool> {
        match (self, other) {
            (Self::Lowered(first), Self::Lowered(second)) => {
                Some((first.size, first.digest) == (second.size, second.digest))
            }
            _ => None,
        }
    }
}

/// The unit's staged products, written once as each frame settles and read when rustc claims the frame. A unit with a
/// private staging directory keeps them in a file there, so a large unit doesn't hold them in memory.
pub(super) struct StagedProducts {
    store: ProductStore,
    end: u64,
    #[cfg(test)]
    counts: ProductCounts,
    opened: Mutex<BodyCache>,
    cache_ready: Condvar,
    retained: Mutex<RetainedCache>,
    /// Append-only compact facts while producing this request, without any thread-confined Incan dictionary.
    shapes: Mutex<Option<incan_mir_plan_native::shape_authority::ShapeAuthorityBuilder>>,
    frozen_shapes: OnceLock<Result<Arc<incan_mir_plan_native::shape_authority::ShapeAuthority>, String>>,
    /// The one admitted immutable authority when reopening a detached request.
    admitted_shapes: Option<Arc<incan_mir_plan_native::shape_authority::ShapeAuthority>>,
    /// A sealed file receives exactly one authority/footer and cannot accept a later body.
    sealed: OnceLock<Result<(), String>>,
}

/// The one place a unit's staged products are written.
enum ProductStore {
    Memory(Vec<u8>),
    File(File),
    Mapped(MappedView),
}

impl Default for StagedProducts {
    /// Hold the products of a unit without a staging directory.
    fn default() -> Self {
        Self {
            store: ProductStore::Memory(Vec::new()),
            end: 0,
            #[cfg(test)]
            counts: ProductCounts::default(),
            opened: Mutex::default(),
            cache_ready: Condvar::new(),
            retained: Mutex::default(),
            shapes: Mutex::new(Some(Default::default())),
            frozen_shapes: OnceLock::new(),
            admitted_shapes: None,
            sealed: OnceLock::new(),
        }
    }
}

impl StagedProducts {
    /// Keep products in the unit's staging directory from the first frame on.
    pub(super) fn beside(directory: Option<&Path>) -> io::Result<Self> {
        let Some(directory) = directory else {
            return Ok(Self::default());
        };
        let file = OpenOptions::new()
            .create_new(true)
            .read(true)
            .append(true)
            .open(directory.join(PRODUCTS))?;
        let mut products = Self {
            store: ProductStore::File(file),
            ..Self::default()
        };
        products.ensure_header().map_err(io::Error::other)?;
        Ok(products)
    }

    /// Map the immutable products once and admit its exact current schema before any extent can be selected.
    pub(super) fn reopen(directory: &Path) -> io::Result<Self> {
        let owner = incan_semantics_core::incan_call!(internal_models_bindings::map_immutable_file(
            directory.join(PRODUCTS).to_string_lossy().into_owned()
        ))
        .map_err(io::Error::other)?;
        let view = incan_semantics_core::incan_call!(internal_models_bindings::complete_view(&owner))
            .ok_or_else(|| io::Error::other("native products have no complete mapping; rebuild the native request"))?;
        let expected = product_header().map_err(io::Error::other)?;
        if !view.0.as_bytes().starts_with(&expected) {
            return Err(io::Error::other(
                "native products have an unsupported or truncated schema header; rebuild the native request",
            ));
        }
        let (authority, body_end) = shapes::read_footer(view.0.as_bytes(), expected.len()).map_err(io::Error::other)?;
        let products = Self {
            end: body_end,
            store: ProductStore::Mapped(view),
            admitted_shapes: Some(Arc::new(authority)),
            ..Self::default()
        };
        #[cfg(test)]
        products.counts.schemas_admitted.store(1, Ordering::Relaxed);
        Ok(products)
    }

    /// Leave the products where a native handoff's reader finds them.
    pub(super) fn transfer(&self, directory: &Path) -> io::Result<()> {
        if let ProductStore::File(file) = &self.store {
            return self
                .sealed
                .get_or_init(|| {
                    if file.metadata().map_err(|why| why.to_string())?.len() != self.end {
                        return Err("INCAN-NATIVE-SHAPE-AUTHORITY: native products changed before shape sealing; rebuild the native request".into());
                    }
                    shapes::write_footer(&mut &*file, self.authority()?.as_ref()).map_err(|why| why.to_string())
                })
                .as_ref()
                .map(|_| ())
                .map_err(|why| io::Error::other(why.clone()));
        }
        let ProductStore::Memory(bytes) = &self.store else {
            return Ok(());
        };
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(directory.join(PRODUCTS))?;
        if bytes.is_empty() {
            file.write_all(&product_header().map_err(io::Error::other)?)?;
        } else {
            file.write_all(bytes)?;
        }
        shapes::write_footer(&mut file, self.authority().map_err(io::Error::other)?.as_ref())
            .map_err(io::Error::other)?;
        let _ = self.sealed.set(Ok(()));
        file.flush()
    }

    /// Stage a frame that this build lowered, with its helpers, and return what they declare.
    pub(super) fn stage_frame(
        &mut self,
        function: &Function,
        externals: Vec<ExternalFunction>,
        helpers: &[Function],
        taken: &DeclaredContent,
    ) -> Result<DeclaredFrame, String> {
        let mut declared = |function: &Function, externals: &[ExternalFunction]| {
            Ok::<_, String>(DeclaredFunction {
                header: FrameHeader::from(function),
                product: Some(self.stage(function, externals)?),
            })
        };
        Ok(DeclaredFrame {
            function: declared(function, &externals)?,
            helpers: helpers
                .iter()
                .map(|helper| declared(helper, &[]))
                .collect::<Result<_, _>>()?,
            externals: distinct_calls(externals)?,
            taken: taken.input()?,
        })
    }

    /// Stage a function that this build lowered.
    pub(super) fn stage(
        &mut self,
        function: &Function,
        externals: &[ExternalFunction],
    ) -> Result<NativeProduct, String> {
        frame_body("encoded", &function.name);
        #[cfg(test)]
        self.counts.functions_encoded.fetch_add(1, Ordering::Relaxed);
        let payload = incan_mir_plan_native::encode_staged_native_product(function, externals, self.capture_shapes()?)
            .map_err(|why| format!("cannot encode staged product of {}: {why}", function.name))?;
        self.write(&function.name, &[&payload], &named_cells(function))
            .map(NativeProduct::Lowered)
    }

    /// Stage an open callable, whose positions are already the unit's own.
    pub(super) fn stage_placed(&mut self, function: &Function) -> Result<NativeProduct, String> {
        frame_body("encoded", &function.name);
        #[cfg(test)]
        self.counts.functions_encoded.fetch_add(1, Ordering::Relaxed);
        let payload = incan_mir_plan_native::encode_staged_native_product(function, &[], self.capture_shapes()?)
            .map_err(|why| format!("cannot encode placed product of {}: {why}", function.name))?;
        self.write(&function.name, &[&payload], &named_cells(function))
            .map(NativeProduct::Placed)
    }

    /// Factor an unchanged publication into this request's authority; its function producer is never rerun.
    pub(super) fn retain(
        &mut self,
        function: &Function,
        record: &[u8],
        frame: &RetainedFrame,
        helpers: &[Function],
    ) -> Result<Vec<NativeProduct>, String> {
        frame_body("retained", &function.name);
        let record = incan_mir_plan_native::records::shape_authority::factor_retained_shape_authority(
            record,
            self.capture_shapes()?,
        )?;
        let header = retained::encode(frame)?;
        let length = u64::try_from(header.len())
            .map_err(|why| why.to_string())?
            .to_le_bytes();
        let extent = self.write(&function.name, &[&length, &header, &record], &[])?;
        std::iter::once(function)
            .chain(helpers)
            .enumerate()
            .map(|(index, function)| NativeProduct::retained(extent, index, function))
            .collect()
    }

    /// Append one payload to the store, with the static cells its functions name.
    fn write(&mut self, name: &str, parts: &[&[u8]], cells: &[i64]) -> Result<ProductExtent, String> {
        if self.sealed.get().is_some() {
            return Err(
                "INCAN-NATIVE-SHAPE-AUTHORITY: native products already have a sealed shape authority; finish body staging before transfer".into(),
            );
        }
        self.ensure_header()?;
        let mut digest = WireDigest::new(io::sink());
        let mut size = 0;
        for part in parts {
            digest.write_all(part).map_err(|why| why.to_string())?;
            size += part.len();
            match &mut self.store {
                ProductStore::Memory(bytes) => bytes.extend_from_slice(part),
                ProductStore::File(file) => file
                    .write_all(part)
                    .map_err(|why| format!("cannot stage the product of {name}: {why}"))?,
                ProductStore::Mapped(_) => {
                    return Err("immutable native products cannot be appended; rebuild the native request".into());
                }
            }
        }
        let extent = ProductExtent {
            offset: self.end,
            size,
            digest: digest.finish().1,
            cells: cell_digest(cells)?,
        };
        self.end += u64::try_from(size).map_err(|why| why.to_string())?;
        #[cfg(test)]
        self.counts.rows_written.fetch_add(1, Ordering::Relaxed);
        Ok(extent)
    }

    /// Read one staged function with the calls it makes. An open callable's calls are already the unit's own.
    pub(super) fn read(&self, product: &NativeProduct) -> Result<FrameProduct, String> {
        match product {
            NativeProduct::Lowered(extent) => self.decode(extent),
            NativeProduct::Placed(extent) => {
                let (function, externals) = self.decode(extent)?;
                if !externals.is_empty() {
                    return Err("placed staged function carries dependency facts; rebuild the native request".into());
                }
                Ok((function, externals))
            }
            NativeProduct::Retained { .. } => self.read_retained(product),
            NativeProduct::Positioned { .. } => Err("a module page's member has no staged product".into()),
        }
    }

    /// Read one payload, admitting exactly the bytes its frame staged.
    fn bytes(&self, extent: &ProductExtent) -> Result<Vec<u8>, String> {
        if extent.size > 1_073_741_824 {
            return Err("staged product extent exceeds its bound; rebuild the native request".into());
        }
        #[cfg(test)]
        self.counts.rows_read.fetch_add(1, Ordering::Relaxed);
        let mut payload = vec![0; extent.size];
        match &self.store {
            ProductStore::Memory(bytes) => {
                let start = usize::try_from(extent.offset).map_err(|why| why.to_string())?;
                let staged = start.checked_add(extent.size).and_then(|end| bytes.get(start..end));
                payload.copy_from_slice(staged.ok_or("staged frame product lies outside its store")?);
            }
            ProductStore::File(file) => read_exact_at(file, &mut payload, extent.offset)
                .map_err(|why| format!("cannot read a staged frame product: {why}"))?,
            ProductStore::Mapped(view) => payload.copy_from_slice(selected_bytes(view, extent)?),
        }
        verify_digest(&payload, extent)?;
        Ok(payload)
    }

    /// Write the current declared schema once, before the first extent; the writer never reads back its own output.
    fn ensure_header(&mut self) -> Result<(), String> {
        if self.end != 0 {
            return Ok(());
        }
        let header = product_header()?;
        match &mut self.store {
            ProductStore::Memory(bytes) => bytes.extend_from_slice(&header),
            ProductStore::File(file) => file.write_all(&header).map_err(|why| why.to_string())?,
            ProductStore::Mapped(_) => return Err("immutable native products have no writable header".into()),
        }
        self.end = u64::try_from(header.len()).map_err(|why| why.to_string())?;
        #[cfg(test)]
        self.counts.schemas_written.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    /// Authenticate and reconstruct one selected bare cell. A reopened file's shared mapping avoids a payload copy.
    fn decode(&self, extent: &ProductExtent) -> Result<FrameProduct, String> {
        let size = u64::try_from(extent.size).map_err(|why| why.to_string())?;
        if extent.offset.checked_add(size).is_none_or(|end| end > self.end) {
            return Err("INCAN-NATIVE-SHAPE-AUTHORITY: selected body extent reaches outside its body region; rebuild the native request".into());
        }
        #[cfg(test)]
        self.counts.rows_checked.fetch_add(1, Ordering::Relaxed);
        if let ProductStore::Mapped(view) = &self.store {
            #[cfg(test)]
            self.counts.rows_read.fetch_add(1, Ordering::Relaxed);
            let bytes = selected_bytes(view, extent)?;
            verify_digest(bytes, extent)?;
            let offset = i64::try_from(extent.offset).map_err(|why| why.to_string())?;
            let size = i64::try_from(extent.size).map_err(|why| why.to_string())?;
            let selected = incan_semantics_core::incan_call!(internal_models_bindings::slice_view(view, offset, size))
                .ok_or("staged product lies outside its mapping")?;
            return incan_mir_plan_native::decode_staged_native_product_view(selected, self.authority()?.as_ref());
        }
        incan_mir_plan_native::decode_staged_native_product(self.bytes(extent)?, self.authority()?.as_ref())
    }

    /// Cache only selected final bodies under this request's immutable generation, placement and redirect context.
    /// The caller needs an owned external list, so a hit shares the executable and copies that signature inventory.
    pub(super) fn open_cached(
        &self,
        position: usize,
        product: &NativeProduct,
        build: impl FnOnce() -> Result<OpenedBody, String>,
    ) -> Result<OpenedBody, String> {
        let weight = match product {
            NativeProduct::Lowered(extent) | NativeProduct::Placed(extent) => extent.size,
            NativeProduct::Retained { record, .. } => record.size,
            NativeProduct::Positioned { .. } => 0,
        };
        if weight > BODY_CACHE_BYTES {
            return build();
        }

        // ---- Reuse: publish only a shared result slot while holding the request's index lock. ----
        let slot = {
            let mut cache = self
                .opened
                .lock()
                .map_err(|_| "native body cache lock failed; rebuild the native request")?;
            'reserve: loop {
                if let Some((slot, _)) = cache.rows.get(&position) {
                    break Arc::clone(slot);
                }
                while cache.rows.len() >= BODY_CACHE_ROWS || cache.bytes > BODY_CACHE_BYTES - weight {
                    let completed = cache
                        .rows
                        .iter()
                        .find_map(|(position, (slot, _))| slot.get().is_some().then_some(*position));
                    if let Some(position) = completed {
                        if let Some((_, removed)) = cache.rows.remove(&position) {
                            cache.bytes -= removed;
                        }
                    } else {
                        // Active results retain their reservation; admission waits rather than duplicating a build.
                        cache = self
                            .cache_ready
                            .wait(cache)
                            .map_err(|_| "native body cache wait failed; rebuild the native request")?;
                        continue 'reserve;
                    }
                }
                let slot = Arc::new(OnceLock::new());
                cache.rows.insert(position, (Arc::clone(&slot), weight));
                cache.bytes += weight;
                break slot;
            }
        };

        // ---- Selection: same-position readers share one result; other positions proceed independently. ----
        let result = slot.get_or_init(build);
        // Pair notification with the index lock so a waiter cannot miss completion before it starts waiting.
        let cache = self
            .opened
            .lock()
            .map_err(|_| "native body cache lock failed; rebuild the native request")?;
        self.cache_ready.notify_all();
        drop(cache);
        let opened = result.as_ref().map_err(Clone::clone)?;
        Ok((Arc::clone(&opened.0), opened.1.clone()))
    }

    /// Inspect actual boundary counts without interpreting trace output or materializing another function.
    #[cfg(test)]
    fn counts(&self) -> CountSnapshot {
        CountSnapshot {
            functions_encoded: self.counts.functions_encoded.load(Ordering::Relaxed),
            schemas_written: self.counts.schemas_written.load(Ordering::Relaxed),
            schemas_admitted: self.counts.schemas_admitted.load(Ordering::Relaxed),
            rows_written: self.counts.rows_written.load(Ordering::Relaxed),
            rows_read: self.counts.rows_read.load(Ordering::Relaxed),
            rows_checked: self.counts.rows_checked.load(Ordering::Relaxed),
        }
    }
}

/// The exact canonical schema envelope is a file header only; a function extent carries no schema or selector list.
fn product_header() -> Result<Vec<u8>, String> {
    let schema = incan_mir_plan_native::staged_native_product_schema()?;
    let mut header = Vec::with_capacity(PRODUCTS_MAGIC.len() + 8 + schema.len());
    header.extend_from_slice(PRODUCTS_MAGIC);
    header.extend_from_slice(
        &u64::try_from(schema.len())
            .map_err(|why| why.to_string())?
            .to_le_bytes(),
    );
    header.extend_from_slice(&schema);
    Ok(header)
}

/// Check a selected mapped extent's arithmetic and byte ceiling before exposing its borrowed range.
fn selected_bytes<'a>(view: &'a MappedView, extent: &ProductExtent) -> Result<&'a [u8], String> {
    if extent.size > 1_073_741_824 {
        return Err("staged product extent exceeds its bound; rebuild the native request".into());
    }
    let start = usize::try_from(extent.offset).map_err(|why| why.to_string())?;
    let end = start
        .checked_add(extent.size)
        .ok_or("staged product extent overflows; rebuild the native request")?;
    view.0
        .as_bytes()
        .get(start..end)
        .ok_or_else(|| "staged product lies outside its mapping; rebuild the native request".into())
}

/// Authenticate only the selected cell against the settled receipt before any typed reconstruction.
fn verify_digest(bytes: &[u8], extent: &ProductExtent) -> Result<(), String> {
    let mut digest = WireDigest::new(io::sink());
    digest.write_all(bytes).map_err(|why| why.to_string())?;
    if digest.finish().1 != extent.digest {
        return Err("staged frame product differs from the one its frame settled; rebuild the native request".into());
    }
    Ok(())
}

/// Digest the unit slots of the static cells a staged payload names; `None` when it names none.
fn cell_digest(cells: &[i64]) -> Result<Option<[u8; 32]>, String> {
    if cells.is_empty() {
        return Ok(None);
    }
    postcard::to_io(cells, WireDigest::new(io::sink()))
        .map(|writer| Some(writer.finish().1))
        .map_err(|why| why.to_string())
}

#[cfg(test)]
mod cell_tests {
    use incan_mir_plan_native::{
        Callee, CalleeKind, Function, PlanType, TerminatorKind, Unwind, block, place, source_span,
    };

    use super::{NativeProduct, RecordPlacement, RetainedFrame, StagedProducts};

    /// A function that reads the static at unit slot `slot`, or reads nothing.
    fn reading(slot: Option<i64>) -> Function {
        let span = source_span("cells.incn", 1, 1);
        let exit = match slot {
            Some(slot) => TerminatorKind::Call(
                Callee {
                    kind: CalleeKind::StaticLoad(slot),
                    span: span.clone(),
                },
                Vec::new(),
                place(0, &span),
                1,
                Unwind::Continue,
            ),
            None => TerminatorKind::Return,
        };
        Function::new(
            "read_count".to_owned(),
            Vec::new(),
            PlanType::Unit,
            Vec::new(),
            vec![
                block(Vec::new(), exit, &span),
                block(Vec::new(), TerminatorKind::Return, &span),
            ],
            span,
        )
    }

    /// A product's cells follow the slots its functions name, whether this build lowered it or reused its record, so
    /// a static moved by an edit elsewhere gives the frame another native input; a frame naming no static has none.
    #[test]
    fn a_staged_product_carries_the_slots_of_its_static_cells() -> Result<(), String> {
        let mut staged = StagedProducts::default();
        let cells = |product: NativeProduct| product.cells();
        let lowered_at_0 = cells(staged.stage(&reading(Some(0)), &[])?);
        let lowered_at_1 = cells(staged.stage(&reading(Some(1)), &[])?);
        assert!(lowered_at_0.is_some() && lowered_at_0 != lowered_at_1);
        assert!(cells(staged.stage(&reading(None), &[])?).is_none());
        assert!(cells(staged.stage_placed(&reading(Some(1)))?) == lowered_at_1);
        // A reused frame names the cells of the function its record restored to: the same input as the frame lowered.
        let mut reused = |slot| {
            let frame = RetainedFrame {
                placement: RecordPlacement::Kept,
                references: Vec::new(),
                declared: None,
            };
            let function = reading(slot);
            let references = incan_mir_plan_native::product_nominals(&function, &[], &[])?;
            let nominals = references
                .iter()
                .map(|reference| incan_mir_plan_native::ProductNominal {
                    kind: reference.kind,
                    identity: format!("cell:{}", reference.index),
                    digest: "current".into(),
                })
                .collect::<Vec<_>>();
            let body = incan_mir_plan_native::encode_product(&function, &[], &nominals, &[])?;
            let record = incan_mir_plan_native::PlanFunctionRecord {
                inputs: vec!["staged-static-cell-control".into()],
                requests: Vec::new(),
                digest: incan_mir_plan_native::plan_function_digest(&body, &[])?,
                function: body,
            };
            let record = incan_mir_plan_native::encode_plan_function_record(&record)?;
            let rows = staged.retain(&function, &record, &frame, &[])?;
            rows.first()
                .copied()
                .map(cells)
                .ok_or_else(|| "retained owner row is absent".to_owned())
        };
        assert!(reused(Some(1))? == lowered_at_1);
        assert!(reused(Some(0))? == lowered_at_0);
        assert!(reused(None)?.is_none());
        verify_selected_product_rows()?;
        verify_shape_product_authority()?;
        verify_inflight_body_reuse()?;
        verify_retained_selection()?;
        super::super::native_bodies::verify_native_receipt()?;
        Ok(())
    }

    /// A consuming request decodes each retained group once, releases completed executables immediately, and
    /// retires the group after its final member. Independent optional report reads remain bounded and reloadable.
    fn verify_retained_selection() -> Result<(), String> {
        use incan_mir_plan_native::FunctionSlot;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let mut staged = StagedProducts::default();
        let owner = reading(None);
        let mut helper = reading(None);
        helper.name = "helper".into();
        let mut unused = reading(None);
        unused.name = "unopened".into();
        let helpers = [helper, unused];
        let record =
            crate::scalar_store::encoded_record(&["checked-input".into()], &owner, &[], &[], &[], helpers.iter(), &[])?;
        let frame = RetainedFrame {
            placement: RecordPlacement::Kept,
            references: Vec::new(),
            declared: Some((true, Vec::new())),
        };
        let mut groups = Vec::new();
        let group_count = super::BODY_CACHE_ROWS + 1;
        for _ in 0..group_count {
            groups.push(staged.retain(&owner, &record, &frame, &helpers)?);
        }
        let counts = staged.counts();
        assert_eq!(
            (counts.functions_encoded, counts.schemas_written, counts.rows_written),
            (0, 1, group_count)
        );
        assert_eq!((counts.rows_read, counts.rows_checked), (0, 0));
        let pending = || -> Result<usize, String> { Ok(staged.retained.lock().map_err(|why| why.to_string())?.len()) };
        let builds = AtomicUsize::new(0);
        let build = |(function, externals): super::FrameProduct| -> Result<super::OpenedBody, String> {
            builds.fetch_add(1, Ordering::Relaxed);
            assert_eq!(function.is_async, function.name == "read_count");
            Ok((FunctionSlot::from(function).share_body(), externals))
        };
        let mut outside = groups[0][0];
        if let NativeProduct::Retained { record, .. } = &mut outside {
            record.offset = staged.end;
        }
        assert!(staged.read(&outside).is_err());
        assert!(staged.take_retained(&outside, build).is_err());
        assert_eq!((pending()?, staged.counts().rows_read), (0, 0));

        // ---- Native selection keeps only unopened members, beyond the completed-body cache's capacity ----
        for (index, rows) in groups.iter().enumerate() {
            assert_eq!(rows.len(), 3);
            let selected = staged.take_retained(&rows[1], build)?;
            assert_eq!(builds.load(Ordering::Relaxed), index + 1);
            assert!(staged.take_retained(&rows[1], build).is_err());
            assert!(selected.1.is_empty());
            let released = Arc::downgrade(&selected.0);
            drop(selected);
            assert!(released.upgrade().is_none());
            assert_eq!(pending()?, index + 1);
        }
        for (index, rows) in groups.iter().enumerate() {
            let restored = NativeProduct::restore_receipt(rows[0].capture_receipt()?)?;
            let selected = staged.take_retained(&restored, build)?;
            assert_eq!(builds.load(Ordering::Relaxed), group_count + index + 1);
            assert!(selected.0.is_async);
            let released = Arc::downgrade(&selected.0);
            drop(selected);
            assert!(released.upgrade().is_none());
            assert_eq!(pending()?, group_count);
        }
        for (index, rows) in groups.iter().enumerate() {
            let selected = staged.take_retained(&rows[2], build)?;
            assert_eq!(selected.0.name, "unopened");
            let released = Arc::downgrade(&selected.0);
            drop(selected);
            assert!(released.upgrade().is_none());
            assert_eq!(pending()?, group_count - index - 1);
        }
        assert_eq!(builds.load(Ordering::Relaxed), group_count * 3);
        let counts = staged.counts();
        assert_eq!(
            (counts.functions_encoded, counts.rows_read, counts.rows_checked),
            (0, group_count, group_count)
        );

        // ---- Optional reports replay after native consumption and share only the existing bounded read cache ----
        let read = |position: usize| {
            staged.open_cached(position, &groups[position][0], || {
                build(staged.read(&groups[position][0])?)
            })
        };
        let first = read(0)?;
        let repeated = read(0)?;
        assert!(Arc::ptr_eq(&first.0, &repeated.0));
        assert_eq!(builds.load(Ordering::Relaxed), group_count * 3 + 1);
        let released = Arc::downgrade(&first.0);
        drop((first, repeated));
        for position in 1..group_count {
            let selected = read(position)?;
            assert!(selected.0.is_async);
        }
        assert!(released.upgrade().is_none());
        assert!(read(0)?.0.is_async);
        assert_eq!(builds.load(Ordering::Relaxed), group_count * 4 + 1);
        assert_eq!(pending()?, 0);
        let counts = staged.counts();
        assert_eq!(
            (counts.functions_encoded, counts.rows_read, counts.rows_checked),
            (0, group_count * 2 + 1, group_count * 2 + 1)
        );
        let partial = Some(groups[0][..1].to_vec());
        assert!(super::DeclaredFrame::retained(&owner, Vec::new(), &helpers, partial, &Default::default()).is_err());
        Ok(())
    }

    /// Fresh rows and unchanged publications share one sealed graph, while the original publication remains
    /// self-contained.
    fn verify_shape_product_authority() -> Result<(), String> {
        use incan_mir_plan_native::{EventReference, NominalKind, ProductNominal};
        use incan_mir_plan_native::{ShapeDeclaration, ShapeText, ShapeTextNode, StoredShape};

        let mut function = reading(None);
        let mut shape = StoredShape {
            root: ShapeDeclaration {
                name: "Root".into(),
                identity: None,
                renamed_from: Vec::new(),
                renamed_from_lifecycle: None,
                selector: Some("record@010203040506".into()),
                spelling: Some(0),
                reaches: Vec::new(),
                fields: Vec::new(),
                variants: Vec::new(),
                identity_absence: Some("test control".into()),
            },
            declarations: Vec::new(),
            spelling_graph: (0..=30)
                .map(|level| ShapeTextNode {
                    key: format!("level{level:02}"),
                    value: if level == 30 {
                        ShapeText::Text("int".into())
                    } else {
                        ShapeText::Sequence("tuple<".into(), ",".into(), ">".into(), vec![level + 1, level + 1])
                    },
                })
                .collect(),
        };
        shape.root.selector = Some("type00".into());
        shape.root.reaches = vec!["type01".into()];
        shape.declarations = (1..=30)
            .map(|level| {
                let mut declaration = shape.root.clone();
                declaration.name = format!("Level{level}");
                declaration.selector = Some(format!("type{level:02}"));
                declaration.spelling = Some(level);
                declaration.reaches = if level == 30 {
                    Vec::new()
                } else {
                    vec![format!("type{:02}", level + 1)]
                };
                declaration
            })
            .collect();
        function.blocks[0].terminator.kind = TerminatorKind::Call(
            Callee {
                kind: CalleeKind::ShapeMetadata("Root".into(), 1, shape.into()),
                span: function.span.clone(),
            },
            Vec::new(),
            place(0, &function.span),
            1,
            Unwind::Continue,
        );
        let mut staged = StagedProducts::default();
        let rows = (0..32)
            .map(|_| staged.stage(&function, &[]))
            .collect::<Result<Vec<_>, _>>()?;
        let identities = [ProductNominal {
            kind: NominalKind::Model,
            identity: "shape-info".into(),
            digest: "current".into(),
        }];
        let body = incan_mir_plan_native::encode_product(&function, &[], &identities, &[])?;
        let publication =
            incan_mir_plan_native::encode_plan_function_record(&incan_mir_plan_native::PlanFunctionRecord {
                inputs: vec!["shape-control".into()],
                requests: Vec::new(),
                digest: incan_mir_plan_native::plan_function_digest(&body, &[])?,
                function: body.clone(),
            })?;
        let references = [EventReference {
            kind: "model".into(),
            index: 1,
            name: String::new(),
        }];
        let frame = RetainedFrame {
            placement: RecordPlacement::Kept,
            references: references.to_vec(),
            declared: None,
        };
        let retained = staged.retain(&function, &publication, &frame, &[])?;
        assert_eq!(
            (
                staged.authority()?.nodes().len(),
                staged.authority()?.declarations().len(),
                staged.authority()?.selections().len()
            ),
            (31, 31, 1)
        );
        assert!(
            staged.authority()?.selections()[0].declarations.is_none()
                && staged.authority()?.selections()[0].nodes.is_none()
        );
        assert!(staged.read(&rows[0])?.0 == function);
        let nominal = [incan_mir_plan_native::NominalReference::unnamed(NominalKind::Model, 1)];
        assert!(incan_mir_plan_native::decode_product(&body, &nominal)?.0 == function);
        assert_eq!(
            incan_mir_plan_native::decode_plan_function_record(&publication)?.function,
            body
        );
        let scratch = ProductDirectory::create()?;
        staged.transfer(&scratch.0).map_err(|why| why.to_string())?;
        let size = std::fs::metadata(scratch.0.join(super::PRODUCTS))
            .map_err(|why| why.to_string())?
            .len();
        assert!(size < 262_144);
        let mapped = StagedProducts::reopen(&scratch.0).map_err(|why| why.to_string())?;
        assert!(mapped.read(&rows[31])?.0 == function);
        let opened = mapped.take_retained(&retained[0], |(function, externals)| {
            Ok((
                incan_mir_plan_native::FunctionSlot::from(function).share_body(),
                externals,
            ))
        })?;
        assert!(**opened.0 == function);
        assert_eq!(staged.counts().functions_encoded, 32);
        Ok(())
    }

    /// An active body's reserved slot survives cache pressure, and another reader shares its single producer.
    fn verify_inflight_body_reuse() -> Result<(), String> {
        use incan_mir_plan_native::FunctionSlot;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, mpsc};
        use std::time::Duration;

        let mut staged = StagedProducts::default();
        let product = staged.stage(&reading(None), &[])?;
        let builds = AtomicUsize::new(0);
        let (started, pending) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let staged = &staged;
        let builds = &builds;
        std::thread::scope(move |scope| -> Result<(), String> {
            let first = scope.spawn(move || {
                staged.open_cached(0, &product, || {
                    builds.fetch_add(1, Ordering::Relaxed);
                    started.send(()).map_err(|why| why.to_string())?;
                    released.recv().map_err(|why| why.to_string())?;
                    Ok((FunctionSlot::from(reading(None)).share_body(), Vec::new()))
                })
            });
            pending
                .recv_timeout(Duration::from_secs(5))
                .map_err(|why| why.to_string())?;
            // Completed siblings may be evicted; the blocked producer keeps its bounded reservation.
            for position in 1..=super::BODY_CACHE_ROWS {
                staged.open_cached(position, &product, || {
                    Ok((FunctionSlot::from(reading(None)).share_body(), Vec::new()))
                })?;
            }
            {
                let cache = staged.opened.lock().map_err(|why| why.to_string())?;
                assert!(cache.rows.contains_key(&0));
                assert!(cache.rows.len() <= super::BODY_CACHE_ROWS);
                assert!(cache.bytes <= super::BODY_CACHE_BYTES);
            }
            let second = scope.spawn(move || {
                staged.open_cached(0, &product, || {
                    builds.fetch_add(1, Ordering::Relaxed);
                    Ok((FunctionSlot::from(reading(None)).share_body(), Vec::new()))
                })
            });
            release.send(()).map_err(|why| why.to_string())?;
            let first = first.join().map_err(|_| "first selected body reader panicked")??;
            let second = second.join().map_err(|_| "second selected body reader panicked")??;
            assert_eq!(builds.load(Ordering::Relaxed), 1);
            assert!(Arc::ptr_eq(&first.0, &second.0));
            Ok(())
        })
    }

    /// A one-function edit reads/checks only its selected row and writes no unchanged function or schema.
    fn verify_selected_product_rows() -> Result<(), String> {
        // ---- Cold staging: each function is a bare row under one schema. ----
        let mut staged = StagedProducts::default();
        let products = (0..32)
            .map(|slot| staged.stage(&reading(Some(slot)), &[]))
            .collect::<Result<Vec<_>, _>>()?;
        let before = staged.counts();
        assert_eq!(
            (
                before.schemas_written,
                before.rows_written,
                before.rows_read,
                before.rows_checked
            ),
            (1, 32, 0, 0)
        );

        // ---- One edit: no unchanged row is read, checked or written. ----
        let changed = staged.stage(&reading(Some(99)), &[])?;
        let edited = staged.counts();
        assert_eq!(
            (
                edited.schemas_written - before.schemas_written,
                edited.rows_written - before.rows_written
            ),
            (0, 1)
        );
        assert_eq!((edited.rows_read, edited.rows_checked), (0, 0));
        let NativeProduct::Lowered(first) = products[0] else {
            return Err("expected a lowered row".into());
        };
        assert!(!staged.bytes(&first)?.starts_with(b"CRMB"));

        // ---- Consumer: one admission and only selected-row reconstruction, including repeat opens. ----
        verify_mapped_selection(&staged, &products, &changed)?;
        Ok(())
    }

    /// Transfer the exact file, admit its schema once, and cache selected final bodies under this request only.
    fn verify_mapped_selection(
        staged: &StagedProducts,
        products: &[NativeProduct],
        changed: &NativeProduct,
    ) -> Result<(), String> {
        use incan_mir_plan_native::FunctionSlot;
        use std::sync::Arc;

        // ---- Admission: map one exact current products file, with every body initially unopened. ----
        let scratch = ProductDirectory::create()?;
        staged.transfer(&scratch.0).map_err(|why| why.to_string())?;
        let mapped = StagedProducts::reopen(&scratch.0).map_err(|why| why.to_string())?;
        let open = |position, product| {
            mapped.open_cached(position, product, || {
                let (function, externals) = mapped.read(product)?;
                Ok((FunctionSlot::from(function).share_body(), externals))
            })
        };

        // ---- Selection: revisit the first body after another selected body without reading either again. ----
        let first = open(0, &products[0])?;
        let edited = open(32, changed)?;
        let again = open(0, &products[0])?;
        assert!(Arc::ptr_eq(&first.0, &again.0));
        assert!(!Arc::ptr_eq(&first.0, &edited.0));
        let counts = mapped.counts();
        assert_eq!(
            (
                counts.schemas_admitted,
                counts.schemas_written,
                counts.rows_read,
                counts.rows_checked,
                counts.rows_written
            ),
            (1, 0, 2, 2, 0)
        );

        // ---- Refusal: release every mapping before deliberately damaging the test-owned file. ----
        drop(mapped);
        verify_product_refusals(&scratch, products)?;
        Ok(())
    }

    /// Damaged unselected cells remain unopened; a selected damaged cell or a foreign/truncated schema is refused.
    fn verify_product_refusals(scratch: &ProductDirectory, products: &[NativeProduct]) -> Result<(), String> {
        // ---- Selected cells: corruption in an unrelated row does not prevent reading the requested one. ----
        let path = scratch.0.join(super::PRODUCTS);
        let mut bytes = std::fs::read(&path).map_err(|why| why.to_string())?;
        let NativeProduct::Lowered(extent) = products[1] else {
            return Err("expected lowered row".into());
        };
        let offset = usize::try_from(extent.offset).map_err(|why| why.to_string())?;
        bytes[offset] ^= 0xff;
        std::fs::write(&path, &bytes).map_err(|why| why.to_string())?;
        let mapped = StagedProducts::reopen(&scratch.0).map_err(|why| why.to_string())?;
        assert!(mapped.read(&products[0])?.0 == reading(Some(0)));
        assert!(mapped.read(&products[1]).is_err());
        drop(mapped);

        // ---- File schema: every earlier, truncated or foreign dictionary is refused before a row is read. ----
        let header = super::product_header()?;
        for invalid in [b"old native products".as_slice(), &header[..header.len() - 1]] {
            std::fs::write(&path, invalid).map_err(|why| why.to_string())?;
            assert!(StagedProducts::reopen(&scratch.0).is_err());
        }
        // ---- Shared authority: a truncated or damaged footer is refused before selecting any body. ----
        let mut damaged_footer = bytes.clone();
        let last = damaged_footer.len() - 1;
        damaged_footer[last] ^= 1;
        for invalid in [&bytes[..bytes.len() - 1], damaged_footer.as_slice()] {
            std::fs::write(&path, invalid).map_err(|why| why.to_string())?;
            assert!(StagedProducts::reopen(&scratch.0).is_err());
        }
        let mut foreign = header;
        let last = foreign.len() - 1;
        foreign[last] ^= 1;
        std::fs::write(&path, foreign).map_err(|why| why.to_string())?;
        assert!(StagedProducts::reopen(&scratch.0).is_err());
        Ok(())
    }

    /// A test-owned directory whose only file is the staged-products file this contract creates.
    struct ProductDirectory(std::path::PathBuf);

    impl ProductDirectory {
        /// Reserve a fresh directory without taking ownership of any prior test's files.
        fn create() -> Result<Self, String> {
            static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            loop {
                let serial = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let path = std::env::temp_dir().join(format!("incan-staged-products-{}-{serial}", std::process::id()));
                match std::fs::create_dir(&path) {
                    Ok(()) => return Ok(Self(path)),
                    Err(why) if why.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(why) => return Err(why.to_string()),
                }
            }
        }
    }

    impl Drop for ProductDirectory {
        /// Remove only the literal file and empty directory this contract owns, including after an assertion fails.
        fn drop(&mut self) {
            let _ = std::fs::remove_file(self.0.join(super::PRODUCTS));
            let _ = std::fs::remove_dir(&self.0);
        }
    }

    /// Binding keeps a frame without cells at its checked input and gives each set of slots its own input.
    #[test]
    fn a_frame_input_binds_its_cells() -> Result<(), String> {
        let input = "sha256:checked".to_owned();
        assert!(super::super::native_bodies::bind_cells(input.clone(), None)? == input);
        let at_0 = super::super::native_bodies::bind_cells(input.clone(), Some([0; 32]))?;
        let at_1 = super::super::native_bodies::bind_cells(input.clone(), Some([1; 32]))?;
        assert!(at_0 != input && at_0 != at_1);
        Ok(())
    }
}
