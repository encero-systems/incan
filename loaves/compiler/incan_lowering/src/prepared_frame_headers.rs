//! What a lowered frame declares to the native session, and its product until rustc asks for it.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

use incan_mir_plan_native::{Callee, ExternalFunction, Function, FunctionSlot, NativeBodyUse, PlanType};
use incan_semantics_core::wire_digest::WireDigest;

use crate::callable_methods::boxed_adopters;

/// The file that carries a unit's staged products beside its checked receipt.
const PRODUCTS: &str = "native-products";

/// One frame's declaration, read from its lowered product. Nothing else declares a lowered frame.
pub(super) struct FrameHeader {
    declaration: FunctionSlot,
    effects: Vec<Callee>,
    rust_items: Vec<String>,
    /// Each nominal the product boxes into a callable view, with that view's signature.
    pub(super) adopters: Vec<(i64, Vec<PlanType>)>,
}

impl From<&Function> for FrameHeader {
    /// Index the uses the product's declaration selects, in the order the product makes them.
    fn from(product: &Function) -> Self {
        let declaration = FunctionSlot::from(product.declaration());
        let (mut effects, mut rust_items) = (Vec::new(), Vec::new());
        for used in declaration.native_uses() {
            match used {
                NativeBodyUse::Call(callee) => effects.push(callee.clone()),
                NativeBodyUse::RustItem(path) => rust_items.push(path.to_owned()),
            }
        }
        Self {
            declaration,
            effects,
            rust_items,
            adopters: boxed_adopters(product)
                .map(|(owner, signature)| (owner, signature.to_vec()))
                .collect(),
        }
    }
}

impl FrameHeader {
    /// The declared function: its ABI, its locals and the blocks that hold only its native uses.
    pub(super) fn declaration(&self) -> &Function {
        &self.declaration
    }

    /// Lend the callable's native signature. An implicit yield is its first parameter, as in the product.
    pub(super) fn signature(&self) -> crate::OrdinaryFrameSignature<'_> {
        let declared = self.declaration();
        crate::OrdinaryFrameSignature {
            name: &declared.name,
            parameters: &declared.parameters,
            yield_parameter: None,
            return_type: &declared.return_type,
            span: &declared.span,
            is_async: declared.is_async,
            attributes: &declared.attributes,
            signature_lifetimes: &declared.signature_lifetimes,
            generic_loans: &declared.generic_loans,
            retained_result_source: declared.retained_result_source,
            injected_call: None,
            native_effects: crate::NativeFrameEffects::independent(&self.effects),
            rust_items: &self.rust_items,
            future_callee: declared.future_callee.as_ref(),
        }
    }

    /// Lend the carrier of every local the product has, its return slot and parameters first.
    pub(super) fn local_types(&self) -> impl Iterator<Item = &PlanType> {
        self.declaration.locals.iter().map(|local| &local.ty)
    }
}

/// One frame ready to enter the unit's roster: its declaration and whatever its product reaches.
pub(super) struct DeclaredFrame {
    pub(super) function: DeclaredFunction,
    /// Native functions the frame and its helpers call, before any runtime facade redirects them.
    pub(super) externals: Vec<ExternalFunction>,
    /// The functions this frame's lowering synthesizes, in the order its product holds them.
    pub(super) helpers: Vec<DeclaredFunction>,
}

/// One declared function and its staged product. A declaration read from an earlier product has none yet.
pub(super) struct DeclaredFunction {
    pub(super) header: FrameHeader,
    pub(super) product: Option<ProductExtent>,
}

impl DeclaredFunction {
    /// Declare a function whose product stays where an earlier build or publication left it.
    pub(super) fn unstaged(product: &Function) -> Self {
        Self {
            header: FrameHeader::from(product),
            product: None,
        }
    }

    /// Name the declared native symbol.
    pub(super) fn name(&self) -> &str {
        &self.header.declaration().name
    }
}

/// One frame's product as rustc or publication reads it, before any runtime facade redirects its calls.
#[derive(serde::Deserialize)]
pub(super) struct FrameProduct {
    pub(super) function: Function,
    pub(super) externals: Vec<ExternalFunction>,
    /// The instance requests publication records with a keyed product, or why it can't record them.
    pub(super) requests: Option<Result<Vec<Vec<u8>>, String>>,
}

/// The encoder's loan of a [`FrameProduct`].
#[derive(serde::Serialize)]
struct StagedProduct<'a> {
    function: &'a Function,
    externals: &'a [ExternalFunction],
    requests: Option<Result<Vec<Vec<u8>>, String>>,
}

/// Where one staged product lies in the unit's store, and the digest that admits it there.
#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
pub(super) struct ProductExtent {
    offset: u64,
    size: usize,
    digest: [u8; 32],
}

impl ProductExtent {
    /// Whether two extents hold the same product.
    pub(super) fn holds(&self, other: &Self) -> bool {
        (self.size, self.digest) == (other.size, other.digest)
    }
}

/// The unit's lowered products, written once as each frame is declared and read when rustc claims the frame. A unit
/// with a private staging directory keeps them in a file there, so a large unit doesn't hold them in memory.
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

    /// Reopen the products that a checked receipt's extents name.
    pub(super) fn reopen(directory: &Path) -> io::Result<Self> {
        let file = File::open(directory.join(PRODUCTS))?;
        let end = file.metadata()?.len();
        Ok(Self {
            store: ProductStore::File(file),
            end,
        })
    }

    /// Leave the products where a checked receipt's reader finds them.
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

    /// Stage a lowered product and return what it declares.
    pub(super) fn stage(
        &mut self,
        function: &Function,
        externals: &[ExternalFunction],
        requests: Option<Result<Vec<Vec<u8>>, String>>,
    ) -> Result<DeclaredFunction, String> {
        let product = StagedProduct {
            function,
            externals,
            requests,
        };
        let encoded = postcard::to_allocvec(&product).map_err(|why| why.to_string())?;
        let mut digest = WireDigest::new(io::sink());
        digest.write_all(&encoded).map_err(|why| why.to_string())?;
        let extent = ProductExtent {
            offset: self.end,
            size: encoded.len(),
            digest: digest.finish().1,
        };
        match &mut self.store {
            ProductStore::Memory(bytes) => bytes.extend_from_slice(&encoded),
            ProductStore::File(file) => file
                .write_all(&encoded)
                .map_err(|why| format!("cannot stage the product of {}: {why}", function.name))?,
        }
        self.end += u64::try_from(encoded.len()).map_err(|why| why.to_string())?;
        Ok(DeclaredFunction {
            header: FrameHeader::from(function),
            product: Some(extent),
        })
    }

    /// Read one staged product, admitting exactly the bytes its frame staged.
    pub(super) fn read(&mut self, extent: &ProductExtent) -> Result<FrameProduct, String> {
        let mut encoded = vec![0; extent.size];
        match &mut self.store {
            ProductStore::Memory(bytes) => {
                let start = usize::try_from(extent.offset).map_err(|why| why.to_string())?;
                let staged = start.checked_add(extent.size).and_then(|end| bytes.get(start..end));
                encoded.copy_from_slice(staged.ok_or("staged frame product lies outside its store")?);
            }
            ProductStore::File(file) => file
                .seek(SeekFrom::Start(extent.offset))
                .and_then(|_| file.read_exact(&mut encoded))
                .map_err(|why| format!("cannot read a staged frame product: {why}"))?,
        }
        let mut digest = WireDigest::new(io::sink());
        digest.write_all(&encoded).map_err(|why| why.to_string())?;
        if digest.finish().1 != extent.digest {
            return Err("staged frame product differs from the one its frame declared".into());
        }
        postcard::from_bytes(&encoded).map_err(|why| format!("decode a staged frame product: {why}"))
    }
}
