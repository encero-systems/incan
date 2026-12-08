//! Reuse an ordinary module's verified contribution to the joined Plan.

use std::sync::Arc;

use incan_mir_plan_native::{
    AdmittedFunction, AdmittedModule, EnumDeclaration, EventReference, ExternalFunction, Function, FunctionSlot,
    PLAN_MODULE_REUSE_REPORT, PlanModuleReuse, PlanModuleReuseMember, PositionChange, UnitNominals, WirePositions,
    describe_nominals, open_lowering_event, open_plan_function_record, place_mapped_product_record,
};
use incan_semantics_core::IncanType;
use incan_semantics_core::body_ir::BodyIrModule;
use incan_semantics_core::semantic_digest::semantic_digest;

use crate::checked_values::line_starts;
use crate::frame_instances::{ExternalIndex, FunctionNames, merge_indexed, named_functions};
use crate::instance_products::restore_requests;
use crate::lowering::Inventories;
use crate::nominal_records::sync_carriers;
use crate::plan_modules::{
    AdmittedProduct, ModulePage, PlanAdmissions, SettledMembers, admitted_page, report_admitted, settle_members,
};
use crate::program_context::ProgramContext;
use crate::resident_products::FinalizedSlots;
use crate::scalar_store::{AdmittedPlanFunction, admitted_function, event_positions, event_references};
use crate::trace_channel::frame_product;
use crate::type_parameters::merge_instance_requests;

use super::{
    EmittedFrames, FrameSource, KeyedProducts, ModuleAdmission, lower_ordinary_module_frames, ordinary_body,
    positioned_slots, selected_positioned_page,
};

/// Layout and linking inputs fixed while ordinary modules contribute to this Plan.
pub(crate) struct ModuleContext {
    fixed: String,
    carrier_count: usize,
    carriers: String,
}

impl ModuleContext {
    /// Name the joined native layouts, named positions and linkage domain once for their consumers.
    pub(crate) fn new(
        inventory: &Inventories,
        context: &BodyIrModule,
        keyed: &KeyedProducts<'_>,
        arithmetic: bool,
    ) -> Option<Self> {
        let UnitNominals {
            models,
            enums,
            statics,
            model_names,
            enum_names,
            ..
        } = &keyed.nominals;
        let named = [models, enums, statics].map(|table| {
            table
                .iter()
                .map(|nominal| (nominal.kind.value(), &nominal.identity, &nominal.digest))
                .collect::<Vec<_>>()
        });
        let fixed = semantic_digest(&(
            &inventory.models,
            &inventory.enums,
            named,
            model_names,
            enum_names,
            &keyed.linked,
            &context.runtime_binding_scopes,
            &context.program_entrypoints,
            &keyed.generation,
            arithmetic,
        ))
        .ok()?;
        Some(Self {
            fixed,
            carrier_count: usize::MAX,
            carriers: String::new(),
        })
    }

    /// Check the current intrinsic layout prefix. Ordinary lowering only appends to this inventory.
    pub(crate) fn witness(&mut self, carriers: &[EnumDeclaration]) -> Option<(&str, &str)> {
        if self.carrier_count != carriers.len() {
            self.carriers = semantic_digest(&carriers).ok()?;
            self.carrier_count = carriers.len();
        }
        Some((&self.fixed, &self.carriers))
    }
}

/// The positioned source, namespaces and layout against which an ordinary module was admitted.
pub(crate) struct ModuleInput {
    context: String,
    pub positions: Vec<usize>,
}

impl ModuleInput {
    /// Bind the whole module to its exact selected page, positioned companion and current ordinary frame census.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn resolve(
        owner: &str,
        file: &str,
        positions: &[usize],
        context: &BodyIrModule,
        program: &ProgramContext,
        emitted: &EmittedFrames,
        keyed: &KeyedProducts<'_>,
        layout: (&str, &str),
    ) -> Option<Self> {
        let revision = program.recorded.positioned_revision(owner)?;
        let mut ordinary = Vec::new();
        let mut checked = Vec::new();
        for &position in positions {
            let body = &context.bodies[position];
            if !ordinary_body(context, body, emitted, "program") {
                continue;
            }
            // Only a source frame can borrow its exact checked meaning from the positioned companion.
            if !crate::plan_product_inputs::recorded_source_frame(body) {
                return None;
            }
            let identity = body.canonical.as_ref()?;
            let witness = keyed.admitted.get(&body.direct_call_id)?;
            checked.push((identity, body.direct_call_id.path(), witness));
            ordinary.push(position);
        }
        if ordinary.is_empty() {
            return None;
        }
        let context = semantic_digest(&(owner, file, revision, layout, checked)).ok()?;
        Some(Self {
            context,
            positions: ordinary,
        })
    }
}

/// A complete module's previously checked slots and contribution to the ordinary unit inventories.
pub(crate) struct PositionedModule {
    key: String,
    functions: Vec<FunctionSlot>,
    externals: Vec<ExternalFunction>,
    requests: Vec<Vec<u8>>,
    members: Arc<SettledMembers>,
}

/// A module's independent runtime and instance contributions, in first demand order.
#[derive(Default)]
pub(super) struct ModuleEffects {
    externals: Vec<ExternalFunction>,
    signatures: ExternalIndex,
    requests: Vec<Vec<u8>>,
    members: Vec<PlanModuleReuseMember>,
    helpers: usize,
}

impl ModuleEffects {
    /// Remember the first external with each exact signature independently of preceding modules.
    pub(super) fn note_runtime(&mut self, runtime: &[ExternalFunction], helpers: usize) -> Result<(), String> {
        self.helpers += helpers;
        merge_indexed(&mut self.externals, &mut self.signatures, runtime.to_vec())
    }

    /// Keep a generic request once at the position of its earliest ordinary caller.
    pub(super) fn note_requests(&mut self, requests: &[Vec<u8>]) {
        for request in requests {
            if !self.requests.contains(request) {
                self.requests.push(request.clone());
            }
        }
    }

    /// Keep a producer's complete ordinary function, including helper and nominal names.
    pub(super) fn note_member(&mut self, function: &Function, frames: &[Function], references: &[EventReference]) {
        self.members.push(PlanModuleReuseMember {
            function: function.name.clone(),
            line: function.span.line,
            helpers: frames.iter().map(|frame| frame.name.clone()).collect(),
            references: references.iter().map(Into::into).collect(),
        });
    }

    /// Generated entry and constructor frames have their own producers and keep their current route.
    fn covers(&self, functions: &[FunctionSlot], ordinary: usize) -> bool {
        self.members.len() == ordinary && functions.len() == ordinary + self.helpers
    }

    /// Write reuse facts only for a complete module with a single selected layout and placement context.
    fn publish(self, report: &str, owner: &str, input: &ModuleInput) -> Result<(), String> {
        let record = PlanModuleReuse {
            context: input.context.clone(),
            members: self.members,
            externals: self.externals,
            requests: self.requests,
        };
        let file = format!("{}{PLAN_MODULE_REUSE_REPORT}", hex::encode(owner));
        crate::file_access::write_file(std::path::Path::new(report).join(file), record.encode()?)
            .map_err(|error| error.to_string())
    }
}

impl PositionedModule {
    /// Retain the settled module's slots and publication evidence without copying its executable functions.
    pub(crate) fn retain(
        input: ModuleInput,
        functions: &[FunctionSlot],
        effects: ModuleEffects,
        members: Arc<SettledMembers>,
    ) -> Self {
        Self {
            key: input.context,
            functions: functions.to_vec(),
            externals: effects.externals,
            requests: effects.requests,
            members,
        }
    }

    /// Materialize only native functions from a module whose exact selected page and checked context already agree.
    fn reopen(
        input: &ModuleInput,
        page: &ModulePage,
        owner: &str,
        file: &str,
        context: &BodyIrModule,
        keyed: &KeyedProducts<'_>,
    ) -> Result<Option<Self>, String> {
        let Some(reuse) = &page.reuse else {
            return Ok(None);
        };
        if reuse.context != input.context
            || reuse.members.len() != input.positions.len()
            || reuse.members.len() != page.events.len()
        {
            return Ok(None);
        }
        if !page.current_positioned_bytes() {
            return Err(format!(
                "positioned Plan page for {owner} differs from its selected content"
            ));
        }
        let mut functions = Vec::with_capacity(reuse.members.len());
        let mut admitted = Vec::with_capacity(reuse.members.len());
        let mut products = Vec::with_capacity(reuse.members.len());
        for (&position, member) in input.positions.iter().zip(&reuse.members) {
            let body = &context.bodies[position];
            if crate::async_::evaluator_name(context, body) != member.function {
                return Err("positioned Plan reuse changes the ordered function set".into());
            }
            if !reopen_member(
                member,
                page,
                owner,
                file,
                context,
                keyed,
                &mut functions,
                &mut admitted,
                &mut products,
            )? {
                return Ok(None);
            }
        }
        Ok(Some(Self {
            key: input.context.clone(),
            functions,
            externals: reuse.externals.clone(),
            requests: reuse.requests.clone(),
            members: Arc::new(SettledMembers {
                note: AdmittedModule {
                    module: owner.to_owned(),
                    complete: true,
                    functions: admitted,
                    inspected: false,
                },
                products,
            }),
        }))
    }

    /// Replay the same ordered slots and externals after checking the whole-module key and the current page backing.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn splice(
        &self,
        input: &ModuleInput,
        page: &ModulePage,
        context: &BodyIrModule,
        program: &ProgramContext,
        emitted: &mut EmittedFrames,
        inventory: &mut Inventories,
        names: &mut FunctionNames,
        signatures: &mut ExternalIndex,
        admissions: &mut PlanAdmissions,
        (directory, report): (&str, &str),
    ) -> Result<bool, String> {
        if input.context != self.key
            || input.positions.len() != self.members.note.functions.len()
            || input.positions.len() != page.events.len()
        {
            return Ok(false);
        }
        if self
            .functions
            .iter()
            .any(|slot| !named_functions(names, &inventory.functions, &slot.name).is_empty())
        {
            return Ok(false);
        }
        let Some(requests) = restore_requests(&self.requests, context, Some(program)) else {
            return Ok(false);
        };
        let content = page.positioned_content();
        if !page.current_positioned_bytes() {
            return Err(format!(
                "positioned Plan page for {} differs from its selected content",
                self.members.note.module
            ));
        }
        settle_members(admissions, report, directory, &self.members, content)?;
        merge_indexed(&mut inventory.externals, signatures, self.externals.clone())?;
        merge_instance_requests(&mut inventory.instances, &requests);
        inventory.functions.extend(self.functions.iter().cloned());
        for &position in &input.positions {
            emitted.record(&context.bodies[position], position);
        }
        Ok(true)
    }
}

/// Place executable member bytes from the verified page, borrowing the module's proved binding positions.
#[allow(clippy::too_many_arguments)]
fn reopen_member(
    member: &PlanModuleReuseMember,
    page: &ModulePage,
    owner: &str,
    file: &str,
    context: &BodyIrModule,
    keyed: &KeyedProducts<'_>,
    functions: &mut Vec<FunctionSlot>,
    admitted: &mut Vec<AdmittedFunction>,
    products: &mut Vec<AdmittedProduct>,
) -> Result<bool, String> {
    let selected = page
        .event(&member.function)
        .ok_or("positioned module reuse names another function")?;
    let view = page
        .event_view(&member.function)
        .ok_or("positioned module reuse has no function backing")?;
    let (event, stored) = open_lowering_event(&view)?;
    if event.module != owner
        || event.identity != selected.symbol
        || event.key != selected.key
        || event.function != member.function
    {
        return Err("positioned Plan module reuse disagrees with its event".into());
    }
    let (product, function) = open_plan_function_record(&stored)?;
    let positions = WirePositions::new(PositionChange::PlaceAt(
        event_positions(&event),
        String::new(),
        0,
        file.to_owned(),
        member.line,
    ));
    let placed = place_mapped_product_record(&function, &positions)?;
    let resolved = event_references(&event)?;
    if !describe_nominals(&resolved, &keyed.nominals).is_ok_and(|current| current == placed.nominals()) {
        return Ok(false);
    }
    let Some(restored) = admitted_function(&AdmittedPlanFunction::Bound(placed), &resolved, &keyed.linked, context)
    else {
        return Ok(false);
    };
    if restored.slot.name != member.function
        || restored
            .frames
            .iter()
            .map(|frame| &frame.name)
            .ne(member.helpers.iter())
    {
        return Err("positioned Plan module differs from its recorded function or helpers".into());
    }
    admitted.push(AdmittedFunction {
        function: member.function.clone(),
        identity: event.identity,
        references: event.references,
        placement: None,
    });
    products.push(AdmittedProduct {
        key: event.key,
        digest: product.digest,
        helpers: member.helpers.clone(),
    });
    functions.push(restored.slot);
    functions.extend(restored.frames.into_iter().map(FunctionSlot::from));
    Ok(true)
}

/// A contiguous source module's ordinary contribution to one Plan.
pub(super) struct OrdinaryModule<'a> {
    pub(super) owner: &'a str,
    pub(super) source: &'a str,
    pub(super) file: &'a str,
    pub(super) positions: &'a [usize],
    pub(super) kind: &'a str,
    pub(super) is_entry: bool,
}

/// How ordinary lowering obtained one module's Plan contribution.
pub(super) enum ModuleReuse {
    Members,
    Recorded,
    Resident,
}

impl OrdinaryModule<'_> {
    /// Admit a matching positioned module before opening its placement facts, or settle its individual products.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn settle(
        &self,
        context: &BodyIrModule,
        program: &ProgramContext,
        tests: &[String],
        intrinsics: &mut Vec<EnumDeclaration>,
        inventories: &mut Inventories,
        emitted: &mut EmittedFrames,
        unions: &[IncanType],
        trace: bool,
        layout: Option<&mut ModuleContext>,
        keyed: &mut KeyedProducts<'_>,
        names: &mut FunctionNames,
        signatures: &mut ExternalIndex,
        admissions: &mut PlanAdmissions,
    ) -> Result<ModuleReuse, crate::LoweringError> {
        let page = admitted_page(keyed.directory, self.owner, keyed.generation.as_deref());
        let positioned = self.kind == "program" && selected_positioned_page(admissions, self.owner, &page);
        let input = layout.filter(|_| self.kind == "program").and_then(|layout| {
            ModuleInput::resolve(
                self.owner,
                self.file,
                self.positions,
                context,
                program,
                emitted,
                keyed,
                layout.witness(intrinsics)?,
            )
        });
        if positioned {
            sync_carriers(&mut keyed.nominals, intrinsics);
        }
        if positioned
            && let Some(input) = input.as_ref()
            && let Some(reuse) = self
                .try_reuse(
                    input,
                    &page,
                    context,
                    program,
                    emitted,
                    inventories,
                    names,
                    signatures,
                    admissions,
                    keyed,
                )
                .map_err(crate::LoweringError::Admission)?
        {
            return Ok(reuse);
        }
        let lines = self.placement_lines(&page);
        let frame = FrameSource {
            source: self.source,
            file: self.file,
            witnesses: if page.events.is_empty() {
                &[]
            } else {
                program.recorded.plan_frames(self.owner)?
            },
        };
        let retained = if positioned {
            positioned_slots(&page, self.positions, context, program, emitted, &frame, keyed)
        } else {
            None
        };
        let mut admission = ModuleAdmission {
            page: &page,
            placement_lines: &lines,
            restored: Vec::new(),
            products: Vec::new(),
            seeding: positioned && retained.is_none(),
            retained,
            finalized: FinalizedSlots::new(),
            module_effects: input.is_some().then(ModuleEffects::default),
        };
        let (start, carriers) = (inventories.functions.len(), intrinsics.len());
        let ordinary = lower_ordinary_module_frames(
            context,
            program,
            self.positions,
            &frame,
            self.owner,
            self.kind,
            self.is_entry,
            tests,
            intrinsics,
            inventories,
            emitted,
            unions,
            trace,
            keyed,
            &mut admission,
            names,
            signatures,
        )?;
        self.finish(
            admission,
            input,
            &inventories.functions[start..],
            ordinary,
            positioned,
            carriers == intrinsics.len(),
            keyed,
            admissions,
        )?;
        Ok(ModuleReuse::Members)
    }

    /// Publish this activation's admission and keep its settled effects only when they cover the whole module.
    #[allow(clippy::too_many_arguments)]
    fn finish(
        &self,
        mut admission: ModuleAdmission<'_>,
        input: Option<ModuleInput>,
        functions: &[FunctionSlot],
        ordinary: usize,
        positioned: bool,
        same_carriers: bool,
        keyed: &KeyedProducts<'_>,
        admissions: &mut PlanAdmissions,
    ) -> Result<(), crate::LoweringError> {
        let page = admission.page;
        let content = admission.authenticated_positioned_content(self.owner, ordinary, positioned)?;
        let members = report_admitted(
            admissions,
            keyed.report,
            self.owner,
            admission.restored,
            admission.products,
            ordinary,
            page.inspect_placement,
            keyed.directory,
            content,
        )?;
        if !positioned
            && same_carriers
            && let (Some(input), Some(effects), Some(report)) = (&input, admission.module_effects.take(), keyed.report)
            && effects.covers(functions, ordinary)
        {
            effects.publish(report, self.owner, input)?;
        }
        let module = match (input, content, members, admission.module_effects) {
            (Some(input), Some(_), Some(members), Some(effects))
                if same_carriers && effects.covers(functions, ordinary) =>
            {
                Some(PositionedModule::retain(input, functions, effects, members))
            }
            _ => None,
        };
        let complete = ordinary != 0 && ordinary == admission.finalized.len() && ordinary == page.events.len();
        page.keep_finalized(complete.then_some(admission.finalized), module);
        Ok(())
    }

    /// Lend the settled module, reopening its verified durable contribution on the first request of a worker.
    #[allow(clippy::too_many_arguments)]
    fn try_reuse(
        &self,
        input: &ModuleInput,
        page: &ModulePage,
        context: &BodyIrModule,
        program: &ProgramContext,
        emitted: &mut EmittedFrames,
        inventories: &mut Inventories,
        names: &mut FunctionNames,
        signatures: &mut ExternalIndex,
        admissions: &mut PlanAdmissions,
        keyed: &KeyedProducts<'_>,
    ) -> Result<Option<ModuleReuse>, String> {
        let (Some(directory), Some(report)) = (keyed.directory, keyed.report) else {
            return Ok(None);
        };
        let cached = page.positioned_module().filter(|module| module.key == input.context);
        let reopened = if cached.is_none() {
            PositionedModule::reopen(input, page, self.owner, self.file, context, keyed)?
        } else {
            None
        };
        let Some(module) = cached.as_deref().or(reopened.as_ref()) else {
            return Ok(None);
        };
        if module.splice(
            input,
            page,
            context,
            program,
            emitted,
            inventories,
            names,
            signatures,
            admissions,
            (directory, report),
        )? {
            frame_product("direct", "module", self.owner);
            if let Some(reopened) = reopened {
                page.keep_finalized(None, Some(reopened));
                return Ok(Some(ModuleReuse::Recorded));
            }
            return Ok(Some(ModuleReuse::Resident));
        }
        Ok(None)
    }

    /// Only repositioned products need to translate source coordinates through a line index.
    fn placement_lines(&self, page: &ModulePage) -> Vec<i64> {
        if !page.events.is_empty() && page.inspect_placement {
            line_starts(self.source)
        } else {
            Vec::new()
        }
    }
}
