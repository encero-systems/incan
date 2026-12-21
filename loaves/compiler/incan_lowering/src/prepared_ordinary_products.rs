//! Read and retain the same keyed ordinary products while the native driver owns executable demand.

use std::collections::{BTreeMap, BTreeSet};

use incan_mir_plan_native::{AdmittedFunction, AdmittedPlacement, FunctionSlot, UnitNominals};
use incan_semantics_core::body_ir::Body;

use super::{FrameAddress, OrdinaryDeclarationTables, OrdinaryRecipe, PreparedOrdinaryFrames};
use crate::LoweringError;
use crate::function_frames::LoweredFrame;
use crate::instance_products::restore_requests;
use crate::namespace_executable::NamespaceBodyDemand;
use crate::nominal_records::{product_nominal_table, sync_carriers};
use crate::plan_modules::{AdmittedProduct, PlanAdmissions, PlanModuleSelection, report_admitted};
use crate::plan_product_inputs::{
    ProductInputs, linked_crates, ordinary_product_inputs, positioned_frame, producer_generation,
};
use crate::program_entries::{ProductWriter, RecordOwner, record_lowered_ordinary};
use crate::scalar_store::{event_nodes, event_reference, report_scalar, retained_module_scalar, retained_scalar};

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
            let Some(OrdinaryRecipe::Checked(address @ FrameAddress::Callable(_), Ok(_))) = slot.declaration.as_ref()
            else {
                continue;
            };
            if products.positioned.contains(position) {
                continue;
            }
            let frame = self.frame(*address, slot.source)?;
            if self.checked_witnesses.contains_key(&frame.body.direct_call_id)
                && positioned_frame(&self.program.recorded, frame.body)?.is_some()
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

    /// Reuse a positioned ordinary product before requesting its executable, or publish the new product once.
    pub(super) fn lower_keyed_owner(
        &mut self,
        position: usize,
        demand: NamespaceBodyDemand,
        products: &mut OrdinaryProducts,
    ) -> Result<LoweredFrame, LoweringError> {
        let pending = self.pending.get(position).ok_or("missing keyed ordinary owner")?;
        let Some(OrdinaryRecipe::Checked(address @ FrameAddress::Callable(_), Ok(_))) = pending.declaration.as_ref()
        else {
            return self.lower_owner(position, demand);
        };
        let address = *address;
        let source = pending.source;
        let frame = self.frame(address, source)?;
        // The shared lease keeps the admitted positions alive without copying them across the executable request.
        let recorded = std::sync::Arc::clone(&self.program.recorded);
        if positioned_frame(&recorded, frame.body)?.is_none() {
            return self.lower_owner(position, demand);
        }
        let (directory, report, generation) = products.request();
        let inputs = ordinary_product_inputs(
            &self.context,
            frame.body,
            "",
            frame.file,
            self.program.overflow_checks,
            Some(directory),
            &self.checked_witnesses,
            true,
            Some(generation),
            None,
            &recorded,
        )?;
        let owner = RecordOwner::of(&self.context, frame.body, Some(report), inputs.is_some())?;
        if let Some(inputs) = &inputs
            && let Some(product) = products.restore(self, position, &owner, inputs)?
        {
            self.pending[position].declaration.take();
            return Ok(product);
        }
        let product = self.lower_owner(position, demand)?;
        let frame = self.frame(address, source)?;
        products.retain(self, frame.body, &owner, &product, inputs.as_ref())?;
        Ok(product)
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
        prepared: &mut PreparedOrdinaryFrames,
        directory: Option<String>,
        report: Option<String>,
        mut linked: BTreeSet<String>,
    ) -> Option<Self> {
        let directory = directory?;
        let report = report?;
        let generation = producer_generation(Some(&directory))?;
        let nominals = product_nominal_table(&mut prepared.program, &prepared.intrinsics, Some(&directory));
        let checked_links = linked_crates(&prepared.context);
        linked.extend(checked_links.iter().cloned());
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

    /// Lend the immutable producer context used to project a per-body key.
    pub(super) fn request(&self) -> (&str, &str, &str) {
        (&self.directory, &self.report, &self.generation)
    }

    /// Reopen the ordinary product under its exact checked, positioned and declaration inputs.
    pub(super) fn restore(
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
        let Some((function, runtime, references, helpers, encoded)) = retained_scalar(
            &self.directory,
            &inputs.key,
            &self.nominals,
            &self.linked,
            Some(&prepared.context),
            Some(&inputs.span),
            &inputs.positions,
        ) else {
            return Ok(None);
        };
        let Some(instances) = restore_requests(&encoded, &prepared.context, Some(&prepared.program)) else {
            return Ok(None);
        };
        if prepared.unadmitted_instance(&instances).is_some() {
            return Ok(None);
        }
        report_scalar(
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
    pub(super) fn retain(
        &mut self,
        prepared: &PreparedOrdinaryFrames,
        body: &Body,
        owner: &RecordOwner,
        product: &LoweredFrame,
        inputs: Option<&ProductInputs<'_>>,
    ) -> Result<(), String> {
        let writer = ProductWriter {
            directory: None,
            report: Some(&self.report),
            nominals: &mut self.nominals,
        };
        record_lowered_ordinary(
            body,
            product,
            &prepared.intrinsics,
            writer,
            owner,
            inputs,
            (&prepared.context, &prepared.program),
            None,
        )
    }
}
