//! Settle every product a unit's native session can ask for, and read each one by its position.
//!
//! The compiler process settles the unit while it holds the checked declarations and layouts. What it hands on names
//! each frame by its position, its checked input and the staged record that holds its product, so the process that
//! runs rustc reads one product at a time and never a checked body, a declaration context or a layout table.

#[path = "prepared_native_frame_rows.rs"]
mod frame_rows;

use frame_rows::NativeFrames;

#[path = "prepared_native_receipts.rs"]
mod receipts;

#[cfg(test)]
pub(super) use receipts::verify_native_receipt;

use std::io::Write;
use std::path::Path;
use std::sync::Arc;

use incan_mir_plan_native::{ExternalFunction, Function, FunctionSlot, PositionedFunction, fold_native_product};

use super::frame_inputs::LibraryProjection;
use super::positioned_modules::ModuleLease;
use super::staged_products::{NativeProduct, StagedProducts};
use super::{FrameAddress, OrdinaryRecipe, PendingFrame, PreparedOrdinaryFrames};
use crate::LoweringError;
use crate::frame::declared_callee;
use crate::function_frames::LoweredFrame;
use crate::namespace_executable::NamespaceBodyDemand;
use crate::plan_modules::PlanAdmissions;
use crate::runtime_calls::RuntimeRedirects;

/// The settled products of one unit, in native order.
pub struct NativeBodies {
    frames: NativeFrames,
    /// What a library's metadata names every frame by, independently of where its sources lie.
    library_input: Option<[u8; 32]>,
    redirects: RuntimeRedirects,
    source_enums: i64,
    modules: Vec<ModuleLease>,
    /// The generation that produced the unit's published products, when it reads any.
    generation: Option<String>,
    admissions: PlanAdmissions,
    /// Every module page that the unit read, for its transfer to a worker.
    selected_pages: Vec<(String, [u8; 32])>,
    products: StagedProducts,
}

/// One frame as rustc asks for it.
struct NativeFrame {
    /// The checked input that rustc reuses the frame under.
    input: Option<String>,
    product: NativeProduct,
}

impl PreparedOrdinaryFrames {
    /// Settle the product of every frame, then give up the declarations and layouts the frames were lowered against.
    pub fn into_native_bodies(
        mut self,
        source_enums: i64,
        library: Option<&LibraryProjection<'_>>,
    ) -> Result<NativeBodies, LoweringError> {
        let inputs = self.body_inputs()?;
        let library_input = library.map(|library| self.library_input(library)).transpose()?;
        self.settle_checked_products()?;
        let mut frames = Vec::with_capacity(self.pending.len());
        for (frame, input) in std::mem::take(&mut self.pending).into_iter().zip(inputs) {
            let product = match frame.product {
                Some(product) => product,
                None => self.settle_generated(frame.declaration)?,
            };
            let input = input.map(|input| bind_cells(input, product.cells())).transpose()?;
            frames.push(NativeFrame { input, product });
        }
        let (mut generation, mut admissions, mut selected_pages) = Default::default();
        if let Some(products) = self.products {
            generation = Some(products.generation().to_owned());
            selected_pages = products.pages.selected();
            admissions = products.pages.into_admissions(&products.report)?;
        }
        Ok(NativeBodies {
            frames: frames.into(),
            library_input,
            redirects: self.runtime,
            source_enums,
            modules: self.modules,
            generation,
            admissions,
            selected_pages,
            products: self.staged,
        })
    }

    /// Settle the callables that were declared from a stored header, whose products publication holds.
    fn settle_checked_products(&mut self) -> Result<(), LoweringError> {
        for position in 0..self.pending.len() {
            let frame = &self.pending[position];
            if frame.product.is_some() {
                continue;
            }
            let OrdinaryRecipe::Checked(FrameAddress::Callable(body)) = frame.declaration else {
                continue;
            };
            let products = self.settle_callable(position, body)?;
            let functions = std::iter::once(position).chain(self.pending[position].helpers.clone());
            for (function, product) in functions.zip(products) {
                self.pending[function].product.get_or_insert(product);
            }
        }
        Ok(())
    }

    /// Read a callable's published product, or lower it when publication no longer has it. Return where the product of
    /// the callable and of each function it synthesizes was staged.
    fn settle_callable(&mut self, position: usize, body: usize) -> Result<Vec<NativeProduct>, LoweringError> {
        let mut keyed = self.products.take();
        let mut staged = std::mem::take(&mut self.staged);
        let scope = self.scope();
        let frame = &self.pending[position];
        let demand = match &keyed {
            Some(keyed) => keyed.demand(scope, body, frame.source)?,
            None => None,
        };
        let admits = |requests: &[_]| self.unadmitted_instance(requests).is_none();
        let held = match (&mut keyed, &demand) {
            (Some(keyed), Some(demand)) => keyed.restore(scope, &self.intrinsics, demand, &mut staged, &admits)?,
            _ => None,
        };
        let products = match held {
            Some((product, rows)) => {
                self.verify_product(frame, &product)?;
                if rows.len() != product.3.len() + 1 {
                    return Err(
                        "restored frame has a different staged helper count; rebuild the native request".into(),
                    );
                }
                rows
            }
            None => {
                let lines = self
                    .lines
                    .get(&frame.source)
                    .ok_or("checked frame has no selected line index")?;
                let read = NamespaceBodyDemand::OrdinaryFrame {
                    page_miss: "native frame settlement",
                };
                // The header that declared the frame already gave the unit every carrier its product names.
                let mut carriers = self.intrinsics.clone();
                let product = scope.lower(&frame.declaration, frame.source, Arc::clone(lines), read, &mut carriers)?;
                self.verify_product(frame, &product)?;
                if let (Some(keyed), Some(demand)) = (&mut keyed, &demand) {
                    let requests = product.2.encode(scope.context, scope.program);
                    keyed.publish(&carriers, demand, &product, requests)?;
                }
                let (function, externals, _, helpers) = &product;
                let mut products = vec![staged.stage(function, externals)?];
                for helper in helpers {
                    products.push(staged.stage(helper, &[])?);
                }
                products
            }
        };
        self.products = keyed;
        self.staged = staged;
        Ok(products)
    }

    /// Require a product to be the one its frame was declared from: the same native declarations, no instance outside
    /// the unit, and no runtime facade that its checked input doesn't name.
    fn verify_product(
        &self,
        frame: &PendingFrame,
        (function, externals, requests, helpers): &LoweredFrame,
    ) -> Result<(), LoweringError> {
        let declares = |frame: &PendingFrame, product: &Function| {
            let header = frame.header.as_ref();
            header.is_some_and(|header| *header.declaration() == product.declaration())
        };
        let same = frame.helpers.len() == helpers.len()
            && declares(frame, function)
            && frame
                .helpers
                .iter()
                .zip(helpers)
                .all(|(&position, helper)| declares(&self.pending[position], helper));
        if !same {
            return Err(format!(
                "checked body of {} lowers to other native declarations than it declared",
                frame.name
            )
            .into());
        }
        if let Some(request) = self.unadmitted_instance(&requests.instances) {
            return Err(format!(
                "checked body selected a native instance outside its declared roster: `{}` with arguments {:?} and owned slots {:?}",
                request.body.name, request.arguments, request.owned_callable_slots,
            )
            .into());
        }
        let undeclared = externals.iter().find(|external| {
            let callee = declared_callee(external);
            self.runtime.binding(&callee).is_some() && !frame.runtime_inputs.contains(&callee)
        });
        match undeclared {
            Some(external) => Err(format!(
                "checked body selected an undeclared runtime binding `{}`",
                external.path
            )
            .into()),
            None => Ok(()),
        }
    }

    /// Stage a frame that its declaration generates entirely, with no checked body behind it.
    fn settle_generated(&mut self, recipe: OrdinaryRecipe) -> Result<NativeProduct, LoweringError> {
        let (function, externals) = match recipe {
            OrdinaryRecipe::Checked(_) | OrdinaryRecipe::Instance(_) | OrdinaryRecipe::Lifted { .. } => {
                return Err("checked frame settled without a product".into());
            }
            OrdinaryRecipe::Open(product) => return self.staged.stage_placed(&product).map_err(Into::into),
            OrdinaryRecipe::Generated(root) => {
                let (function, externals, _, _) =
                    root.lower(&self.program.constructors, &self.context, &self.intrinsics)?;
                (function, externals)
            }
            OrdinaryRecipe::RuntimeAdapter(adapter) => (adapter.lower()?, Vec::new()),
            OrdinaryRecipe::CachedBinding(binding) => binding.lower(&self.program)?,
            OrdinaryRecipe::GeneratorConstructor(constructor) => (constructor.lower()?, Vec::new()),
            OrdinaryRecipe::BoxedFuture(export) => (export.lower(), Vec::new()),
            OrdinaryRecipe::AsyncRunner(entry) => (entry.lower()?, Vec::new()),
            OrdinaryRecipe::ModuleInitializer(entry) => (entry.lower()?, Vec::new()),
            OrdinaryRecipe::LiteralStatic(entry) => {
                entry.lower(&self.context, &self.program, &self.unions, &self.intrinsics)?
            }
            OrdinaryRecipe::ScalarAccessor(entry) => entry.lower(&self.program)?,
        };
        self.staged.stage(&function, &externals).map_err(Into::into)
    }
}

/// Bind a frame's checked input to the static cell slots its product names. Its native code spells each slot as a
/// literal, and an edit elsewhere can move one without changing the frame's checked meaning, so native reuse must not
/// keep the code the frame compiled to before the move. A frame that names no static keeps its checked input.
pub(super) fn bind_cells(input: String, cells: Option<[u8; 32]>) -> Result<String, String> {
    let Some(cells) = cells else {
        return Ok(input);
    };
    incan_semantics_core::semantic_digest::semantic_digest(&("incan.checked-native-cells/1", input, cells))
        .map_err(|why| why.to_string())
}

impl NativeBodies {
    /// Count the unit's frames, in the order of its native declarations.
    pub fn len(&self) -> usize {
        self.frames.len()
    }

    /// Whether the unit has no native frame.
    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    /// Lend the checked input that rustc reuses a frame under. A frame has none when nothing identifies its executable.
    pub fn input(&self, position: usize) -> Result<Option<&str>, String> {
        let frame = self.frames.get(position)?;
        Ok(frame.input.as_deref())
    }

    /// Lend what a library's metadata names every frame by.
    pub fn library_input(&self) -> Option<[u8; 32]> {
        self.library_input
    }

    /// Lend the module admissions that publication notes.
    pub fn admissions(&self) -> &PlanAdmissions {
        &self.admissions
    }

    /// Read one frame for publication or a report under this unit's positions and runtime calls. Completed reads
    /// use the bounded body cache and may replay immutable publication bytes after a native take.
    pub fn open(&self, position: usize) -> Result<(Arc<PositionedFunction>, Vec<ExternalFunction>), String> {
        let product = &self.frames.get(position)?.product;
        self.products
            .open_cached(position, product, || self.open_product(product))
            .map_err(|why| format!("native body at position {position}: {why}"))
    }

    /// Transfer one selected executable to rustc. The caller must enforce one native take per position. Retained
    /// groups keep only unopened members; the completed executable has no strong pending-cache reference.
    pub fn take(&self, position: usize) -> Result<(Arc<PositionedFunction>, Vec<ExternalFunction>), String> {
        let product = &self.frames.get(position)?.product;
        if matches!(product, NativeProduct::Retained { .. }) {
            return self
                .products
                .take_retained(product, |(function, externals)| self.place_product(function, externals))
                .map_err(|why| format!("native body at position {position}: {why}"));
        }
        self.open(position)
    }

    /// Restore and redirect one uncached selected product under this request's immutable inputs.
    fn open_product(
        &self,
        product: &NativeProduct,
    ) -> Result<(Arc<PositionedFunction>, Vec<ExternalFunction>), String> {
        if let NativeProduct::Positioned { module, member } = product {
            let lease = self
                .modules
                .get(*module)
                .ok_or("positioned frame has no selected page")?;
            return Ok((lease.member(*member)?.share_body(), Vec::new()));
        }
        let (function, externals) = self.products.read(product)?;
        if let NativeProduct::Placed(_) = product {
            return Ok((FunctionSlot::from(function).share_body(), externals));
        }
        self.place_product(function, externals)
    }

    /// Redirect and fold one owned decoded function without opening another body or retaining a publication reader.
    fn place_product(
        &self,
        mut function: Function,
        mut externals: Vec<ExternalFunction>,
    ) -> Result<(Arc<PositionedFunction>, Vec<ExternalFunction>), String> {
        if !self.redirects.bindings.is_empty() {
            self.redirects.redirect_owned(&mut function)?;
            externals.retain(|external| self.redirects.binding(&declared_callee(external)).is_none());
        }
        let placed = fold_native_product(function, &mut externals, self.source_enums)?;
        Ok((placed.share_body(), externals))
    }

    /// Write the unit's settled frames for the process that runs rustc, and leave their products in the same directory.
    /// No function, declaration context or layout is encoded here.
    pub fn write(&self, writer: impl Write, directory: &Path) -> Result<(), String> {
        self.products
            .transfer(directory)
            .map_err(|why| format!("cannot transfer the staged frame products: {why}"))?;
        self.write_receipt(writer)
    }

    /// Write the filename and digest of each selected module page, for its transfer before native code generation.
    pub fn stage_page_selection(&self, directory: &Path) -> Result<(), std::io::Error> {
        if self.selected_pages.is_empty() {
            return Ok(());
        }
        let file = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(directory.join("native-pages.list"))?;
        let mut output = std::io::BufWriter::new(file);
        for (name, digest) in &self.selected_pages {
            writeln!(output, "{name}\t{}", hex::encode(digest))?;
        }
        output.flush()
    }

    /// Move the authenticated receipt into its immutable owner and reopen the settled frame products.
    /// `records` is the worker's copy of the directory from which the unit selected its published products.
    pub fn read(encoded: Vec<u8>, directory: &Path, records: Option<&Path>) -> Result<Self, String> {
        let mut bodies = Self::read_owned_receipt(encoded)?;
        bodies.products = StagedProducts::reopen(directory)
            .map_err(|why| format!("cannot reopen the staged frame products: {why}"))?;
        if let Some(generation) = &bodies.generation {
            let records = records.ok_or("settled frames have no admitted product exchange")?;
            for lease in &mut bodies.modules {
                lease.reopen(records, generation, &bodies.admissions)?;
            }
        }
        Ok(bodies)
    }
}
