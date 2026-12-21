//! Reuse an ordinary module's verified contribution to the joined Plan.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

use incan_mir_plan_native::{
    AdmittedFunction, AdmittedModule, EnumDeclaration, EventReference, ExternalFunction, Function, FunctionSlot,
    ModelDeclaration, PLAN_MODULE_REUSE_REPORT, PlacedRecord, PlanModuleReuse, PlanModuleReuseMember, PositionChange,
    RestoredSlot, UnitNominals, WirePositions, open_positioned_event, place_mapped_product_record,
};
use incan_semantics_core::body_ir::BodyIrModule;
use incan_semantics_core::semantic_digest::semantic_digest;
use incan_semantics_core::{CompilerNodeId, IncanType};

use crate::checked_values::SourcePositions;
use crate::frame_instances::{ExternalIndex, FunctionNames, merge_indexed, named_functions};
use crate::instance_products::restore_requests;
use crate::lowering::Inventories;
use crate::nominal_records::{PositionedPlanFrames, sync_carriers};
use crate::plan_modules::{
    AdmittedProduct, ModulePage, PlanAdmissions, SettledMembers, admitted_page, report_admitted, settle_members,
};
use crate::plan_product_inputs::{recorded_frame, recorded_meaning, recorded_source_frame};
use crate::program_context::ProgramContext;
use crate::resident_products::FinalizedSlots;
use crate::scalar_store::{AdmittedPlanFunction, admitted_function, nominal_references};
use crate::trace_channel::frame_product;
use crate::type_parameters::merge_instance_requests;

use super::{
    EmittedFrames, FrameSource, KeyedProducts, ModuleAdmission, lower_ordinary_module_frames, ordinary_body,
    positioned_slots, selected_positioned_page,
};

/// Layout and linking inputs fixed while ordinary modules contribute to this Plan.
pub(crate) struct ModuleContext {
    fixed: String,
    carrier_prefixes: Vec<String>,
}

impl ModuleContext {
    /// Name the joined layouts and checked bindings without readdressing pages that the exact externs still admit.
    pub(crate) fn new(
        inventory: &Inventories,
        context: &BodyIrModule,
        keyed: &KeyedProducts<'_>,
        checked_links: &BTreeSet<String>,
        arithmetic: bool,
    ) -> Option<Self> {
        Self::from_declarations(
            &inventory.models,
            &inventory.enums,
            context,
            &keyed.nominals,
            checked_links,
            keyed.generation.as_deref(),
            arithmetic,
        )
    }

    /// Name the same declaration layout when the native driver owns the executable products independently.
    pub(crate) fn from_declarations(
        declared_models: &[ModelDeclaration],
        declared_enums: &[EnumDeclaration],
        context: &BodyIrModule,
        nominal_inputs: &UnitNominals,
        checked_links: &BTreeSet<String>,
        generation: Option<&str>,
        arithmetic: bool,
    ) -> Option<Self> {
        let UnitNominals {
            models,
            enums,
            statics,
            model_names,
            enum_names,
            ..
        } = nominal_inputs;
        let named = [models, enums, statics].map(|table| {
            table
                .iter()
                .map(|nominal| (nominal.kind.value(), &nominal.identity, &nominal.digest))
                .collect::<Vec<_>>()
        });
        let fixed = semantic_digest(&(
            declared_models,
            declared_enums,
            named,
            model_names,
            enum_names,
            checked_links,
            &context.runtime_binding_scopes,
            &context.program_entrypoints,
            generation,
            arithmetic,
        ))
        .ok()?;
        let empty: [EnumDeclaration; 0] = [];
        Some(Self {
            fixed,
            carrier_prefixes: vec![semantic_digest(&empty).ok()?],
        })
    }

    /// Name the current carrier prefix by folding in only the newly admitted layouts, in slot order.
    ///
    /// A failed attempt can withdraw a suffix. The remaining prefix retains the same positions and witness.
    pub(crate) fn witness(&mut self, carriers: &[EnumDeclaration]) -> Option<(&str, &str)> {
        self.carrier_prefixes.truncate(carriers.len() + 1);
        let described = self.carrier_prefixes.len() - 1;
        for carrier in &carriers[described..] {
            let previous = self.carrier_prefixes.last()?;
            let digest = semantic_digest(&(previous, carrier)).ok()?;
            self.carrier_prefixes.push(digest);
        }
        Some((&self.fixed, self.carrier_prefixes.last()?))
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
        witnesses: &BTreeMap<CompilerNodeId, String>,
        layout: (&str, &str),
    ) -> Result<Self, &'static str> {
        let mut ordinary = Vec::new();
        let mut checked = Vec::new();
        let mut specialized = Vec::new();
        for &position in positions {
            let body = &context.bodies[position];
            if !ordinary_body(context, body, emitted, "program") {
                continue;
            }
            let identity = body
                .canonical
                .as_ref()
                .ok_or("ordinary frame has no checked identity")?;
            let witness = witnesses
                .get(&body.direct_call_id)
                .ok_or("ordinary frame has no checker read witness")?;
            // A specialized frame also depends on the receiver and substitutions applied to its source meaning.
            if !recorded_source_frame(body) {
                let source = recorded_frame(&program.recorded, body)
                    .map_err(|_| "ordinary member's positioned companion is invalid")?
                    .ok_or("ordinary member has no positioned source frame")?;
                let meaning =
                    recorded_meaning(source, body).map_err(|_| "ordinary member's checked bindings cannot be named")?;
                specialized.push((ordinary.len(), meaning));
            }
            checked.push((identity, body.direct_call_id.path(), witness));
            ordinary.push(position);
        }
        if ordinary.is_empty() {
            return Err("module has no ordinary frames");
        }
        let revision = program
            .recorded
            .positioned_revision(owner)
            .ok_or("module has no selected positioned namespace revision")?;
        let inputs = (owner, file, revision, layout, checked);
        let context = if specialized.is_empty() {
            semantic_digest(&inputs)
        } else {
            semantic_digest(&(inputs, specialized))
        }
        .map_err(|_| "positioned module context cannot be named")?;
        Ok(Self {
            context,
            positions: ordinary,
        })
    }
}

/// Lend the complete contribution once its content, checked context and ordinary owner count match.
pub(crate) fn matching_positioned_reuse<'a>(
    input: &ModuleInput,
    page: &'a ModulePage,
    owner: &str,
) -> Result<Option<&'a PlanModuleReuse>, String> {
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
    Ok(Some(reuse))
}

/// A complete module's previously checked slots and contribution to the ordinary unit inventories.
pub(crate) struct PositionedModule {
    key: String,
    /// Resident slots may skip decoding only when the exact link domain still agrees with their admission.
    linked: Arc<BTreeSet<String>>,
    functions: Vec<FunctionSlot>,
    externals: Vec<ExternalFunction>,
    requests: Vec<Vec<u8>>,
    carriers: Vec<EnumDeclaration>,
    members: Arc<SettledMembers>,
}

/// A module's independent runtime and instance contributions, in first demand order.
#[derive(Default)]
pub(crate) struct ModuleEffects {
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
    fn publish(
        self,
        report: &str,
        owner: &str,
        input: &ModuleInput,
        carriers: &[EnumDeclaration],
    ) -> Result<(), String> {
        let record = PlanModuleReuse {
            context: input.context.clone(),
            members: self.members,
            externals: self.externals,
            requests: self.requests,
            carriers: carriers.to_vec(),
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
        carriers: &[EnumDeclaration],
        members: Arc<SettledMembers>,
        linked: Arc<BTreeSet<String>>,
    ) -> Self {
        Self {
            key: input.context,
            linked,
            functions: functions.to_vec(),
            externals: effects.externals,
            requests: effects.requests,
            carriers: carriers.to_vec(),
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
        let Some(reuse) = matching_positioned_reuse(input, page, owner)? else {
            return Ok(None);
        };
        let mut functions = Vec::with_capacity(reuse.members.len());
        let mut admitted = Vec::with_capacity(reuse.members.len());
        let mut products = Vec::with_capacity(reuse.members.len());
        for (&position, member) in input.positions.iter().zip(&reuse.members) {
            if crate::async_::evaluator_name(context, &context.bodies[position]) != member.function {
                return Err("positioned Plan reuse changes the ordered function set".into());
            }
            let (restored, note, product) =
                restore_positioned_member(member, page, owner, file, context, &keyed.linked)?;
            functions.push(restored.slot);
            functions.extend(restored.frames.into_iter().map(FunctionSlot::from));
            admitted.push(note);
            products.push(product);
        }
        Ok(Some(Self {
            key: input.context.clone(),
            linked: Arc::clone(&keyed.linked),
            functions,
            externals: reuse.externals.clone(),
            requests: reuse.requests.clone(),
            carriers: reuse.carriers.clone(),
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
        intrinsics: &mut Vec<EnumDeclaration>,
        names: &mut FunctionNames,
        admissions: &mut PlanAdmissions,
        (directory, report): (&str, &str),
    ) -> Result<bool, String> {
        if input.context != self.key
            || input.positions.len() != self.members.note.functions.len()
            || input.positions.len() != page.events.len()
        {
            return Ok(false);
        }
        let Some(shared) = self.shared_helpers(names, &inventory.functions) else {
            return Ok(false);
        };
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
        inventory.merge_externals(self.externals.clone())?;
        merge_instance_requests(&mut inventory.instances, requests);
        // The context digest binds the carrier prefix. Every member position after it names this sealed suffix.
        intrinsics.extend(self.carriers.iter().cloned());
        let mut shared = shared.into_iter().peekable();
        inventory.functions.extend(
            self.functions
                .iter()
                .enumerate()
                .filter(|(index, _)| shared.next_if_eq(index).is_none())
                .map(|(_, function)| function.clone()),
        );
        for &position in &input.positions {
            emitted.record(&context.bodies[position], position);
        }
        Ok(true)
    }

    /// Reuse synthesized slots already supplied by an earlier module when their complete native functions agree.
    /// An ordinary declaration that collides still needs the ordinary path's source-specific diagnostic.
    fn shared_helpers(&self, names: &mut FunctionNames, functions: &[FunctionSlot]) -> Option<Vec<usize>> {
        let mut ordinary = self.members.note.functions.iter().peekable();
        let mut shared = Vec::new();
        for (index, function) in self.functions.iter().enumerate() {
            let ordinary = ordinary.next_if(|member| member.function == function.name).is_some();
            let positions = named_functions(names, functions, &function.name);
            if positions.is_empty() {
                continue;
            }
            if ordinary || positions.iter().any(|&position| &functions[position] != function) {
                return None;
            }
            shared.push(index);
        }
        Some(shared)
    }
}

/// Place executable member bytes from the verified page, borrowing the module's proved binding positions.
pub(crate) fn restore_positioned_member(
    member: &PlanModuleReuseMember,
    page: &ModulePage,
    owner: &str,
    file: &str,
    context: &BodyIrModule,
    linked: &BTreeSet<String>,
) -> Result<(RestoredSlot, AdmittedFunction, AdmittedProduct), String> {
    let (placed, references, digest) = placed_member(member, page, owner, file)?;
    let resolved = nominal_references(&references)?;
    let restored =
        admitted_function(&AdmittedPlanFunction::Bound(placed), &resolved, linked, context).map_err(|reason| {
            format!(
                "positioned Plan module {owner} function {} cannot restore: {reason}",
                member.function
            )
        })?;
    if restored.slot.name != member.function
        || restored
            .frames
            .iter()
            .map(|frame| &frame.name)
            .ne(member.helpers.iter())
    {
        return Err("positioned Plan module differs from its recorded function or helpers".into());
    }
    let selected = page
        .event(&member.function)
        .ok_or("positioned module reuse names another function")?;
    let admitted = AdmittedFunction {
        function: member.function.clone(),
        identity: selected.symbol.clone(),
        references,
        placement: None,
    };
    let product = AdmittedProduct {
        key: selected.key.clone(),
        digest,
        helpers: member.helpers.clone(),
    };
    Ok((restored, admitted, product))
}

/// Read a member that names no declaration, helper or runtime call of its unit, so its module's page alone restores it.
pub(crate) fn restore_whole_member(
    member: &PlanModuleReuseMember,
    page: &ModulePage,
    owner: &str,
    file: &str,
) -> Result<FunctionSlot, String> {
    let (placed, _, _) = placed_member(member, page, owner, file)?;
    let restored = placed.restore_slot(&[], &BTreeSet::new(), None).map_err(|reason| {
        format!(
            "positioned Plan module {owner} function {} cannot restore: {reason}",
            member.function
        )
    })?;
    if restored.slot.name != member.function
        || !restored.slot.keeps_placement()
        || !restored.frames.is_empty()
        || !restored.runtime.is_empty()
    {
        return Err("positioned module member changes its admitted native declaration inventory".into());
    }
    Ok(restored.slot)
}

/// Open one member's record in its verified page and place it in the module's current file, with the declarations it
/// names and its product's digest.
fn placed_member(
    member: &PlanModuleReuseMember,
    page: &ModulePage,
    owner: &str,
    file: &str,
) -> Result<(PlacedRecord, Vec<EventReference>, String), String> {
    let selected = page
        .event(&member.function)
        .ok_or("positioned module reuse names another function")?;
    let view = page
        .event_view(&member.function)
        .ok_or("positioned module reuse has no function backing")?;
    let references: Vec<_> = member.references.iter().map(EventReference::from).collect();
    let event = open_positioned_event(
        &view,
        owner,
        &member.function,
        &selected.symbol,
        &selected.key,
        &references,
    )?;
    let positions = WirePositions::new(PositionChange::PlaceAt(
        event.positions.into(),
        String::new(),
        0,
        file.to_owned(),
        member.line,
    ));
    let placed = place_mapped_product_record(&event.function, &positions)?;
    Ok((placed, references, event.digest))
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
    Members(&'static str),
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
        tests: &HashSet<&str>,
        intrinsics: &mut Vec<EnumDeclaration>,
        inventories: &mut Inventories,
        emitted: &mut EmittedFrames,
        unions: &[IncanType],
        layout: Option<&mut ModuleContext>,
        keyed: &mut KeyedProducts<'_>,
        names: &mut FunctionNames,
        admissions: &mut PlanAdmissions,
    ) -> Result<ModuleReuse, crate::LoweringError> {
        let page = admitted_page(keyed.staged.as_ref(), self.owner, keyed.generation.as_deref());
        let positioned = self.kind == "program" && selected_positioned_page(admissions, self.owner, &page);
        let input = layout
            .filter(|_| self.kind == "program")
            .ok_or("no program layout witness")
            .and_then(|layout| {
                ModuleInput::resolve(
                    self.owner,
                    self.file,
                    self.positions,
                    context,
                    program,
                    emitted,
                    keyed.admitted,
                    layout
                        .witness(intrinsics)
                        .ok_or("carrier layout witness cannot be named")?,
                )
            });
        let miss = match &input {
            Err(reason) => *reason,
            Ok(_) if !positioned => "no matching selected positioned Plan page",
            Ok(input) => match self
                .try_reuse(
                    input,
                    &page,
                    context,
                    program,
                    emitted,
                    inventories,
                    intrinsics,
                    names,
                    admissions,
                    keyed,
                )
                .map_err(crate::LoweringError::Admission)?
            {
                Ok(reuse) => return Ok(reuse),
                Err(reason) => reason,
            },
        };
        let frame = self.frame_source(program, &page)?;
        let retained = if positioned {
            sync_carriers(&mut keyed.nominals, intrinsics);
            positioned_slots(&page, self.positions, context, program, emitted, &frame, keyed)
        } else {
            None
        };
        let lines = if !page.events.is_empty() && page.inspect_placement {
            frame.locations.lines()
        } else {
            &[]
        };
        let mut admission = ModuleAdmission {
            page: &page,
            placement_lines: lines,
            restored: Vec::new(),
            products: Vec::new(),
            seeding: positioned && retained.is_none(),
            retained,
            finalized: FinalizedSlots::new(),
            module_effects: input.is_ok().then(ModuleEffects::default),
        };
        let (start, carriers) = (inventories.functions.len(), intrinsics.len());
        let ordinary = lower_ordinary_module_frames(
            context,
            program,
            self.positions,
            &frame,
            self.kind,
            self.is_entry,
            tests,
            intrinsics,
            inventories,
            emitted,
            unions,
            keyed,
            &mut admission,
            names,
        )?;
        self.finish(
            admission,
            input.ok(),
            &inventories.functions[start..],
            ordinary,
            positioned,
            &intrinsics[carriers..],
            keyed,
            admissions,
        )?;
        Ok(ModuleReuse::Members(miss))
    }

    /// Prepare the positioned facts a staged module page may lend to ordinary body lowering.
    fn frame_source<'a>(&'a self, program: &'a ProgramContext, page: &ModulePage) -> Result<FrameSource<'a>, String> {
        Ok(FrameSource {
            source: self.source,
            file: self.file,
            locations: SourcePositions::new(self.source),
            witnesses: if page.events.is_empty() {
                PositionedPlanFrames::default()
            } else {
                program.recorded.positioned_plan_frames(self.owner)?
            },
        })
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
        carriers: &[EnumDeclaration],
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
        // A selected page can lend unchanged members even when an edited call contract invalidates the complete
        // module. The folded replacement needs the effects of both restored and newly lowered members.
        if content.is_none()
            && let (Some(input), Some(effects), Some(report)) = (&input, admission.module_effects.take(), keyed.report)
            && effects.covers(functions, ordinary)
        {
            effects.publish(report, self.owner, input, carriers)?;
        }
        let module = match (input, content, members, admission.module_effects) {
            (Some(input), Some(_), Some(members), Some(effects)) if effects.covers(functions, ordinary) => Some(
                PositionedModule::retain(input, functions, effects, carriers, members, Arc::clone(&keyed.linked)),
            ),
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
        intrinsics: &mut Vec<EnumDeclaration>,
        names: &mut FunctionNames,
        admissions: &mut PlanAdmissions,
        keyed: &KeyedProducts<'_>,
    ) -> Result<Result<ModuleReuse, &'static str>, String> {
        let (Some(directory), Some(report)) = (keyed.directory, keyed.report) else {
            return Ok(Err("request has no Plan product report"));
        };
        let cached = page
            .positioned_module()
            .filter(|module| module.key == input.context && module.linked == keyed.linked);
        let reopened = if cached.is_none() {
            PositionedModule::reopen(input, page, self.owner, self.file, context, keyed)?
        } else {
            None
        };
        let Some(module) = cached.as_deref().or(reopened.as_ref()) else {
            let reason = match &page.reuse {
                None => "selected Plan page has no complete reuse record",
                Some(reuse) if reuse.context != input.context => "checked or positioned module context changed",
                Some(_) => "selected Plan page does not cover the current ordinary frames",
            };
            return Ok(Err(reason));
        };
        if module.splice(
            input,
            page,
            context,
            program,
            emitted,
            inventories,
            intrinsics,
            names,
            admissions,
            (directory, report),
        )? {
            frame_product("direct", "module", self.owner);
            if let Some(reopened) = reopened {
                page.keep_finalized(None, Some(reopened));
                return Ok(Ok(ModuleReuse::Recorded));
            }
            return Ok(Ok(ModuleReuse::Resident));
        }
        Ok(Err(
            "complete module no longer fits the current functions or generic requests",
        ))
    }
}
