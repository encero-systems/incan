//! Keep each settled frame's product until rustc asks for it.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::FileExt;
use std::path::Path;

use incan_mir_plan_native::{
    EventReference, ExternalFunction, Function, NativeAttribute, PositionChange, WirePositions,
    decode_plan_function_record, place_product_record,
};
use incan_semantics_core::wire_digest::WireDigest;

use super::headers::{DeclaredFrame, DeclaredFunction, FrameHeader, distinct_calls};
use crate::scalar_store::nominal_references;
use crate::trace_channel::frame_body;

/// The file that carries a unit's staged products beside its native handoff.
const PRODUCTS: &str = "native-products";

/// One function's product, before any runtime facade redirects its calls.
pub(super) type FrameProduct = (Function, Vec<ExternalFunction>);

/// The payload of a product that this build lowered.
#[derive(serde::Serialize)]
struct LoweredProduct<'a>(&'a Function, &'a [ExternalFunction]);

/// A record that an earlier build published or kept, as this unit reads it. The record's own bytes follow it.
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct RetainedFrame {
    pub(super) placement: RecordPlacement,
    /// The unit's declarations in the order the record names them.
    pub(super) references: Vec<EventReference>,
    /// The coroutine state and native attributes that the record leaves to the checked declaration.
    pub(super) declared: Option<(bool, Vec<NativeAttribute>)>,
}

/// Where the unit's source places a retained record's spans now.
#[derive(serde::Serialize, serde::Deserialize)]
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
#[derive(Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct ProductExtent {
    offset: u64,
    size: usize,
    digest: [u8; 32],
}

/// The place a settled frame's product is read from.
#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
pub(super) enum NativeProduct {
    /// A function that this build lowered.
    Lowered(ProductExtent),
    /// A function of a retained record: the frame's own first, then the helpers its lowering synthesized.
    Retained { record: ProductExtent, function: usize },
    /// An open callable, already placed under the unit's native positions.
    Placed(ProductExtent),
    /// A member of a module page that the unit admitted whole.
    Positioned { module: usize, member: usize },
}

impl NativeProduct {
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
}

/// The one place a unit's staged products are written.
enum ProductStore {
    Memory(Vec<u8>),
    File(File),
}

impl Default for StagedProducts {
    /// Hold the products of a unit without a staging directory.
    fn default() -> Self {
        Self {
            store: ProductStore::Memory(Vec::new()),
            end: 0,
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
        Ok(Self {
            store: ProductStore::File(file),
            end: 0,
        })
    }

    /// Reopen the products that a native handoff's extents name.
    pub(super) fn reopen(directory: &Path) -> io::Result<Self> {
        let file = File::open(directory.join(PRODUCTS))?;
        let end = file.metadata()?.len();
        Ok(Self {
            store: ProductStore::File(file),
            end,
        })
    }

    /// Leave the products where a native handoff's reader finds them.
    pub(super) fn transfer(&self, directory: &Path) -> io::Result<()> {
        let ProductStore::Memory(bytes) = &self.store else {
            return Ok(());
        };
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(directory.join(PRODUCTS))?;
        file.write_all(bytes)?;
        file.flush()
    }

    /// Stage a frame that this build lowered, with its helpers, and return what they declare.
    pub(super) fn stage_frame(
        &mut self,
        function: &Function,
        externals: Vec<ExternalFunction>,
        helpers: &[Function],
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
        })
    }

    /// Stage a function that this build lowered.
    pub(super) fn stage(
        &mut self,
        function: &Function,
        externals: &[ExternalFunction],
    ) -> Result<NativeProduct, String> {
        frame_body("encoded", &function.name);
        let payload = postcard::to_allocvec(&LoweredProduct(function, externals)).map_err(|why| why.to_string())?;
        self.write(&function.name, &[&payload]).map(NativeProduct::Lowered)
    }

    /// Stage an open callable, whose positions are already the unit's own.
    pub(super) fn stage_placed(&mut self, function: &Function) -> Result<NativeProduct, String> {
        frame_body("encoded", &function.name);
        let payload = postcard::to_allocvec(function).map_err(|why| why.to_string())?;
        self.write(&function.name, &[&payload]).map(NativeProduct::Placed)
    }

    /// Stage a retained record by its own bytes. Its functions aren't encoded again.
    pub(super) fn retain(&mut self, name: &str, record: &[u8], frame: &RetainedFrame) -> Result<ProductExtent, String> {
        frame_body("retained", name);
        let header = postcard::to_allocvec(frame).map_err(|why| why.to_string())?;
        self.write(name, &[&header, record])
    }

    /// Append one payload to the store.
    fn write(&mut self, name: &str, parts: &[&[u8]]) -> Result<ProductExtent, String> {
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
            }
        }
        let extent = ProductExtent {
            offset: self.end,
            size,
            digest: digest.finish().1,
        };
        self.end += u64::try_from(size).map_err(|why| why.to_string())?;
        Ok(extent)
    }

    /// Read one staged function with the calls it makes. An open callable's calls are already the unit's own.
    pub(super) fn read(&self, product: &NativeProduct) -> Result<FrameProduct, String> {
        let refused = |why: postcard::Error| format!("decode a staged frame product: {why}");
        match product {
            NativeProduct::Lowered(extent) => postcard::from_bytes(&self.bytes(extent)?).map_err(refused),
            NativeProduct::Placed(extent) => {
                let function = postcard::from_bytes(&self.bytes(extent)?).map_err(refused)?;
                Ok((function, Vec::new()))
            }
            NativeProduct::Retained { record, function } => {
                let payload = self.bytes(record)?;
                let (frame, record) = postcard::take_from_bytes::<RetainedFrame>(&payload).map_err(refused)?;
                frame.restore(record, *function)
            }
            NativeProduct::Positioned { .. } => Err("a module page's member has no staged product".into()),
        }
    }

    /// Read one payload, admitting exactly the bytes its frame staged.
    fn bytes(&self, extent: &ProductExtent) -> Result<Vec<u8>, String> {
        let mut payload = vec![0; extent.size];
        match &self.store {
            ProductStore::Memory(bytes) => {
                let start = usize::try_from(extent.offset).map_err(|why| why.to_string())?;
                let staged = start.checked_add(extent.size).and_then(|end| bytes.get(start..end));
                payload.copy_from_slice(staged.ok_or("staged frame product lies outside its store")?);
            }
            ProductStore::File(file) => file
                .read_exact_at(&mut payload, extent.offset)
                .map_err(|why| format!("cannot read a staged frame product: {why}"))?,
        }
        let mut digest = WireDigest::new(io::sink());
        digest.write_all(&payload).map_err(|why| why.to_string())?;
        if digest.finish().1 != extent.digest {
            return Err("staged frame product differs from the one its frame settled".into());
        }
        Ok(payload)
    }
}

impl RetainedFrame {
    /// Read one function of a record that the unit already admitted, in the unit's own declarations and places.
    fn restore(self, record: &[u8], function: usize) -> Result<FrameProduct, String> {
        let record = decode_plan_function_record(record)?;
        let placed = place_product_record(&record.function, &WirePositions::from(&self.placement))?;
        // The unit admitted the crates and runtime calls that the record names before it staged the record.
        let (mut owner, externals, mut helpers) = placed.restore_admitted(&nominal_references(&self.references)?)?;
        if let Some((is_async, attributes)) = self.declared {
            owner.is_async = is_async;
            owner.attributes = attributes;
        }
        match function.checked_sub(1) {
            None => Ok((owner, externals)),
            Some(helper) if helper < helpers.len() => Ok((helpers.swap_remove(helper), Vec::new())),
            Some(_) => Err("a retained record omits a helper its frame declared".into()),
        }
    }
}
