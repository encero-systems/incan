//! Read and retain the keyed product of each ordinary callable as the unit settles it.

use std::collections::BTreeSet;

use incan_mir_plan_native::{AdmittedFunction, AdmittedPlacement, EnumDeclaration, UnitNominals};
use incan_semantics_core::body_ir::{Body, BodyIrModule};

use super::positioned_modules::SelectedPages;
use super::settling::FrameScope;
use super::staged_products::{ProductExtent, RecordPlacement, RetainedFrame, StagedProducts};
use crate::SourceInputs;
use crate::async_::evaluator_name;
use crate::function_frames::{FrameRequests, LoweredFrame};
use crate::nominal_records::{product_nominal_table, sync_carriers, sync_product_models};
use crate::plan_modules::AdmittedProduct;
use crate::plan_product_inputs::{
    ProductInputs, linked_crates, ordinary_product_inputs, positioned_frame, producer_generation,
};
use crate::program_context::ProgramContext;
use crate::program_entries::{ProductWriter, RecordOwner, frame_label, record_lowered_ordinary};
use crate::scalar_store::{
    event_nodes, event_reference, report_evaluated_scalar_refusal, report_retained_scalar, restore_keyed_product,
    retained_module_scalar,
};
use crate::trace_channel::frame_product;
use crate::type_parameters::Instance;

/// One native compilation's authenticated product generation and named declaration lookup.
pub(super) struct OrdinaryProducts {
    directory: String,
    pub(super) report: String,
    generation: String,
    pub(super) checked_links: BTreeSet<String>,
    linked: BTreeSet<String>,
    nominals: UnitNominals,
    pub(super) pages: SelectedPages,
}

/// An ordinary callable whose product publication can hold, and what that product is known by.
pub(super) struct ProductDemand<'a> {
    body: &'a Body,
    position: usize,
    owner: RecordOwner,
    /// The product's key. A callable that the checker didn't witness completely has none.
    inputs: Option<ProductInputs<'a>>,
}

/// A frame's product from an earlier build, and the staged record that rustc reads it from.
pub(super) type HeldProduct = (LoweredFrame, ProductExtent);

impl OrdinaryProducts {
    /// Begin the keyed route only when a caller selected both the producer profile and its report. A unit that resumes
    /// after a runtime provider names its declarations again and keeps its pages.
    pub(super) fn select(
        program: &mut ProgramContext,
        context: &BodyIrModule,
        intrinsics: &[EnumDeclaration],
        inputs: &SourceInputs,
        pages: SelectedPages,
    ) -> Option<Self> {
        let directory = inputs.scalar_products.clone()?;
        let report = inputs.record_report.clone()?;
        let generation = producer_generation(Some(&directory))?;
        let nominals = product_nominal_table(program, intrinsics, Some(&directory));
        let checked_links = linked_crates(context);
        let linked = inputs.linked_native_crates.union(&checked_links).cloned().collect();
        Some(Self {
            directory,
            report,
            generation,
            checked_links,
            linked,
            nominals,
            pages,
        })
    }

    /// Lend the unit's named declarations and linked crates, which bind every product this unit reads or keeps.
    pub(super) fn authority(&self) -> (&UnitNominals, &BTreeSet<String>) {
        (&self.nominals, &self.linked)
    }

    /// Name the compiler generation whose lowering the unit's products come from.
    pub(super) fn generation(&self) -> &str {
        &self.generation
    }

    /// Name the directory that Oven staged the unit's published products in.
    pub(super) fn directory(&self) -> &str {
        &self.directory
    }

    /// Describe the carriers that closed instances added to the unit since the last product was read or kept.
    pub(super) fn describe_carriers(&mut self, intrinsics: &[EnumDeclaration]) {
        sync_carriers(&mut self.nominals, intrinsics);
    }

    /// Name the models that an instance added to the unit after its products were selected.
    pub(super) fn describe_models(&mut self, program: &mut ProgramContext) -> Result<(), String> {
        sync_product_models(program, &mut self.nominals)
    }

    /// Select what one ordinary callable's product is known by. Without a positioned frame publication can't hold it.
    pub(super) fn demand<'a>(
        &self,
        scope: FrameScope<'a>,
        position: usize,
        source: usize,
    ) -> Result<Option<ProductDemand<'a>>, String> {
        let body = &scope.context.bodies[position];
        if positioned_frame(&scope.program.recorded, body)?.is_none() {
            return Ok(None);
        }
        let inputs = ordinary_product_inputs(
            scope.context,
            body,
            "",
            &scope.files[source],
            scope.program.overflow_checks,
            Some(&self.directory),
            scope.witnesses,
            true,
            Some(&self.generation),
            None,
            &scope.program.recorded,
        )?;
        let owner = RecordOwner::of(scope.context, body, Some(&self.report), inputs.is_some())?;
        Ok(Some(ProductDemand {
            body,
            position,
            owner,
            inputs,
        }))
    }

    /// Read the product publication already holds for a callable, from its module's selected page or by its own key,
    /// and stage the record it came from. Report the reuse. An instance the unit doesn't admit makes it a miss.
    pub(super) fn restore(
        &mut self,
        scope: FrameScope<'_>,
        intrinsics: &[EnumDeclaration],
        demand: &ProductDemand<'_>,
        staged: &mut StagedProducts,
        admits: &dyn Fn(&[Instance]) -> bool,
    ) -> Result<Option<HeldProduct>, String> {
        let Some(inputs) = &demand.inputs else {
            return Ok(None);
        };
        self.describe_carriers(intrinsics);
        if let Some(held) = self.restore_member(scope, demand, inputs, staged, admits)? {
            frame_product("admitted", "ordinary", &frame_label(demand.body));
            return Ok(Some(held));
        }
        let Ok((product, capture)) = restore_keyed_product(
            &self.directory,
            &inputs.key,
            &self.nominals,
            &self.linked,
            Some(scope.context),
            Some(&inputs.span),
            &inputs.positions,
        ) else {
            return Ok(None);
        };
        let (function, runtime, references, helpers, requests) = product;
        let Some(requests) = FrameRequests::restore(&requests, scope.context, scope.program)
            .filter(|requests| admits(&requests.instances))
        else {
            return Ok(None);
        };
        let frame = retained_frame(inputs, references.iter().map(event_reference).collect());
        let record = staged.retain(&function.name, capture.encoded(), &frame)?;
        report_retained_scalar(
            Some(&self.report),
            &demand.owner.event(
                &self.directory,
                &inputs.key,
                &function.name,
                true,
                runtime.len(),
                &references,
                &inputs.positions,
            ),
            capture,
        )?;
        self.pages.report(&demand.owner.module);
        frame_product("reused", "ordinary", &frame_label(demand.body));
        Ok(Some(((function, runtime, requests, helpers), record)))
    }

    /// Read a callable's product from its module's selected page, and keep the evidence that admits it there.
    fn restore_member(
        &mut self,
        scope: FrameScope<'_>,
        demand: &ProductDemand<'_>,
        inputs: &ProductInputs<'_>,
        staged: &mut StagedProducts,
        admits: &dyn Fn(&[Instance]) -> bool,
    ) -> Result<Option<HeldProduct>, String> {
        let owner = &demand.owner;
        let Some(page) = self.pages.open(&owner.module, &self.directory, &self.generation)? else {
            return Ok(None);
        };
        let name = evaluator_name(scope.context, demand.body);
        let Ok(Some(selected)) = page.select_event(&name, &owner.identity) else {
            return Ok(None);
        };
        let Some(restored) = retained_module_scalar(&selected, inputs, &self.nominals, &self.linked, scope.context)
        else {
            return Ok(None);
        };
        let event = restored.event;
        let (function, runtime, references, helpers, requests) = restored.product;
        let Some(requests) = FrameRequests::restore(&requests, scope.context, scope.program)
            .filter(|requests| admits(&requests.instances))
        else {
            return Ok(None);
        };
        let references: Vec<_> = references.iter().map(event_reference).collect();
        let moved = event.identity != owner.identity || references != event.references || !restored.coordinates_match;
        let placement = moved.then(|| AdmittedPlacement {
            key: event.key.clone(),
            positions: event_nodes(&inputs.positions),
        });
        let frame = retained_frame(inputs, references.clone());
        let record = staged.retain(&function.name, restored.record.0.as_bytes(), &frame)?;
        let admission = AdmittedFunction {
            function: event.function,
            identity: owner.identity.clone(),
            references,
            placement,
        };
        let product = AdmittedProduct {
            key: event.key,
            digest: restored.digest,
            helpers: helpers.iter().map(|helper| helper.name.clone()).collect(),
        };
        self.pages.restored(event.module, demand.position, (admission, product));
        Ok(Some(((function, runtime, requests, helpers), record)))
    }

    /// Publish the product this build lowered for a callable, and tell whether publication can hold it.
    pub(super) fn publish(
        &mut self,
        intrinsics: &[EnumDeclaration],
        demand: &ProductDemand<'_>,
        (function, externals, _, helpers): &LoweredFrame,
        requests: Result<Vec<Vec<u8>>, String>,
    ) -> Result<bool, String> {
        self.pages.report(&demand.owner.module);
        let writer = ProductWriter {
            directory: None,
            report: Some(&self.report),
            nominals: &mut self.nominals,
        };
        record_lowered_ordinary(
            demand.body,
            (function, externals, helpers),
            requests,
            intrinsics,
            writer,
            &demand.owner,
            demand.inputs.as_ref(),
            None,
        )
    }

    /// Report again that publication can't hold a callable's product, which an earlier build kept beside its header.
    pub(super) fn refuse(&mut self, demand: &ProductDemand<'_>, function: &str) -> Result<(), String> {
        let Some(inputs) = &demand.inputs else {
            return Ok(());
        };
        self.pages.report(&demand.owner.module);
        report_evaluated_scalar_refusal(
            Some(&self.report),
            &demand.owner.identity,
            function,
            "an earlier build found that a plan-function record cannot hold this product",
            &inputs.key,
        )
    }
}

/// Describe how the unit reads a published record: at the callable's current nodes, in the unit's own declarations.
fn retained_frame(inputs: &ProductInputs<'_>, references: Vec<incan_mir_plan_native::EventReference>) -> RetainedFrame {
    RetainedFrame {
        placement: RecordPlacement::Nodes {
            positions: inputs.positions.to_vec(),
            file: inputs.span.file.to_string(),
            line: inputs.span.line,
        },
        references,
        declared: None,
    }
}
