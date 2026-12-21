//! Read and retain the same keyed ordinary products while the native driver owns executable demand.

use std::collections::{BTreeMap, BTreeSet};

use incan_mir_plan_native::{
    AdmittedFunction, AdmittedPlacement, EnumDeclaration, ExternalFunction, Function, FunctionSlot, UnitNominals,
};
use incan_semantics_core::body_ir::{Body, BodyIrModule};

use super::{
    FrameAddress, FrameProduct, FrameScope, OrdinaryDeclarationTables, OrdinaryRecipe, PreparedOrdinaryFrames,
};
use crate::function_frames::LoweredFrame;
use crate::instance_products::{encode_requests, restore_requests};
use crate::namespace_executable::NamespaceBodyDemand;
use crate::nominal_records::{product_nominal_table, sync_carriers};
use crate::plan_modules::{AdmittedProduct, PlanAdmissions, PlanModuleSelection, report_admitted};
use crate::plan_product_inputs::{
    ProductInputs, linked_crates, ordinary_product_inputs, positioned_frame, producer_generation,
};
use crate::program_context::ProgramContext;
use crate::program_entries::{ProductWriter, RecordOwner, record_lowered_ordinary};
use crate::scalar_store::{
    KeyedCapture, RetainedProduct, event_nodes, event_reference, report_retained_scalar, restore_keyed_product,
    retained_module_scalar,
};
use crate::type_parameters::Instance;
use crate::{LoweringError, SourceInputs};

#[path = "prepared_positioned_modules.rs"]
mod positioned;
use positioned::PositionedNativeProducts;

impl PreparedOrdinaryFrames {
    /// Certify compact positioned modules before they can supply executable or publication reads.
    pub fn select_plan_pages(
        &mut self,
        selection: PlanModuleSelection,
        tables: &OrdinaryDeclarationTables,
    ) -> Result<(), String> {
        let Some(mut products) = self.products.take() else {
            return Ok(());
        };
        let mut admissions = PlanAdmissions::with_selection(Some(selection));
        let positioned = PositionedNativeProducts::select(self, tables, &products, &mut admissions)?;
        products.positioned = positioned;
        products.admissions = admissions;
        self.products = Some(products);
        Ok(())
    }

    /// Finish publication evidence for the members native demand reused, then move the activation's admissions.
    pub fn take_plan_admissions(&mut self) -> Result<PlanAdmissions, String> {
        self.products
            .as_mut()
            .map_or_else(|| Ok(PlanAdmissions::default()), OrdinaryProducts::finish_admissions)
    }

    /// Find keyed definitions publication still needs after rustc reused their native results.
    pub fn pending_ordinary_products(&self) -> Result<Vec<usize>, String> {
        let Some(products) = &self.products else {
            return Ok(Vec::new());
        };
        let mut pending = Vec::new();
        for (position, slot) in self.pending.iter().enumerate() {
            let Some(OrdinaryRecipe::Checked(FrameAddress::Callable(body))) = &slot.declaration else {
                continue;
            };
            if products.positioned.contains(position) {
                continue;
            }
            let body = &self.context.bodies[*body];
            if self.checked_witnesses.contains_key(&body.direct_call_id)
                && positioned_frame(&self.program.recorded, body)?.is_some()
            {
                pending.push(position);
            }
        }
        Ok(pending)
    }

    /// Transfer one already admitted positioned product without opening the checked source body.
    pub fn claim_positioned(&mut self, position: usize) -> Result<Option<FunctionSlot>, String> {
        let Some(products) = &mut self.products else {
            return Ok(None);
        };
        let Some(product) = products.positioned.claim(position, &self.context, &products.linked)? else {
            return Ok(None);
        };
        self.pending[position].declaration.take();
        Ok(Some(product))
    }

    /// Reuse the published product of an ordinary callable, or lower the frame and publish its new product.
    pub(super) fn lower_owner(
        &mut self,
        position: usize,
        demand: NamespaceBodyDemand,
    ) -> Result<LoweredFrame, LoweringError> {
        let Some(mut products) = self.products.take() else {
            return self.lower_checked(position, demand);
        };
        let product = self.lower_keyed_owner(position, demand, &mut products);
        self.products = Some(products);
        product
    }

    /// Read a keyed product under the same inputs that publication records for this frame.
    fn lower_keyed_owner(
        &self,
        position: usize,
        demand: NamespaceBodyDemand,
        products: &mut OrdinaryProducts,
    ) -> Result<LoweredFrame, LoweringError> {
        let Some((body, inputs)) = self.keyed_owner(position, products)? else {
            return self.lower_checked(position, demand);
        };
        let owner = RecordOwner::of(&self.context, body, Some(&products.report), inputs.is_some())?;
        if let Some(inputs) = &inputs
            && let Some(product) = products.restore(self, position, &owner, inputs)?
        {
            return Ok(product);
        }
        let product = self.lower_checked(position, demand)?;
        let (function, externals, requests, helpers) = &product;
        let requests = encode_requests(requests, &self.context, &self.program);
        products.retain(
            self.scope(),
            body,
            &owner,
            (function, externals, helpers),
            requests,
            inputs.as_ref(),
        )?;
        Ok(product)
    }

    /// Record the product this build lowered at declaration, once its owner is claimed.
    pub(super) fn publish_staged(&mut self, position: usize, product: &FrameProduct) -> Result<(), String> {
        let Some(requests) = &product.requests else {
            return Ok(());
        };
        let Some(mut products) = self.products.take() else {
            return Ok(());
        };
        let helpers = self.pending[position]
            .helpers
            .iter()
            .map(|&helper| {
                let extent = self.pending[helper]
                    .product
                    .as_ref()
                    .ok_or("staged frame shares a function that no build staged")?;
                self.staged.read(extent).map(|product| product.function)
            })
            .collect::<Result<Vec<_>, _>>()?;
        if let Some((body, inputs)) = self.keyed_owner(position, &products)? {
            let owner = RecordOwner::of(&self.context, body, Some(&products.report), inputs.is_some())?;
            let product = (&product.function, product.externals.as_slice(), helpers.as_slice());
            products.retain(self.scope(), body, &owner, product, requests.clone(), inputs.as_ref())?;
        }
        self.products = Some(products);
        Ok(())
    }

    /// Select the body and key inputs of an ordinary callable whose positioned frame can have a keyed product.
    fn keyed_owner(
        &self,
        position: usize,
        products: &OrdinaryProducts,
    ) -> Result<Option<(&Body, Option<ProductInputs<'_>>)>, String> {
        let selected = &self.pending[position];
        let Some(OrdinaryRecipe::Checked(FrameAddress::Callable(body))) = &selected.declaration else {
            return Ok(None);
        };
        products.inputs(self.scope(), *body, selected.source)
    }
}

/// One native compilation's authenticated product generation and named declaration lookup.
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct OrdinaryProducts {
    directory: String,
    report: String,
    generation: String,
    pub(super) checked_links: BTreeSet<String>,
    linked: BTreeSet<String>,
    nominals: UnitNominals,
    positioned: PositionedNativeProducts,
    admissions: PlanAdmissions,
    #[serde(skip)]
    restored_modules: BTreeMap<String, BTreeMap<usize, (AdmittedFunction, AdmittedProduct)>>,
}

impl OrdinaryProducts {
    /// Lend the unit's named declarations and linked crates, which bind every product this unit reads or keeps.
    pub(super) fn authority(&self) -> (&UnitNominals, &BTreeSet<String>) {
        (&self.nominals, &self.linked)
    }

    /// Name the compiler generation whose lowering the unit's products come from.
    pub(super) fn generation(&self) -> &str {
        &self.generation
    }

    /// Describe the carriers that closed instances added to the unit since the last product was read or kept.
    pub(super) fn describe_carriers(&mut self, intrinsics: &[EnumDeclaration]) {
        sync_carriers(&mut self.nominals, intrinsics);
    }

    /// Lend the already admitted positioned pages without reopening any module or issuing publication notes.
    pub(super) fn selected_pages(&self) -> impl Iterator<Item = (&str, [u8; 32])> {
        self.positioned.selected_pages()
    }

    /// Route an existing product selection to the detached worker's admitted record and report directories.
    pub(super) fn rebind(&mut self, directory: &std::path::Path, report: &std::path::Path) -> Result<(), String> {
        self.directory = directory
            .to_str()
            .ok_or("native receipt product path is not UTF-8")?
            .to_owned();
        self.report = report
            .to_str()
            .ok_or("native receipt report path is not UTF-8")?
            .to_owned();
        self.positioned
            .rebind(&self.directory, &self.generation, &self.admissions)
    }

    /// Begin the keyed route only when a caller selected both the producer profile and its report.
    pub(super) fn select(
        program: &mut ProgramContext,
        context: &BodyIrModule,
        intrinsics: &[EnumDeclaration],
        inputs: &SourceInputs,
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
            positioned: PositionedNativeProducts::default(),
            admissions: PlanAdmissions::default(),
            restored_modules: BTreeMap::new(),
        })
    }

    /// Select the key inputs of one ordinary callable. Without a positioned frame it has no keyed product, and
    /// without a witness its product has no key.
    fn inputs<'a>(
        &self,
        scope: FrameScope<'a>,
        position: usize,
        source: usize,
    ) -> Result<Option<(&'a Body, Option<ProductInputs<'a>>)>, String> {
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
        Ok(Some((body, inputs)))
    }

    /// Read the published product that already declares this callable. Its reuse is reported when it is claimed.
    pub(super) fn published(
        &mut self,
        scope: FrameScope<'_>,
        position: usize,
        source: usize,
    ) -> Result<Option<LoweredFrame>, String> {
        let Some((_, Some(inputs))) = self.inputs(scope, position, source)? else {
            return Ok(None);
        };
        sync_carriers(&mut self.nominals, scope.intrinsics);
        Ok(self
            .read(scope, &inputs)
            .map(|((function, externals, _, helpers, _), _, requests)| (function, externals, requests, helpers)))
    }

    /// Reopen a keyed product whose declarations and requests all still resolve in this unit.
    fn read<'a>(
        &'a self,
        scope: FrameScope<'_>,
        inputs: &'a ProductInputs<'_>,
    ) -> Option<(RetainedProduct, KeyedCapture<'a>, Vec<Instance>)> {
        let (product, capture) = restore_keyed_product(
            &self.directory,
            &inputs.key,
            &self.nominals,
            &self.linked,
            Some(scope.context),
            Some(&inputs.span),
            &inputs.positions,
        )
        .ok()?;
        let requests = restore_requests(&product.4, scope.context, Some(scope.program))?;
        Some((product, capture, requests))
    }

    /// Reopen the ordinary product under its exact checked, positioned and declaration inputs.
    fn restore(
        &mut self,
        prepared: &PreparedOrdinaryFrames,
        position: usize,
        owner: &RecordOwner,
        inputs: &ProductInputs<'_>,
    ) -> Result<Option<LoweredFrame>, String> {
        sync_carriers(&mut self.nominals, &prepared.intrinsics);
        if let Some(product) = self.restore_module_member(prepared, position, owner, inputs)? {
            return Ok(Some(product));
        }
        let Some(((function, runtime, references, helpers, _), capture, instances)) =
            self.read(prepared.scope(), inputs)
        else {
            return Ok(None);
        };
        if prepared.unadmitted_instance(&instances).is_some() {
            return Ok(None);
        }
        report_retained_scalar(
            Some(&self.report),
            &owner.event(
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
        Ok(Some((function, runtime, instances, helpers)))
    }

    /// Demand one exact scalar from the selected page when whole-module reuse did not supply its executable slot.
    fn restore_module_member(
        &mut self,
        prepared: &PreparedOrdinaryFrames,
        position: usize,
        owner: &RecordOwner,
        inputs: &ProductInputs<'_>,
    ) -> Result<Option<LoweredFrame>, String> {
        let Some(page) = self.positioned.page(&owner.module) else {
            return Ok(None);
        };
        let name = prepared.pending[position].name.as_ref();
        let Ok(Some(selected)) = page.select_event(name, &owner.identity) else {
            return Ok(None);
        };
        let Some(restored) = retained_module_scalar(&selected, inputs, &self.nominals, &self.linked, &prepared.context)
        else {
            return Ok(None);
        };
        let event = restored.event;
        let (function, runtime, references, helpers, requests) = restored.product;
        let Some(instances) = restore_requests(&requests, &prepared.context, Some(&prepared.program)) else {
            return Ok(None);
        };
        if prepared.unadmitted_instance(&instances).is_some() {
            return Ok(None);
        }
        let references: Vec<_> = references.iter().map(event_reference).collect();
        let moved = event.identity != owner.identity || references != event.references || !restored.coordinates_match;
        let placement = moved.then(|| AdmittedPlacement {
            key: event.key.clone(),
            positions: event_nodes(&inputs.positions),
        });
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
        self.restored_modules
            .entry(event.module)
            .or_default()
            .insert(position, (admission, product));
        Ok(Some((function, runtime, instances, helpers)))
    }

    /// Publish source-ordered member admissions through the request's writable report exchange.
    fn finish_admissions(&mut self) -> Result<PlanAdmissions, String> {
        for (owner, members) in std::mem::take(&mut self.restored_modules) {
            let page = self
                .positioned
                .page(&owner)
                .ok_or("restored member lost its selected Plan page")?;
            let (functions, evidence) = members.into_values().unzip();
            report_admitted(
                &mut self.admissions,
                Some(&self.report),
                &owner,
                functions,
                evidence,
                page.events.len(),
                page.inspect_placement,
                Some(&self.report),
                page.positioned_content(),
            )?;
        }
        Ok(std::mem::take(&mut self.admissions))
    }

    /// Report a newly evaluated keyed function through the ordinary product publisher.
    fn retain(
        &mut self,
        scope: FrameScope<'_>,
        body: &Body,
        owner: &RecordOwner,
        product: (&Function, &[ExternalFunction], &[Function]),
        requests: Result<Vec<Vec<u8>>, String>,
        inputs: Option<&ProductInputs<'_>>,
    ) -> Result<(), String> {
        let writer = ProductWriter {
            directory: None,
            report: Some(&self.report),
            nominals: &mut self.nominals,
        };
        record_lowered_ordinary(body, product, requests, scope.intrinsics, writer, owner, inputs, None)
    }
}
