//! Lower a program's ordinary bodies, entrypoints, async entries, tests, and Loaf exports.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use incan_mir_plan_native::{
    AdmittedFunction, AdmittedPlacement, Carrier, EnumDeclaration, EventPosition, EventReference, ExternalFunction,
    Function, FunctionSlot, GenericEnumDeclaration, GenericModelDeclaration, ModelDeclaration, NominalReference, Plan,
    PlanExport, PlanType, SourceSpan, UnitNominals, open_lowering_event, resolve_nominals, source_span,
    unresolved_nominal,
};
use incan_semantics_core::body_ir::{Body, BodyIrModule};
use incan_semantics_core::{
    CanonicalSymbolId, CompilerNodeId, IncanType, SymbolOrigin, canonical_module_identity, encode_incan_symbol_identity,
};
use internal_models_native::namespace_layout_records::PlanFrameWitness;

use crate::async_::{AsyncEvaluator, BoxedFutureDeclaration, async_test_name, declare_async_entry, evaluator_name};
use crate::body_index::BodyIndex;
use crate::body_positions::indexed_body_positions;
use crate::checked_values::{indexed_location, location};
use crate::classes::{body_module_identity, function_name, is_program_entry};
use crate::entry_frames::AsyncRunner;
use crate::frame_instances::{
    ExternalIndex, FunctionNames, append_synthesized, external_index, frame_name_collision, function_names,
    merge_externals, merge_indexed, named_functions,
};
use crate::function_frames::{FrameSelection, LoweredFrame};
use crate::generators::append_generator_constructor;
use crate::instance_products::{encode_requests, restore_requests};
use crate::lowering::Inventories;
use crate::method_refusals::FrameRefusal;
use crate::namespace_executable::NamespaceBodyDemand;
use crate::nominal_records::{plan_frame_witness, product_nominal_table, retain_named_scalar, sync_carriers};
use crate::plan_indices::table_position;
use crate::plan_modules::{AdmittedProduct, ModulePage, PlanAdmissions};
use crate::plan_product_inputs::{
    ProductInputs, linked_crates, ordinary_product_inputs, producer_generation, recorded_meaning,
};
use crate::producer_trace::{enter_producer, finish_producer};
use crate::program_context::ProgramContext;

use crate::resident_products::{FinalizedMember, FinalizedSlots, RestoreInputs};
use crate::runtime_calls::sealed_runtime_path;
use crate::scalar_store::{
    AdmittedPayload, ProductEvent, admitted_function, admitted_payload, event_nodes, event_reference,
    report_evaluated_scalar_refusal, report_scalar, report_scalar_refusal, retained_scalar, scalar_miss,
};
use crate::trace_channel::{emit, frame_product, tracing_products};
use crate::traits::is_lazy_method_body;
use crate::type_parameters::{Instance, merge_instance_requests, request_instance};

#[path = "program_modules.rs"]
pub(crate) mod modules;

use modules::{ModuleContext, ModuleEffects, ModuleReuse, OrdinaryModule};

/// Emitted frames in the immutable checked body inventory, indexed without retaining executable snapshots.
#[derive(Clone, Debug, Default)]
pub struct EmittedFrames {
    pub body_positions: Vec<usize>,
    pub positions: BTreeMap<CanonicalSymbolId, Vec<usize>>,
}

impl EmittedFrames {
    /// Reuse an identical canonical frame revisited through module context.
    pub fn contains(&self, context: &BodyIrModule, candidate: &Body) -> bool {
        let Some(identity) = &candidate.canonical else {
            return false;
        };
        match self.positions.get(identity) {
            Some(indices) => indices.iter().any(|index| context.bodies[*index] == *candidate),
            None => false,
        }
    }

    /// Record a checked body position under its canonical identity, preserving emission order for exports.
    pub fn record(&mut self, body: &Body, position: usize) {
        if let Some(identity) = &body.canonical {
            self.positions.entry(identity.clone()).or_default().push(position);
        }
        self.body_positions.push(position);
    }
}

/// An empty emitted-frame index, before any frame of the unit is lowered.
pub fn no_emitted_frames() -> EmittedFrames {
    EmittedFrames::default()
}

/// Lower selected source frames in module order, retaining synthesized callees and checked instance requests.
///
/// The reference lowers contiguous module ranges in parallel and merges them in module order, falling back to this
/// order whenever a worker admitted its own carrier; both produce this serial result.
#[allow(clippy::too_many_arguments)]
pub fn lower_ordinary_bodies(
    context: &BodyIrModule,
    program: &mut ProgramContext,
    owners: &[String],
    sources: &[String],
    files: &[String],
    entry: usize,
    kind: &str,
    tests: &[String],
    intrinsics: &mut Vec<EnumDeclaration>,
    inventories: &mut Inventories,
    emitted_frames: &mut EmittedFrames,
    unions: &[IncanType],
    trace: bool,
    scalar_products: Option<String>,
    scalar_bodies: &BTreeMap<CompilerNodeId, String>,
    record_report: Option<&str>,
    admitted_records: &mut PlanAdmissions,
) -> Result<(), crate::LoweringError> {
    let directory = scalar_products.as_deref();
    let mut keyed = KeyedProducts {
        directory,
        admitted: scalar_bodies,
        report: record_report,
        generation: producer_generation(directory),
        nominals: product_nominal_table(program, intrinsics, directory),
        linked: linked_crates(context),
    };
    let module_bodies = program.body_indices.modules()?;
    let mut names = function_names();
    let mut signatures = external_index();
    let mut layout = (kind == "program" && directory.is_some() && record_report.is_some())
        .then(|| ModuleContext::new(inventories, context, &keyed, program.overflow_checks))
        .flatten();
    let mut routes =
        (kind == "program" && std::env::var_os("INCAN_NATIVE_TIMING").is_some()).then(ModuleRoutes::default);
    for (index, owner) in owners.iter().enumerate() {
        let positions = module_bodies.get(owner).map(Vec::as_slice).unwrap_or_default();
        let reused = OrdinaryModule {
            owner,
            source: &sources[index],
            file: &files[index],
            positions,
            kind,
            is_entry: index == entry,
        }
        .settle(
            context,
            program,
            tests,
            intrinsics,
            inventories,
            emitted_frames,
            unions,
            trace,
            layout.as_mut(),
            &mut keyed,
            &mut names,
            &mut signatures,
            admitted_records,
        )?;
        if let Some(routes) = &mut routes {
            routes.push(owner, reused);
        }
    }
    if let Some(routes) = routes {
        routes.emit();
    }
    Ok(())
}

/// Record each settled module's actual source of Plan functions when native timing is enabled.
#[derive(Default)]
struct ModuleRoutes<'a> {
    ordinary: Vec<(&'a str, &'static str)>,
    whole: Vec<(&'a str, &'static str)>,
}

impl<'a> ModuleRoutes<'a> {
    /// Keep a borrowed module identity and the final admission route.
    fn push(&mut self, owner: &'a str, reuse: ModuleReuse) {
        match reuse {
            ModuleReuse::Members(reason) => self.ordinary.push((owner, reason)),
            ModuleReuse::Recorded => self.whole.push((owner, "recorded")),
            ModuleReuse::Resident => self.whole.push((owner, "resident")),
        }
    }

    /// Report member routes and whole-module admissions under the same compiler activation timestamp.
    fn emit(&self) {
        let Ok(timestamp) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) else {
            return;
        };
        let scope = format!("{}\t{}", std::process::id(), timestamp.as_nanos());
        for (label, routes) in [("ordinary-modules", &self.ordinary), ("whole-modules", &self.whole)] {
            if let Ok(routes) = serde_json::to_string(routes) {
                emit("native_timing", "OVEN_TRACE", &format!("{label}\t{scope}\t{routes}"));
            }
        }
        let members = self.ordinary.len();
        let recorded = self.whole.iter().filter(|(_, route)| *route == "recorded").count();
        let resident = self.whole.len() - recorded;
        emit(
            "native_timing",
            "OVEN_TRACE",
            &format!("plan-module-reuse\t{scope}\t{members}\t{recorded}\t{resident}"),
        );
    }
}

/// Match a positioned Plan page to the exact content and event census selected for its owner.
fn selected_positioned_page(admitted: &PlanAdmissions, owner: &str, page: &ModulePage) -> bool {
    page.positioned_content().is_some_and(|content| {
        admitted
            .selection()
            .and_then(|selection| selection.module(owner))
            .is_some_and(|selected| {
                selected.positioned
                    && selected.digest == hex::encode(content)
                    && usize::try_from(selected.count).ok() == Some(page.events.len())
            })
    })
}

/// Lower and settle each ordinary frame in the module in checked order.
#[allow(clippy::too_many_arguments)]
fn lower_ordinary_module_frames(
    context: &BodyIrModule,
    program: &ProgramContext,
    positions: &[usize],
    frame: &FrameSource<'_>,
    owner: &str,
    kind: &str,
    is_entry_module: bool,
    tests: &[String],
    intrinsics: &mut Vec<EnumDeclaration>,
    inventories: &mut Inventories,
    emitted_frames: &mut EmittedFrames,
    unions: &[IncanType],
    trace: bool,
    keyed: &mut KeyedProducts<'_>,
    admission: &mut ModuleAdmission<'_>,
    names: &mut FunctionNames,
    signatures: &mut ExternalIndex,
) -> Result<usize, crate::LoweringError> {
    let mut ordinary = 0;
    for &position in positions {
        let body = &context.bodies[position];
        if !ordinary_body(context, body, emitted_frames, kind) {
            continue;
        }
        ordinary += 1;
        let restored_before = admission.restored.len();
        let wrappers = AsyncWrapperSelection::new(context, body, kind, is_entry_module, tests);
        let (function, runtime, pending, synthesized, prepared) = lower_ordinary_frame(
            context, program, body, unions, frame, intrinsics, keyed, admission, &wrappers,
        )
        .map_err(|refusal| refusal.in_frame(&body.name, frame.file))?;
        // Only a body that took the keyed route was lowered or looked up; a restored body is not traced.
        if trace && admission.restored.len() == restored_before {
            emit(
                "lowering",
                "INCAN_TRACE_LOWERING",
                &format!("lowering: body {owner} {} {}", body.name, body.span.start),
            );
        }
        merge_instance_requests(&mut inventories.instances, pending);
        if let Some(&existing) = named_functions(names, &inventories.functions, &function.name).first() {
            return Err(frame_name_collision(&inventories.functions[existing], &function).into());
        }
        let wrappers = prepared.unwrap_or_else(|| wrappers.prepare(AsyncEvaluator::from(&*function), intrinsics));
        inventories.functions.push(function);
        if let Some(constructor) = wrappers.export {
            inventories.functions.push(constructor.lower().into());
        }
        emitted_frames.record(body, position);
        let helper_count = synthesized.len();
        append_synthesized(&mut inventories.functions, names, synthesized)?;
        if let Some(entry) = wrappers.entry {
            let (runner, constructor) = entry?;
            let runtime = runner.external().clone();
            inventories.functions.push(runner.lower().into());
            inventories.functions.push(constructor.lower().into());
            merge_externals(&mut inventories.externals, vec![runtime])?;
        }
        append_generator_constructor(
            &program.constructors,
            &mut inventories.functions,
            context,
            body,
            frame.source,
            frame.file,
            intrinsics,
            program.recorded.is_generator(body)?,
        )?;
        if let Some(effects) = &mut admission.module_effects
            && effects.note_runtime(&runtime, helper_count).is_err()
        {
            admission.module_effects = None;
        }
        merge_indexed(&mut inventories.externals, signatures, runtime)?;
    }
    Ok(ordinary)
}

/// The keyed-product state one unit's ordinary frames share: the product directory, the checker's witnesses by body,
/// the records report, the producer profile and the unit's described declaration tables.
pub struct KeyedProducts<'a> {
    pub directory: Option<&'a str>,
    pub admitted: &'a BTreeMap<CompilerNodeId, String>,
    pub report: Option<&'a str>,
    pub generation: Option<String>,
    pub nominals: UnitNominals,
    /// The crates the unit links; a restored product names functions of no other crate.
    pub linked: BTreeSet<String>,
}

/// The source text and file an ordinary frame lowers in.
pub struct FrameSource<'a> {
    pub source: &'a str,
    pub file: &'a str,
    /// Positioned frame facts from this exact selected namespace.
    witnesses: &'a [PlanFrameWitness],
}

/// One located frame and the checked facts the selected function can use to restore its positions.
struct FramePlacement<'a> {
    span: SourceSpan,
    nodes: Option<Cow<'a, [(i64, i64)]>>,
    meaning: Option<Cow<'a, str>>,
}

impl FrameSource<'_> {
    /// Prefer the independently selected positions. A source without a stored projection supplies its live frame.
    fn placement(&self, body: &Body, lines: &[i64], deferred: bool) -> Result<FramePlacement<'_>, String> {
        if let Some(recorded) = plan_frame_witness(self.witnesses, &body.direct_call_id) {
            return Ok(FramePlacement {
                span: source_span(self.file, recorded.line, recorded.column),
                nodes: (!lines.is_empty()).then_some(Cow::Borrowed(recorded.positions.as_slice())),
                meaning: Some(recorded_meaning(recorded, body)?),
            });
        }
        if deferred {
            return Err("its checked Plan coordinates are missing".into());
        }
        let span = if lines.is_empty() {
            location(&body.span, self.source, self.file)
        } else {
            indexed_location(lines, &body.span, self.file)
        };
        let nodes = (!lines.is_empty()).then(|| Cow::Owned(indexed_body_positions(body, lines, self.file, &span)));
        Ok(FramePlacement {
            span,
            nodes,
            meaning: None,
        })
    }
}

/// One module's admitted plan record as its ordinary frames read it: the page, the line index an inspected placement
/// borrows, and the functions and exact product evidence restored from the page so far.
pub struct ModuleAdmission<'a> {
    pub page: &'a ModulePage,
    pub placement_lines: &'a [i64],
    pub restored: Vec<AdmittedFunction>,
    pub(crate) products: Vec<AdmittedProduct>,
    seeding: bool,
    retained: Option<BTreeMap<CompilerNodeId, Arc<FinalizedMember>>>,
    finalized: FinalizedSlots,
    module_effects: Option<ModuleEffects>,
}

impl ModuleAdmission<'_> {
    /// Lend a placement-independent member from the selected roster and report its existing native evidence.
    fn lend_positioned(&mut self, body: &Body) -> Option<OrdinaryFrame> {
        let member = self.retained.as_mut()?.remove(&body.direct_call_id)?;
        let (slot, runtime) = member.lending.as_ref()?;
        let references = member.references.iter().map(event_reference).collect::<Vec<_>>();
        if let Some(effects) = &mut self.module_effects {
            effects.note_member(slot, &[], &references);
        }
        self.restored.push(AdmittedFunction {
            function: slot.name.clone(),
            identity: member.identity.clone(),
            references,
            placement: None,
        });
        self.products.push(member.product.clone());
        frame_product("direct", "ordinary", &frame_label(body));
        Some((slot.clone(), runtime.clone(), Vec::new(), Vec::new(), None))
    }

    /// Authorize compact publication only with a complete unplaced roster and authenticated backing bytes.
    fn authenticated_positioned_content(
        &self,
        owner: &str,
        ordinary: usize,
        positioned: bool,
    ) -> Result<Option<[u8; 32]>, crate::LoweringError> {
        if !positioned
            || ordinary == 0
            || self.restored.len() != ordinary
            || self.restored.iter().any(|member| member.placement.is_some())
        {
            return Ok(None);
        }
        if !self.page.current_positioned_bytes() {
            return Err(crate::LoweringError::Admission(format!(
                "positioned Plan page for {owner} differs from its selected content"
            )));
        }
        Ok(self.page.positioned_content())
    }

    /// Record a received product and the helper names emitted with it.
    fn report_product(
        &mut self,
        payload: &AdmittedPayload,
        function: &Function,
        frames: &[Function],
        references: &[EventReference],
    ) {
        if let Some(effects) = &mut self.module_effects {
            effects.note_requests(&payload.requests);
            effects.note_member(function, frames, references);
        }
        self.products.push(AdmittedProduct {
            key: payload.event.key.clone(),
            digest: payload.digest.clone(),
            helpers: frames.iter().map(|frame| frame.name.clone()).collect(),
        });
    }
}

type OrdinaryFrame = (
    FunctionSlot,
    Vec<ExternalFunction>,
    Vec<Instance>,
    Vec<Function>,
    Option<AsyncWrappers>,
);

/// Lend positioned slots only after every current ordinary body matches the authenticated retained roster.
fn positioned_slots(
    page: &ModulePage,
    positions: &[usize],
    context: &BodyIrModule,
    program: &ProgramContext,
    emitted: &EmittedFrames,
    frame: &FrameSource<'_>,
    keyed: &KeyedProducts<'_>,
) -> Option<BTreeMap<CompilerNodeId, Arc<FinalizedMember>>> {
    let slots = page.finalized()?;
    let mut offered = BTreeSet::new();
    let mut members = BTreeMap::new();
    let mut resolved = BTreeMap::new();
    let mut carries_helpers = false;
    let allows = |path: &str| sealed_runtime_path(context, path);
    for &position in positions {
        let body = &context.bodies[position];
        if !ordinary_body(context, body, emitted, "program") {
            continue;
        }
        let reads = keyed.admitted.get(&body.direct_call_id)?;
        let identity = body.canonical.as_ref().map(encode_incan_symbol_identity)?;
        let placement = frame
            .placement(body, &[], program.recorded.is_deferred(body).ok()?)
            .ok()?;
        let name = evaluator_name(context, body);
        let inputs = RestoreInputs {
            frame: &name,
            file: placement.span.file.as_str(),
            line: placement.span.line,
            overflow: program.overflow_checks,
            reads,
            generation: keyed.generation.as_deref().unwrap_or(""),
            meaning: placement.meaning.as_deref(),
            positions: None,
        };
        let key = (inputs.digest(), identity, placement.span.column);
        let (kept_key, member) = slots.get_key_value(&key)?;
        carries_helpers |= member.lending.is_none();
        let nominals = &member.nominals;
        if !member.applicability.applies_to(&keyed.linked, &allows) || nominals.len() != member.references.len() {
            return None;
        }
        for (nominal, reference) in nominals.iter().zip(&member.references) {
            let key = (nominal.kind.value(), nominal.identity.as_str(), nominal.digest.as_str());
            let current = resolved.entry(key).or_insert_with(|| {
                resolve_nominals(std::slice::from_ref(nominal), &keyed.nominals)
                    .and_then(|mut references| references.pop())
            });
            if current.as_ref() != Some(reference) {
                return None;
            }
        }
        if !offered.insert(kept_key)
            || members
                .insert(body.direct_call_id.clone(), Arc::clone(member))
                .is_some()
        {
            return None;
        }
    }
    if members.len() != slots.len() || !page.current_positioned_bytes() {
        return None;
    }
    if carries_helpers {
        // The ordinary restore still introduces the carried helpers in order. Only placement-independent siblings
        // can keep their slots across that work.
        members.retain(|_, member| member.lends_unchanged_in_mixed_module());
    }
    (!members.is_empty()).then_some(members)
}

/// Read only producer-admitted products, or lower normally and retain an exact witnessed result.
///
/// A body of an admitted module whose final event restores is neither serialized, keyed nor lowered, and reports no
/// event: `admission.restored` receives it for the module's note. Every other body takes the keyed route. A product
/// names the unit's models and enums by declaration identity; `keyed.nominals` describes the current tables. A reused
/// product returns the helper frames and generic instance requests its lowering once made, as lowering would; a request
/// whose generic is gone makes the product a miss. A fresh product carries the synthesized helper frames and the
/// generic instance requests this lowering made; a request only a source position names keeps the frame without a
/// product. A records request reports each keyed frame's event, or why it has none.
#[allow(clippy::too_many_arguments)]
fn lower_ordinary_frame(
    context: &BodyIrModule,
    program: &ProgramContext,
    body: &Body,
    unions: &[IncanType],
    frame: &FrameSource<'_>,
    intrinsics: &mut Vec<EnumDeclaration>,
    keyed: &mut KeyedProducts<'_>,
    admission: &mut ModuleAdmission<'_>,
    wrappers: &AsyncWrapperSelection,
) -> Result<OrdinaryFrame, FrameRefusal> {
    if let Some(lent) = admission.lend_positioned(body) {
        return Ok(lent);
    }
    let page_miss = match restore_admitted(context, program, body, frame, intrinsics, keyed, admission) {
        Admission::Restored(restored) => {
            frame_product("admitted", "ordinary", &frame_label(body));
            return Ok(restored);
        }
        // The module's page holds this body's event, yet the body is lowered: name why, so a reuse proof can tell an
        // edit's own bodies from bodies an unchanged module should have restored.
        Admission::Missed(reason) => {
            frame_product("unadmitted", "ordinary", &format!("{} {reason}", frame_label(body)));
            reason
        }
        Admission::NoEvent if !admission.page.events.is_empty() => {
            frame_product("unpaged", "ordinary", &frame_label(body));
            "selected Plan page has no event for this body"
        }
        Admission::NoEvent => "no selected Plan page for this body",
    };
    let records = keyed.report.is_some();
    let inputs = ordinary_product_inputs(
        context,
        body,
        frame.source,
        frame.file,
        program.overflow_checks,
        keyed.directory,
        keyed.admitted,
        records,
        keyed.generation.as_deref(),
        None,
        &program.recorded,
    )?;
    let owner = RecordOwner::of(context, body, keyed.report, inputs.is_some())?;
    if let (Some(directory), Some(inputs)) = (keyed.directory, &inputs) {
        let witness = &inputs.key;
        let positions = &inputs.positions;
        sync_carriers(&mut keyed.nominals, intrinsics);
        if let Some((function, runtime, references, frames, encoded)) = retained_scalar(
            directory,
            witness,
            &keyed.nominals,
            &keyed.linked,
            Some(context),
            Some(&inputs.span),
            positions,
        ) && let Some(requests) = restore_requests(&encoded, context, Some(program))
        {
            if let Some(effects) = &mut admission.module_effects {
                effects.note_requests(&encoded);
                let selected: Vec<_> = references.iter().map(event_reference).collect();
                effects.note_member(&function, &frames, &selected);
            }
            report_scalar(
                keyed.report,
                &owner.event(
                    directory,
                    witness,
                    &function.name,
                    true,
                    runtime.len(),
                    &references,
                    positions,
                ),
            )?;
            frame_product("reused", "ordinary", &frame_label(body));
            return Ok((function.into(), runtime, requests, frames, None));
        }
        // A witnessed body is lowered again although it may have a kept product: name why the product did not fit.
        if tracing_products() {
            let reason = scalar_miss(
                directory,
                witness,
                &keyed.nominals,
                &keyed.linked,
                context,
                Some(&inputs.span),
                positions,
            );
            frame_product("unreused", "ordinary", &format!("{} {reason}", frame_label(body)));
        }
    }
    lower_fresh_ordinary_frame(
        context,
        program,
        body,
        unions,
        frame,
        intrinsics,
        keyed,
        &owner,
        inputs.as_ref(),
        NamespaceBodyDemand::OrdinaryFrame { page_miss },
        admission.module_effects.as_mut(),
        wrappers,
    )
}

/// Lower an ordinary frame and retain its product only after lowering succeeds.
#[allow(clippy::too_many_arguments)]
fn lower_fresh_ordinary_frame(
    context: &BodyIrModule,
    program: &ProgramContext,
    body: &Body,
    unions: &[IncanType],
    frame: &FrameSource<'_>,
    intrinsics: &mut Vec<EnumDeclaration>,
    keyed: &mut KeyedProducts<'_>,
    owner: &RecordOwner,
    inputs: Option<&ProductInputs<'_>>,
    demand: NamespaceBodyDemand,
    effects: Option<&mut modules::ModuleEffects>,
    wrappers: &AsyncWrapperSelection,
) -> Result<OrdinaryFrame, FrameRefusal> {
    let attempt = enter_producer(
        "compiler",
        "plan-function",
        &owner.identity,
        &format!("body:{}", body.name),
    );
    let prepared = FrameSelection {
        module: context,
        program,
        body,
        unions,
        file: frame.file,
        type_arguments: &[],
        role: crate::decorator_caches::DecoratorFrame::Normal,
    }
    .prepare(frame.source, intrinsics);
    let wrapper_declarations = prepared
        .async_evaluator()
        .map(|evaluator| wrappers.prepare(evaluator, intrinsics));
    let lowered = prepared.open(demand)?.lower()?;
    finish_producer(attempt, "produced");
    record_lowered_ordinary(
        body,
        &lowered,
        intrinsics,
        keyed,
        owner,
        inputs,
        (context, program),
        effects,
    )?;
    let (function, runtime, pending, synthesized) = lowered;
    Ok((function.into(), runtime, pending, synthesized, wrapper_declarations))
}

/// Retain the keyed product of a fresh ordinary frame and report its disposition.
fn record_lowered_ordinary(
    body: &Body,
    lowered: &LoweredFrame,
    intrinsics: &[EnumDeclaration],
    keyed: &mut KeyedProducts<'_>,
    owner: &RecordOwner,
    inputs: Option<&ProductInputs<'_>>,
    (context, program): (&BodyIrModule, &ProgramContext),
    effects: Option<&mut modules::ModuleEffects>,
) -> Result<(), String> {
    let (function, runtime, pending, synthesized) = lowered;
    let mut kept = false;
    match encode_requests(pending, context, program) {
        Ok(requests) => {
            if let (Some(directory), Some(inputs)) = (keyed.directory, inputs) {
                let witness = &inputs.key;
                let positions = &inputs.positions;
                sync_carriers(&mut keyed.nominals, intrinsics);
                // The ordinary compiler already has its complete lowered function. Record the optional product's
                // refusal without changing that ordinary verdict.
                match retain_named_scalar(
                    directory,
                    witness,
                    function,
                    runtime,
                    &keyed.nominals,
                    positions,
                    synthesized,
                    &requests,
                ) {
                    Ok(references) => {
                        kept = true;
                        if let Some(effects) = effects {
                            effects.note_requests(&requests);
                            let selected: Vec<_> = references.iter().map(event_reference).collect();
                            effects.note_member(function, synthesized, &selected);
                        }
                        let event = owner.event(
                            directory,
                            witness,
                            &function.name,
                            false,
                            runtime.len(),
                            &references,
                            positions,
                        );
                        report_scalar(keyed.report, &event)?;
                    }
                    Err(reason) => report_evaluated_scalar_refusal(
                        keyed.report,
                        &owner.identity,
                        &function.name,
                        &reason,
                        witness,
                    )?,
                }
            }
        }
        Err(reason) => {
            if let Some(inputs) = inputs {
                report_evaluated_scalar_refusal(keyed.report, &owner.identity, &function.name, &reason, &inputs.key)?;
            }
        }
    }
    if inputs.is_some() {
        frame_product(if kept { "lowered" } else { "unkept" }, "ordinary", &frame_label(body));
    }
    Ok(())
}

/// The owner a records request reports an ordinary frame's event under: its stable declaration identity and declaring
/// module, so Bakery can fold a module's events into one record. Without a records request both stay empty.
struct RecordOwner {
    identity: String,
    module: String,
}

impl RecordOwner {
    /// Name the frame's owner, reporting a body without a stable identity or without a complete checker witness.
    fn of(context: &BodyIrModule, body: &Body, report: Option<&str>, witnessed: bool) -> Result<Self, String> {
        let mut owner = RecordOwner {
            identity: String::new(),
            module: String::new(),
        };
        if report.is_none() {
            return Ok(owner);
        }
        match &body.canonical {
            None => report_scalar_refusal(
                report,
                &owner.identity,
                &evaluator_name(context, body),
                "body has no stable declaration identity",
            )?,
            Some(identity) => {
                owner.module = body_module_identity(body)?;
                owner.identity = encode_incan_symbol_identity(identity);
            }
        }
        if !witnessed {
            report_scalar_refusal(
                report,
                &owner.identity,
                &evaluator_name(context, body),
                "checker supplied no complete scalar body witness",
            )?;
        }
        Ok(owner)
    }

    /// The event of one keyed product of this owner.
    #[allow(clippy::too_many_arguments)]
    fn event<'a>(
        &'a self,
        products: &'a str,
        inputs: &'a [String],
        function: &'a str,
        reused: bool,
        runtime: usize,
        references: &'a [NominalReference],
        positions: &'a [(i64, i64)],
    ) -> ProductEvent<'a> {
        ProductEvent {
            products,
            inputs,
            identity: &self.identity,
            function,
            reused,
            runtime,
            references,
            positions,
            module: &self.module,
        }
    }
}

/// What a body of a module with an admitted page gets from that page.
enum Admission {
    /// The page has no event for the body, or the module has no page.
    NoEvent,
    /// The page has the body's event, but it does not restore, for the reason named.
    Missed(&'static str),
    /// The body's function, runtime demand, generic instance requests and helper frames, restored from the event.
    Restored(OrdinaryFrame),
}

/// Restore a body of an admitted module from its final event in the module's plan record.
///
/// Its function, helper frames and generic instance requests come from the event, whose product is read once. An event
/// that does not restore, as when the owner moved, the witness changed or a named declaration is gone, leaves the body
/// on the keyed route with the reason it missed.
fn restore_admitted(
    context: &BodyIrModule,
    program: &ProgramContext,
    body: &Body,
    frame: &FrameSource<'_>,
    intrinsics: &[EnumDeclaration],
    keyed: &mut KeyedProducts<'_>,
    admission: &mut ModuleAdmission<'_>,
) -> Admission {
    if admission.page.events.is_empty() {
        return Admission::NoEvent;
    }
    let name = evaluator_name(context, body);
    let Some(selected) = admission.page.event(&name) else {
        return Admission::NoEvent;
    };
    let current_identity = body
        .canonical
        .as_ref()
        .map(encode_incan_symbol_identity)
        .unwrap_or_default();
    // A physical-symbol fallback has no independent stable owner to carry across a rename or move.
    if selected.identity == selected.symbol && selected.symbol != current_identity {
        return Admission::Missed("its physical symbol changed");
    }
    let Some(reads) = keyed.admitted.get(&body.direct_call_id) else {
        return Admission::Missed("the checker supplied no witness for it");
    };
    let Ok(placement) = program
        .recorded
        .is_deferred(body)
        .and_then(|deferred| frame.placement(body, admission.placement_lines, deferred))
    else {
        return Admission::Missed("its checked Plan placement cannot be established");
    };
    let span = &placement.span;
    let current = placement.nodes.as_deref();
    sync_carriers(&mut keyed.nominals, intrinsics);
    let generation = keyed.generation.as_deref().unwrap_or("");
    let inputs = RestoreInputs {
        frame: &name,
        file: span.file.as_str(),
        line: span.line,
        overflow: program.overflow_checks,
        reads,
        generation,
        meaning: placement.meaning.as_deref(),
        positions: current,
    };
    let restored = admission.page.restored(&inputs, || {
        let event = admission.page.event_view(&name).ok_or("its page event is gone")?;
        admitted_payload(
            &event,
            span,
            &name,
            program.overflow_checks,
            reads,
            generation,
            placement.meaning.as_deref(),
            current,
        )
    });
    let payload = match restored {
        Ok(admitted) => admitted,
        Err(reason) => return Admission::Missed(reason),
    };
    let (placed, encoded, previous) = (&payload.function, &payload.requests, &payload.event);
    if previous.key != selected.key
        || previous.function != selected.function
        || previous.identity != selected.symbol
        || !admission.page.owns_event(&previous.module)
    {
        return Admission::Missed("its page entry names another event");
    }
    let Some(resolved) = resolve_nominals(placed.nominals(), &keyed.nominals) else {
        return Admission::Missed(
            unresolved_nominal(placed.nominals(), &keyed.nominals).unwrap_or("a declaration it names does not resolve"),
        );
    };
    let Some(restored) = admitted_function(placed, &resolved, &keyed.linked, context) else {
        return Admission::Missed("its product does not restore at the resolved declarations");
    };
    let Some(requests) = restore_requests(encoded, context, Some(program)) else {
        return Admission::Missed("a generic instance it requests is gone");
    };
    let references: Vec<_> = resolved.iter().map(event_reference).collect();
    let moved =
        current_identity != previous.identity || references != previous.references || !payload.coordinates_match;
    // A moved function's note names its nodes: the body's current ones, or those its page event recorded.
    let placement = if moved {
        let nodes = match current {
            Some(positions) => event_nodes(positions),
            None => match recorded_nodes(admission.page, &name) {
                Some(nodes) => nodes,
                None => return Admission::Missed("its page event does not decode"),
            },
        };
        Some(AdmittedPlacement {
            key: previous.key.clone(),
            positions: nodes,
        })
    } else {
        None
    };
    admission.report_product(&payload, &restored.slot, &restored.frames, &references);
    if admission.seeding && !moved && restored.slot.future_callee.is_none() && requests.is_empty() {
        let key = (inputs.digest(), current_identity.clone(), span.column);
        let lending = restored
            .frames
            .is_empty()
            .then_some((&restored.slot, restored.runtime.as_slice()));
        admission.finalized.insert(
            key,
            FinalizedMember::retain(&payload, resolved, lending, restored.applicability),
        );
    }
    admission.restored.push(AdmittedFunction {
        function: restored.slot.name.clone(),
        identity: current_identity,
        references,
        placement,
    });
    Admission::Restored((restored.slot, restored.runtime, requests, restored.frames, None))
}

/// The node positions the page event of `function` recorded, read from this request's page.
fn recorded_nodes(page: &ModulePage, function: &str) -> Option<Vec<EventPosition>> {
    let (event, _) = open_lowering_event(&page.event_view(function)?).ok()?;
    Some(event.positions)
}

/// A traced frame's module and source name, as the reuse proof matches bodies across captures.
pub(crate) fn frame_label(body: &Body) -> String {
    format!("{}::{}", body_module_identity(body).unwrap_or_default(), body.name)
}

/// Apply standalone entry naming against the current modules or their already validated retained bodies.
pub fn validate_program_entry_selection<'a>(
    modules: impl Iterator<Item = &'a BodyIrModule> + Clone,
    entry: &BodyIrModule,
    retained: &BodyIrModule,
) -> Result<(), String> {
    for identity in &entry.program_entrypoints {
        let Some(owner) = canonical_module_identity(identity) else {
            return Err("selected program entry has no canonical module".into());
        };
        let mut found = false;
        if let Some(module) = modules.clone().find(|module| module.module_id.path() == owner) {
            found = validate_selected_entry_body(module, identity)?;
        }
        if !found {
            found = validate_retained_entry_body(retained, identity)?;
        }
        if !found {
            return Err("selected program entry has no owning module body".into());
        }
    }
    Ok(())
}

/// Find the selected entry's body in its owning module and refuse it unless its native function is the standalone
/// `main`; `false` when the module has no such body.
fn validate_selected_entry_body(module: &BodyIrModule, identity: &CanonicalSymbolId) -> Result<bool, String> {
    for body in &module.bodies {
        if body.canonical.as_ref() == Some(identity) {
            if function_name(module, body) != "main" {
                return Err("selected program entry is not a standalone main".into());
            }
            return Ok(true);
        }
    }
    Ok(false)
}

/// Find the selected entry's body in the retained context and refuse it unless it is named `main`; `false` when the
/// context has no such body.
fn validate_retained_entry_body(context: &BodyIrModule, identity: &CanonicalSymbolId) -> Result<bool, String> {
    for body in &context.bodies {
        if body.canonical.as_ref() == Some(identity) {
            if body.name != "main" {
                return Err("selected program entry is not a standalone main".into());
            }
            return Ok(true);
        }
    }
    Ok(false)
}

/// Keep the unit's checked selector order while resolving canonical entries to their native wrappers.
fn selected_program_entries(context: &BodyIrModule, bodies: &BodyIndex) -> Result<Vec<String>, String> {
    let mut entries = Vec::new();
    for identity in &context.program_entrypoints {
        match bodies
            .positions(identity)
            .first()
            .and_then(|position| context.bodies.get(*position))
        {
            Some(body) => entries.push(function_name(context, body)),
            None => return Err("selected program entry has no retained body".into()),
        }
    }
    Ok(entries)
}

/// The native function that runs an async body under the executor: `main`, or a collected test's wrapper.
pub(crate) fn async_entry_name(
    context: &BodyIrModule,
    body: &Body,
    in_entry: bool,
    tests: &[String],
) -> Option<String> {
    if !body.is_async {
        return None;
    }
    let native = function_name(context, body);
    if is_program_entry(context, body) {
        return Some(native);
    }
    if in_entry && tests.contains(&body.name) {
        return Some(async_test_name(&native));
    }
    None
}

/// Checked roles that require an extra native declaration around an async evaluator.
struct AsyncWrapperSelection {
    export: Option<String>,
    entry: Option<String>,
}

type AsyncEntry = (AsyncRunner, BoxedFutureDeclaration);

/// Entries are committed in their original positions, so an earlier frame refusal still wins.
struct AsyncWrappers {
    export: Option<BoxedFutureDeclaration>,
    entry: Option<Result<AsyncEntry, String>>,
}

impl AsyncWrapperSelection {
    /// Select wrapper names using the unit and checked source roles.
    fn new(context: &BodyIrModule, body: &Body, kind: &str, in_entry: bool, tests: &[String]) -> Self {
        Self {
            export: async_export_name(context, body, kind),
            entry: async_entry_name(context, body, in_entry, tests),
        }
    }

    /// Use one evaluator ABI for fresh or admitted frames. Helper generation never reads its locals or blocks.
    fn prepare(&self, evaluator: AsyncEvaluator<'_>, intrinsics: &[EnumDeclaration]) -> AsyncWrappers {
        AsyncWrappers {
            export: self
                .export
                .as_ref()
                .map(|name| evaluator.exported_constructor(name.clone())),
            entry: self
                .entry
                .as_ref()
                .map(|name| declare_async_entry(evaluator, intrinsics, name)),
        }
    }
}

/// Select the canonical boxed constructor of a library's checked async evaluator.
pub(crate) fn async_export_name(context: &BodyIrModule, body: &Body, kind: &str) -> Option<String> {
    (kind == "library" && body.is_async).then(|| function_name(context, body))
}

/// The few selected source names a complete native Plan needs after releasing its checked context.
pub(crate) struct PlanEntries<'a> {
    tests: Vec<SelectedTest<'a>>,
    programs: Result<Option<Vec<String>>, String>,
}

/// One requested test name and the ordered authored frames under that name in its declaring module.
struct SelectedTest<'a> {
    name: &'a str,
    frames: Vec<(String, String)>,
}

/// The ABI facts the ordered test roster validates from either source of declarations.
pub(crate) struct TestEntryAbi<'a> {
    pub(crate) has_parameters: bool,
    pub(crate) output: &'a PlanType,
    pub(crate) is_async: bool,
}

/// Visit declarations of one evaluator without consuming or validating any executable.
type VisitTestEntry<'a> = dyn FnMut(TestEntryAbi<'_>) -> Result<(), String> + 'a;

/// Program and test selections settled before native injection.
pub(crate) struct ResolvedEntries {
    pub(crate) tests: Vec<String>,
    pub(crate) programs: Option<Vec<String>>,
}

impl<'a> PlanEntries<'a> {
    /// Select entry frames by checked owner and keep only their native names across the Plan fold.
    pub(crate) fn select(
        context: &BodyIrModule,
        bodies: &BodyIndex,
        entry_owner: &str,
        kind: &str,
        tests: &'a [String],
    ) -> Result<Self, String> {
        let positions = bodies.modules()?.get(entry_owner).map_or(&[][..], Vec::as_slice);
        let frames = positions.iter().map(|position| &context.bodies[*position]);
        let tests = tests
            .iter()
            .map(|name| SelectedTest {
                name,
                frames: frames
                    .clone()
                    .filter(|body| body.name == *name)
                    .map(|body| (function_name(context, body), evaluator_name(context, body)))
                    .collect(),
            })
            .collect();
        let programs = if kind != "program" {
            Ok(Some(Vec::new()))
        } else if frames.clone().any(|body| is_program_entry(context, body)) {
            selected_program_entries(context, bodies).map(Some)
        } else if frames.clone().any(|body| body.name == "main") {
            Err("unsupported Body IR selected main representation".into())
        } else {
            Ok(None)
        };
        Ok(Self { tests, programs })
    }

    /// Apply the same checked entry binding to the callable declarations in a completed Plan.
    pub(crate) fn apply(self, mut plan: Plan) -> Result<Option<Plan>, String> {
        let entries = self.resolve(&plan.enums, |evaluator, visit| {
            for function in plan.functions.iter().filter(|function| function.name == evaluator) {
                visit(TestEntryAbi {
                    has_parameters: !function.parameters.is_empty(),
                    output: &function.return_type,
                    is_async: function.is_async,
                })?;
            }
            Ok(())
        })?;
        let Some(programs) = entries.programs else {
            return Ok(None);
        };
        plan.tests = entries.tests;
        plan.programs = programs;
        Ok(Some(plan))
    }

    /// Bind the selected names to their native signatures, preserving collected test order and refusal priority.
    pub(crate) fn resolve(
        self,
        enums: &[EnumDeclaration],
        declarations: impl FnMut(&str, &mut VisitTestEntry<'_>) -> Result<(), String>,
    ) -> Result<ResolvedEntries, String> {
        let tests = collected_test_entries(&self.tests, enums, declarations)?;
        Ok(ResolvedEntries {
            tests,
            programs: self.programs?,
        })
    }
}

/// Resolve zero-argument tests returning None or Result[None, E]; rustc's test harness reports Err as failure.
fn collected_test_entries(
    tests: &[SelectedTest<'_>],
    enums: &[EnumDeclaration],
    mut declarations: impl FnMut(&str, &mut VisitTestEntry<'_>) -> Result<(), String>,
) -> Result<Vec<String>, String> {
    let mut entries = Vec::new();
    for SelectedTest { name, frames } in tests {
        let mut found = false;
        for (native, evaluator) in frames {
            declarations(evaluator, &mut |abi| {
                if abi.has_parameters || !test_return_type(abi.output, enums) {
                    return Err(format!(
                        "unsupported test signature for {name}: requires () -> None or Result[None, E]"
                    ));
                }
                if abi.is_async {
                    entries.push(async_test_name(native));
                } else {
                    entries.push(native.clone());
                }
                found = true;
                Ok(())
            })?;
        }
        if !found {
            return Err(format!("unsupported collected test body {name}"));
        }
    }
    Ok(entries)
}

/// Admit unit success values against the final native enum table.
fn test_return_type(ty: &PlanType, enums: &[EnumDeclaration]) -> bool {
    if *ty == PlanType::Unit {
        return true;
    }
    let PlanType::Enum(owner, _) = ty else {
        return false;
    };
    let Some(declaration) = enums.get(table_position(*owner)) else {
        return false;
    };
    if declaration.carrier != Carrier::Result || declaration.variants.len() != 2 {
        return false;
    }
    declaration.variants[0].fields == [PlanType::Unit] && declaration.variants[1].fields.len() == 1
}

/// Export every body and type a Loaf compiles at its crate root, under the encoding of its canonical identity.
///
/// A checked inherited receiver has its own compiled ABI identity. Other bodies emitted in several frames under
/// one identity have no single item. Generic nominal exports name their retained templates.
pub fn loaf_exports(
    context: &BodyIrModule,
    emitted: &[usize],
    declarations: &BodyIrModule,
    templates: &[GenericModelDeclaration],
    enum_templates: &[GenericEnumDeclaration],
) -> Vec<PlanExport> {
    let mut exports: Vec<PlanExport> = Vec::new();
    let mut ambiguous: Vec<String> = Vec::new();
    let derived_receivers: std::collections::BTreeMap<_, _> = context
        .nominal_declarations
        .iter()
        .filter(|owner| owner.class_inheritance.is_some() && owner.type_parameters.is_empty())
        .map(|owner| (owner.name.as_str(), owner))
        .collect();
    for position in emitted {
        let body = &context.bodies[*position];
        if let Some(identity) = &body.canonical
            && is_package_identity(identity)
        {
            let receiver = body.locals.first().and_then(|local| match (&local.origin, &local.ty) {
                (incan_semantics_core::body_ir::LocalOrigin::Receiver { .. }, IncanType::Named(name)) => {
                    derived_receivers.get(name.as_str())
                }
                _ => None,
            });
            let derived = receiver
                .map(|owner| incan_semantics_core::body_ir::class_callable_identity(&owner.canonical, identity));
            let name = encode_incan_symbol_identity(derived.as_ref().unwrap_or(identity));
            if exports.iter().any(|export| export.name == name) {
                ambiguous.push(name);
            } else {
                exports.push(PlanExport {
                    name,
                    path: format!("crate::{}", function_name(context, body)),
                });
            }
        }
    }
    for declaration in &declarations.nominal_declarations {
        if !declaration.type_parameters.is_empty()
            && !templates.iter().any(|template| template.name == declaration.name)
        {
            continue;
        }
        if declaration.native_item.is_empty() && is_package_identity(&declaration.canonical) {
            exports.push(PlanExport {
                name: encode_incan_symbol_identity(&declaration.canonical),
                path: format!("crate::{}", declaration.name),
            });
        }
    }
    for declaration in &declarations.enum_declarations {
        if !declaration.type_parameters.is_empty()
            && !enum_templates
                .iter()
                .any(|template| template.name == declaration.carrier_name())
        {
            continue;
        }
        if declaration.native_item.is_empty() && is_package_identity(&declaration.canonical) {
            exports.push(PlanExport {
                name: encode_incan_symbol_identity(&declaration.canonical),
                path: format!("crate::{}", declaration.name),
            });
        }
    }
    exports
        .into_iter()
        .filter(|export| !ambiguous.contains(&export.name))
        .collect()
}

/// Whether a package declares `identity`, so a Loaf compiles it.
fn is_package_identity(identity: &CanonicalSymbolId) -> bool {
    matches!(identity.origin, SymbolOrigin::Package { .. })
}

/// Whether a checked module's body lowers as an ordinary function, for compilation and the census alike.
pub fn ordinary_body(context: &BodyIrModule, body: &Body, emitted_frames: &EmittedFrames, kind: &str) -> bool {
    if !body.type_parameters.is_empty() || is_lazy_method_body(context, body) || emitted_frames.contains(context, body)
    {
        return false;
    }
    if kind == "test" && function_name(context, body) == "main" {
        return false;
    }
    context.program_entrypoints.is_empty() || function_name(context, body) != "main"
}

/// Schedule the lazy method bodies that native comparison bridges call.
pub fn comparison_bridge_instances(
    context: &BodyIrModule,
    models: &[ModelDeclaration],
    enums: &[EnumDeclaration],
) -> Vec<Instance> {
    let mut bridge_bodies: Vec<String> = Vec::new();
    for declaration in models {
        bridge_bodies.extend(declaration.comparison_methods.iter().cloned());
    }
    for declaration in enums {
        bridge_bodies.extend(declaration.comparison_methods.iter().cloned());
    }
    let mut instances = Vec::new();
    for body in &context.bodies {
        if is_lazy_method_body(context, body) && bridge_bodies.contains(&function_name(context, body)) {
            request_instance(&mut instances, body, Vec::new(), Vec::new(), false);
        }
    }
    instances
}
