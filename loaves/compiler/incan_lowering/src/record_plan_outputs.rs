//! Retain the scalar plan's entry selection and complete native interface as record producer outputs.
//!
//! A records request publishes, beside its report's product events, the whole-program plan function of every keyed
//! declaration, an entry binding for the ordinary `main`, and the native interface Bakery admits the unit by.

use std::collections::{HashMap, HashSet};
use std::ops::Deref;
use std::path::Path;

use incan_mir_plan_native::{
    ADMITTED_DEFINITIONS, AdmittedDefinition, AdmittedFunction, CompactAdmissionPin, EnumDeclaration, EventReference,
    ExternalFunction, Function, FunctionSlot, LoweringEvent, NATIVE_DEFINITIONS, NominalKind, NominalReference, Plan,
    PlanType, REPOSITION_MODULE_PAGE, WirePositions, carrier_position, compact_admission_pin, decode_lowering_refusal,
    encode_admitted_definitions, encode_entry_record, encode_lowering_event, is_carrier_index, open_lowering_event,
    open_plan_function_record, place_admitted_event, place_mapped_product_record, plan_function_digest,
    take_lowering_event, verify_entry_record,
};
use incan_semantics_core::semantic_digest::semantic_digest;
use internal_models_bindings::{MappedView, complete_view, map_immutable_file};
use internal_models_native::scalar_definition_roster::{
    SCALAR_DEFINITION_ROSTER, ScalarDefinition, decode_scalar_definition_roster, encode_scalar_definition_roster,
};

use crate::file_access;
use crate::native_interface::{INTERFACE_IDENTITY, publish_interface_record_from};
use crate::plan_indices::plan_index;
use crate::plan_modules::{AdmittedProduct, PlanAdmissions, SettledMembers, publish_settled_module_note};
use crate::producer_trace::{enter_producer, finish_producer};
use crate::scalar_store::{
    event_positions, event_reference_kind, event_references, finalized_plan_product, report_scalar_refusal,
    write_report,
};

#[cfg(test)]
thread_local! {
    static MATERIALIZED_SETTLED_EVENTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static PUBLICATION_MEMBER_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Count admitted report members represented as ordinary events with no encoded product.
#[cfg(test)]
pub(crate) fn materialized_settled_events() -> usize {
    MATERIALIZED_SETTLED_EVENTS.with(std::cell::Cell::get)
}

/// Count member visits by publication after test-only event inspection.
#[cfg(test)]
pub(crate) fn publication_member_visits() -> usize {
    PUBLICATION_MEMBER_VISITS.with(std::cell::Cell::get)
}

/// A placed body inventory lends one product at a time in its declared order. Indexed records may supply an owned
/// lease while a resident compilation can lend the exact immutable product it already holds.
pub trait PublicationBodies {
    /// The product is available only while its current publication reader owns the lease.
    type Lease<'a>: Deref<Target = Function>
    where
        Self: 'a;

    /// Count the declared positions without opening their bodies.
    fn len(&self) -> usize;

    /// Whether this publication includes any native callable product.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Lend the native owner at a declared position without opening its body.
    fn name_at(&self, position: usize) -> &str;

    /// Lend the source file that determines this product's module partition.
    fn file_at(&self, position: usize) -> &str;

    /// Whether this declaration can be published as the ordinary synchronous unit entry.
    fn is_unit_entry(&self, position: usize) -> bool;

    /// Open an immutable body at its declared position and return the product to the caller.
    fn open(&self, position: usize) -> Result<Self::Lease<'_>, String>;

    /// Authenticate agreement with the previous positioned product, sharing its existing proof if available.
    fn matches_retained(&self, position: usize, retained: &FunctionSlot) -> Result<bool, String> {
        Ok(*self.open(position)? == **retained)
    }

    /// Keep a resident module's existing slot owners only when they were already available to this request.
    fn retained_slots(&self, _positions: &[usize]) -> Option<Vec<FunctionSlot>> {
        None
    }
}

impl PublicationBodies for [FunctionSlot] {
    type Lease<'a> = &'a Function;

    /// A resident slot is itself the admitted name and placement.
    fn len(&self) -> usize {
        <[FunctionSlot]>::len(self)
    }

    /// Borrow the declaration already held by the positioned product.
    fn name_at(&self, position: usize) -> &str {
        &self[position].name
    }

    /// Lend the authenticated positioned source file.
    fn file_at(&self, position: usize) -> &str {
        &self[position].span.file
    }

    /// The ordinary entry contract is selected from its signature without reading executable blocks.
    fn is_unit_entry(&self, position: usize) -> bool {
        let frame = &self[position];
        frame.parameters.is_empty() && frame.return_type == PlanType::Unit && !frame.is_async
    }

    /// Lend the selected product without allocating or cloning its executable.
    fn open(&self, position: usize) -> Result<Self::Lease<'_>, String> {
        self.get(position)
            .map(|function| &**function)
            .ok_or_else(|| "native publication position has no admitted product".to_owned())
    }

    /// A reused resident slot shares the same allocation, so agreement needs no executable comparison.
    fn matches_retained(&self, position: usize, retained: &FunctionSlot) -> Result<bool, String> {
        Ok(&self[position] == retained)
    }

    /// Retain the same immutable resident products when the selected report can reuse them later.
    fn retained_slots(&self, positions: &[usize]) -> Option<Vec<FunctionSlot>> {
        Some(positions.iter().map(|&position| self[position].clone()).collect())
    }
}

/// Publish loss-checked plan output and a reusable ordinary-entry binding before native compilation.
pub fn publish_plan_records(
    plan: &Plan,
    products: &str,
    report: &str,
    admissions: &PlanAdmissions,
) -> Result<PublishedPlanAdmissions, String> {
    publish_records_from_bodies(plan, &plan.functions[..], products, report, admissions, Some(products))
}

/// Bind record events and native definitions to a stable roster before reading their executable products.
pub(crate) fn publish_records_from_bodies(
    plan: &Plan,
    bodies: &(impl PublicationBodies + ?Sized),
    products: &str,
    report: &str,
    admissions: &PlanAdmissions,
    cache: Option<&str>,
) -> Result<PublishedPlanAdmissions, String> {
    let report_path = Path::new(report);
    let (scalar, mut scalar_products) = scalar_events(report_path)?;
    let admission_output = cache.map_or_else(
        || report_path.join("admissions"),
        |directory| Path::new(directory).join("admissions"),
    );
    let publication = append_admitted_events(
        scalar,
        products,
        report_path,
        &admission_output,
        bodies.len(),
        admissions,
    )?;
    #[cfg(test)]
    MATERIALIZED_SETTLED_EVENTS.with(|count| {
        count.set(
            publication
                .members()
                .filter_map(|member| match member {
                    PublicationMember::Admitted { event, .. } => event,
                    PublicationMember::Scalar(_) => None,
                })
                .filter(|capture| capture.event.admitted && capture.product.0.as_bytes().is_empty())
                .count(),
        );
    });
    #[cfg(test)]
    PUBLICATION_MEMBER_VISITS.with(|visits| visits.set(0));
    let (members, carrier_inputs) = publication.index_members();
    // Keyed declarations keep their own finalized products. A report can name additional generated functions that
    // lack a graph body witness, but their native definitions do not make those functions individual graph products.
    let covers_all_functions = publication.scalar.len() + publication.settled.len() == bodies.len();
    let mut carried = HashSet::new();
    finalize_plan_products(
        bodies,
        &plan.enums,
        cache,
        report_path,
        &members,
        covers_all_functions,
        &mut carried,
        &mut scalar_products,
    )?;
    publish_native_definitions(
        bodies,
        &plan.externals,
        report_path,
        &carrier_inputs,
        &members,
        scalar_products,
    )?;
    let unwitnessed = (0..bodies.len())
        .map(|position| bodies.name_at(position))
        .filter(|name| !members.contains_key(name) && !carried.contains(*name));
    let complete = report_unwitnessed_functions(report, unwitnessed)?;
    let staged = admissions.staged(Path::new(products))?;
    if publish_interface_record_from(plan, bodies, report_path, Some(staged))? && complete {
        match ordinary_entry(&plan.programs, bodies) {
            Ok(main) => {
                if let Some(selected) = members.get(main.as_str()).and_then(|member| *member) {
                    publish_entry_record(plan, products, report_path, &main, selected.entry(), cache.is_some())?;
                } else {
                    report_scalar_refusal(
                        Some(report),
                        INTERFACE_IDENTITY,
                        &main,
                        "plan-function(entry) requires an independent main witness",
                    )?;
                }
            }
            Err(refusal) => report_scalar_refusal(Some(report), INTERFACE_IDENTITY, "main", &refusal)?,
        }
    }
    let scalar_definitions = publication
        .scalar
        .iter()
        .filter(|member| member.carries_frames)
        .map(|member| (member.function.as_str(), member.key.as_str()));
    write_report(
        &report_path.join(SCALAR_DEFINITION_ROSTER),
        &encode_scalar_definition_roster(scalar_definitions)?,
    )?;
    Ok(publication.compact)
}

/// Compact notes and native definition inputs published from the same authenticated module admissions.
pub struct PublishedPlanAdmissions {
    /// The note set a separate rustc process must authenticate against its independent selection.
    pub pin: Option<CompactAdmissionPin>,
    /// The already authenticated inputs for rustc running in the lowering process.
    pub definitions: Vec<AdmittedDefinition>,
}

/// Open one selected unit's scalar definition addresses before authenticating the individual event products.
pub fn read_native_definition_events(
    report: &Path,
) -> Result<impl Iterator<Item = Result<AdmittedDefinition, String>> + '_, String> {
    let path = report.join(SCALAR_DEFINITION_ROSTER);
    let roster = match std::fs::read(&path) {
        Ok(bytes) => decode_scalar_definition_roster(&bytes)
            .map_err(|error| format!("cannot decode {}: {error}", path.display()))?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(format!("cannot read {}: {error}", path.display())),
    };
    Ok(roster
        .into_iter()
        .map(move |member| read_native_definition_event(report, member)))
}

/// Authenticate the roster address and its original keyed product before exposing a native query input.
fn read_native_definition_event(report: &Path, member: ScalarDefinition) -> Result<AdmittedDefinition, String> {
    let path = report.join(format!("{}.event", member.key));
    let bytes = file_access::read_file(&path)?;
    let (event, product) =
        take_lowering_event(bytes).map_err(|error| format!("cannot decode {}: {error}", path.display()))?;
    if !event.role.is_empty() || event.function != member.function || event.key != member.key {
        return Err(format!(
            "scalar definition roster does not match the event at {}",
            path.display()
        ));
    }
    let (record, function) = open_plan_function_record(&product)
        .map_err(|error| format!("cannot decode native function product for {}: {error}", event.function))?;
    let key = semantic_digest(&record.inputs)
        .map_err(|error| format!("cannot fingerprint native function inputs: {error}"))?;
    if key.strip_prefix("sha256:") != Some(event.key.as_str()) {
        return Err(format!("native function event key differs for {}", event.function));
    }
    let digest = plan_function_digest(function.0.as_bytes(), &record.requests)
        .map_err(|error| format!("cannot fingerprint native function product: {error}"))?;
    if digest != record.digest {
        return Err(format!("native function product digest differs for {}", event.function));
    }
    Ok(AdmittedDefinition {
        function: event.function,
        identity: event.identity,
        key: event.key,
        digest: record.digest,
    })
}

/// Write the unit's ordinary entry record and its lowering event, reusing a record already placed under the same
/// key.
fn publish_entry_record(
    plan: &Plan,
    products: &str,
    report_path: &Path,
    main: &str,
    selected: EntryWitness<'_>,
    keep_cache: bool,
) -> Result<(), String> {
    let generation = file_access::read_text(Path::new(products).join("producer-profile"))?;
    let selection = if plan.programs.is_empty() {
        "implicit-main"
    } else {
        "selected-main"
    };
    let inputs: Vec<String> = ["incan.plan-entry/2", &generation, main, selection, selected.key]
        .iter()
        .map(|input| (*input).to_owned())
        .collect();
    let key = semantic_digest(&inputs)
        .map_err(|error| error.to_string())?
        .replace("sha256:", "");
    let path = Path::new(products).join(format!("{key}.incnentry"));
    let reused = path.is_file();
    let value = if reused {
        let value = file_access::read_file(&path)?;
        verify_entry_record(&value, main, &inputs)?;
        value
    } else {
        let entry_attempt = enter_producer("compiler", "plan-function", selected.identity, "entry");
        let value = encode_entry_record(main, &inputs)?;
        finish_producer(entry_attempt, "produced");
        if keep_cache {
            file_access::write_file(&path, &value)?;
        }
        value
    };
    let entry = LoweringEvent {
        identity: selected.identity.to_owned(),
        key: key.clone(),
        function: "entry".into(),
        role: "entry".into(),
        module: selected.module.to_owned(),
        demand: selected.key.to_owned(),
        product: value,
        reused,
        ..LoweringEvent::default()
    };
    write_report(
        &report_path.join(format!("{key}.event")),
        &encode_lowering_event(&entry)?,
    )
}

/// Name a native input for every plan function no event names, so native incremental reuse can track every definition
/// in a unit that publishes no whole-unit interface: a helper frame by the key of the product that carries it, any
/// other function by the digest of its own plan. Each also names the unit's external declarations, which a native body
/// reads beside its own record. A unit whose every function has an event names none.
fn publish_native_definitions<'a>(
    functions: &(impl PublicationBodies + ?Sized),
    externals: &[ExternalFunction],
    report: &Path,
    carrier_inputs: &[PublicationMember<'a>],
    members: &PublicationIndex<'a>,
    mut scalar_products: Vec<ScalarPayload>,
) -> Result<(), String> {
    // Each helper frame by the key and product digest of the function that carries it.
    let mut carriers: HashMap<String, (String, String)> = HashMap::new();
    for &member in carrier_inputs {
        let finalized;
        let (key, frames, digest) = match member {
            PublicationMember::Admitted { product, .. } => (&product.key, &product.helpers, &product.digest),
            PublicationMember::Scalar(scalar) => {
                finalized = std::mem::take(&mut scalar_products[scalar.index]).witness()?;
                (&scalar.key, &finalized.frames, &finalized.digest)
            }
        };
        for frame in frames.iter() {
            carriers
                .entry(frame.clone())
                .or_insert_with(|| (key.to_owned(), digest.to_string()));
        }
    }
    let externals = semantic_digest(&format!("{externals:?}")).map_err(|error| error.to_string())?;
    let mut definitions = Vec::new();
    for position in 0..functions.len() {
        let name = functions.name_at(position);
        if members.contains_key(name) {
            continue;
        }
        let (key, content) = match carriers.get(name) {
            Some((carrier, digest)) => (
                carrier.clone(),
                vec![
                    "carried-frame".to_owned(),
                    carrier.clone(),
                    digest.clone(),
                    name.to_owned(),
                ],
            ),
            None => {
                let function = functions.open(position)?;
                (
                    "content".to_owned(),
                    vec!["plan-function".to_owned(), format!("{:?}", function.deref())],
                )
            }
        };
        let digest =
            semantic_digest(&[content, vec![externals.clone()]].concat()).map_err(|error| error.to_string())?;
        definitions.push(AdmittedDefinition {
            function: name.to_owned(),
            identity: name.to_owned(),
            key,
            digest,
        });
    }
    let listed = report.join(NATIVE_DEFINITIONS);
    if !definitions.is_empty() {
        file_access::write_file(&listed, &encode_admitted_definitions(&definitions)?)?;
    } else if listed.is_file() {
        file_access::remove_file(&listed)?;
    }
    Ok(())
}

/// Report functions that neither have a product nor are witnessed as a helper inside another function's product.
fn report_unwitnessed_functions<'a>(
    report: &str,
    mut functions: impl Iterator<Item = &'a str>,
) -> Result<bool, String> {
    let Some(first) = functions.next() else {
        return Ok(true);
    };
    if !has_scalar_refusal(Path::new(report))? {
        for function in std::iter::once(first).chain(functions) {
            report_scalar_refusal(
                Some(report),
                function,
                function,
                "generated function has no graph body witness",
            )?;
        }
    }
    Ok(false)
}

/// Make each keyed product byte-identical to its whole-plan function, relocated to the declaration's position.
///
/// Lowering captures a product before unit-level runtime resolution rewrites its calls. A fresh product therefore
/// retains the final function under the same inputs, and its event carries the replaced bytes to Bakery admission. A
/// reused product must already be final. A declaration without a product stays ordinary. `carried` receives the
/// names of the helper frames inside the products.
///
/// For a complete graph publication, verify each admitted function at the selected positions against the assembled
/// plan. Otherwise validate the borrowed positions and name the helper frames the admitted product carries.
fn finalize_plan_products<'a>(
    functions: &(impl PublicationBodies + ?Sized),
    enums: &[EnumDeclaration],
    cache: Option<&str>,
    report: &Path,
    members: &PublicationIndex<'a>,
    publishable: bool,
    carried: &mut HashSet<String>,
    scalar_products: &mut [ScalarPayload],
) -> Result<(), String> {
    let mut functions_by_name = HashMap::new();
    for position in 0..functions.len() {
        functions_by_name.entry(functions.name_at(position)).or_insert(position);
    }
    let mut finalizer = BodyRecordFinalizer {
        enums,
        cache,
        report,
        members,
        publishable,
        carried,
        scalar_products,
        functions_by_name,
        functions,
        base: carrier_base(enums),
    };
    (0..functions.len()).try_for_each(|position| finalizer.publish(position))
}

/// Common publication inputs and witnesses for publishing each selected product in declaration order.
struct BodyRecordFinalizer<'a, 'evidence, Bodies: ?Sized> {
    enums: &'a [EnumDeclaration],
    cache: Option<&'a str>,
    report: &'a Path,
    members: &'a PublicationIndex<'evidence>,
    publishable: bool,
    carried: &'a mut HashSet<String>,
    scalar_products: &'a mut [ScalarPayload],
    /// Checked helper links reuse the producer's first declaration by exact symbol.
    functions_by_name: HashMap<&'a str, usize>,
    functions: &'a Bodies,
    base: usize,
}

impl<Bodies: PublicationBodies + ?Sized> BodyRecordFinalizer<'_, '_, Bodies> {
    /// Settle one scalar or admitted function against its current positioned product and declaration tables.
    fn publish(&mut self, position: usize) -> Result<(), String> {
        let name = self.functions.name_at(position);
        let Some(slot) = self.members.get(name).copied() else {
            if self.publishable {
                return Err("native-interface has an unwitnessed plan-function member".into());
            }
            return Ok(());
        };
        let Some(member) = slot else {
            return Err(format!(
                "native-interface has an ambiguous plan-function member {}",
                name
            ));
        };
        match member {
            PublicationMember::Admitted {
                function: row,
                product,
                event,
                ..
            } => {
                let decoded_names;
                let names = if self.publishable {
                    let function = self.functions.open(position)?;
                    let event = event.ok_or("complete native interface has no selected product event")?;
                    let resolved = plan_positions(self.enums, self.base, &event_references(&event.event)?)?;
                    let (record, captured) = open_plan_function_record(&event.product)?;
                    if record.digest != product.digest {
                        return Err("admitted plan function digest differs from its settled product".into());
                    }
                    let positions = WirePositions::new(incan_mir_plan_native::PositionChange::PlaceAt(
                        event_positions(&event.event).into(),
                        String::new(),
                        0,
                        function.span.file.to_string(),
                        function.span.line,
                    ));
                    let positioned = place_mapped_product_record(&captured, &positions)?;
                    decoded_names = positioned.verify_function(&resolved, &function)?;
                    &decoded_names
                } else {
                    check_borrowed_positions(self.enums, self.base, &row.references)?;
                    &product.helpers
                };
                for name in names {
                    if !self.functions_by_name.contains_key(name.as_str()) {
                        return Err(format!(
                            "plan-function frame {name} is missing from the whole-program plan"
                        ));
                    }
                    self.carried.insert(name.clone());
                }
            }
            PublicationMember::Scalar(scalar) => {
                let payload = &mut self.scalar_products[scalar.index];
                let ScalarPayload::Pending(event) = std::mem::take(payload) else {
                    return Err(format!("native plan repeats function {name}"));
                };
                let function = self.functions.open(position)?;
                let witness = finalize_scalar_event(
                    self.enums,
                    self.base,
                    self.cache,
                    self.report,
                    scalar,
                    event,
                    &function,
                    &self.functions_by_name,
                    self.functions,
                )?;
                self.carried.extend(witness.frames.iter().cloned());
                *payload = ScalarPayload::Finalized(witness);
            }
        }
        Ok(())
    }
}

/// Require incomplete native-interface publication to carry an explicit scalar-record refusal.
fn has_scalar_refusal(report: &Path) -> Result<bool, String> {
    for path in file_access::read_dir(report)? {
        if path.is_file() && path.to_string_lossy().ends_with(".refusal") {
            decode_lowering_refusal(&file_access::read_file(&path)?)?;
            return Ok(true);
        }
    }
    Ok(false)
}

/// Select the same standalone synchronous unit main admitted by existing lowering; other entry roles refuse.
fn ordinary_entry(programs: &[String], bodies: &(impl PublicationBodies + ?Sized)) -> Result<String, String> {
    if !programs.is_empty() && programs != ["main"] {
        return Err("plan-function(entry) refuses a non-standalone program selection".into());
    }
    let Some(position) = (0..bodies.len()).find(|&position| bodies.name_at(position) == "main") else {
        return Err("plan-function(entry) has no standalone main".into());
    };
    if !bodies.is_unit_entry(position) {
        return Err("plan-function(entry) currently requires a synchronous unit main".into());
    }
    Ok(bodies.name_at(position).to_owned())
}

/// One scalar member's report metadata and its index in the disjoint payload table.
struct ScalarMember {
    index: usize,
    function: String,
    identity: String,
    key: String,
    module: String,
    carries_frames: bool,
}

/// The few parts of a function event the ordinary entry record binds.
struct EntryWitness<'a> {
    identity: &'a str,
    key: &'a str,
    module: &'a str,
}

/// The helper frames bound to the original product's digest, used after removal of its payload.
struct ScalarWitness {
    frames: Vec<String>,
    digest: String,
}

impl ScalarWitness {
    /// Decode the original product once for its helper names and their native definition evidence.
    fn read(product: &MappedView) -> Result<Self, String> {
        let (record, function) = open_plan_function_record(product)?;
        let placed = place_mapped_product_record(&function, &WirePositions::preserve())?;
        Ok(Self {
            frames: placed.frame_names().map(str::to_owned).collect(),
            digest: record.digest,
        })
    }
}

/// One immutable report event and the bounded mapped field holding its product.
struct EventCapture {
    event: LoweringEvent,
    product: MappedView,
}

/// One scalar row pending a whole-plan lookup, or its witness after consuming the original payload.
#[derive(Default)]
enum ScalarPayload {
    /// The event's contents after moving its membership and entry fields out to the index.
    Pending(EventCapture),
    Finalized(ScalarWitness),
    #[default]
    Consumed,
}

impl ScalarPayload {
    /// Read carrier evidence from an event with no active plan member, or use the evidence finalization read.
    fn witness(self) -> Result<ScalarWitness, String> {
        match self {
            Self::Pending(capture) => ScalarWitness::read(&capture.product),
            Self::Finalized(witness) => Ok(witness),
            Self::Consumed => Err("native definitions have no scalar product witness".into()),
        }
    }
}

/// Index the request's scalar rows in key order while their products lend immutable, disk-backed ranges.
/// Writers publish replacements through a new inode. The join drops each spent range in declaration order.
fn scalar_events(report: &Path) -> Result<(Vec<ScalarMember>, Vec<ScalarPayload>), String> {
    let mut paths = file_access::read_dir(report)?;
    paths.sort_by_key(|path| path.to_string_lossy().into_owned());
    let mut members = Vec::new();
    let mut payloads = Vec::new();
    for path in paths {
        if !path.to_string_lossy().ends_with(".event") {
            continue;
        }
        let name = path.to_str().ok_or("scalar report event has no UTF-8 path")?;
        let backing = map_immutable_file(&name.to_owned()).map_err(|error| format!("cannot map {name}: {error}"))?;
        let view = complete_view(&backing).ok_or("scalar report event has no complete view")?;
        let (mut event, product) = open_lowering_event(&view)?;
        members.push(ScalarMember {
            index: payloads.len(),
            function: std::mem::take(&mut event.function),
            identity: std::mem::take(&mut event.identity),
            key: std::mem::take(&mut event.key),
            module: std::mem::take(&mut event.module),
            carries_frames: event.role != "entry",
        });
        payloads.push(ScalarPayload::Pending(EventCapture { event, product }));
    }
    Ok((members, payloads))
}

/// Keep the final native function under the original producer inputs. A fresh product can be updated after runtime
/// resolution rewrites its calls, while a reused product must already match the whole plan.
#[allow(clippy::too_many_arguments)]
fn finalize_scalar_event(
    enums: &[EnumDeclaration],
    base: usize,
    cache: Option<&str>,
    report: &Path,
    member: &ScalarMember,
    capture: EventCapture,
    function: &Function,
    functions_by_name: &HashMap<&str, usize>,
    functions: &(impl PublicationBodies + ?Sized),
) -> Result<ScalarWitness, String> {
    let EventCapture { mut event, product } = capture;
    if event.admitted {
        return Err(format!(
            "admitted plan function {} has no product evidence",
            member.function
        ));
    }
    let references = plan_positions(enums, base, &event_references(&event)?)?;
    let nodes = event_positions(&event);
    let attempt = enter_producer("compiler", "plan-function-finalize", &member.identity, &member.key);
    let last = finalized_plan_product(
        cache,
        &member.key,
        function,
        event.reused,
        references,
        &nodes,
        &product,
        |names| {
            names
                .iter()
                .map(|name| {
                    let &index = functions_by_name
                        .get(name.as_str())
                        .ok_or_else(|| format!("plan-function frame {name} is missing from the whole-program plan"))?;
                    functions.open(index)
                })
                .collect()
        },
    )?;
    finish_producer(attempt, "produced");
    drop(product);
    if let Some(replacement) = last.replacement {
        event.product = replacement;
        if let Some(order) = last.reference_order {
            event.references = order
                .into_iter()
                .map(|position| event.references[position].clone())
                .collect();
        }
        event.identity = member.identity.clone();
        event.key = member.key.clone();
        event.function = member.function.clone();
        event.module = member.module.clone();
        write_report(
            &report.join(format!("{}.event", event.key)),
            &encode_lowering_event(&event)?,
        )?;
    }
    Ok(ScalarWitness {
        frames: last.frames,
        digest: last.captured_digest,
    })
}

/// Name each carrier a product reported at its lowering position by its place in the published plan.
///
/// Publication appended the carriers, in their lowering order, after the source enums; only a carrier records the
/// checked type it lays out, so the first enum that does is the first carrier.
fn carrier_base(enums: &[EnumDeclaration]) -> usize {
    enums
        .iter()
        .position(|declaration| declaration.semantic_key.is_some())
        .unwrap_or(enums.len())
}

/// Resolve product-local carrier ordinals against the whole unit's declared table.
fn plan_positions(
    enums: &[EnumDeclaration],
    base: usize,
    references: &[NominalReference],
) -> Result<Vec<NominalReference>, String> {
    let mut placed = Vec::with_capacity(references.len());
    for reference in references {
        let index = plan_position(enums, base, reference.kind, reference.index, &reference.name)?;
        placed.push(NominalReference {
            kind: reference.kind,
            index,
            name: reference.name.clone(),
        });
    }
    Ok(placed)
}

/// Validate settled references in the original order. Every kind is checked before any position can refuse.
fn check_borrowed_positions(
    enums: &[EnumDeclaration],
    base: usize,
    references: &[EventReference],
) -> Result<(), String> {
    for reference in references {
        event_reference_kind(&reference.kind)?;
    }
    for reference in references {
        if reference.kind == NominalKind::Enum.value() {
            plan_position(enums, base, NominalKind::Enum, reference.index, &reference.name)?;
        }
    }
    Ok(())
}

/// Resolve one carrier reference against the current whole-plan enum and verify its name.
fn plan_position(
    enums: &[EnumDeclaration],
    base: usize,
    kind: NominalKind,
    index: i64,
    name: &str,
) -> Result<i64, String> {
    if kind != NominalKind::Enum || !is_carrier_index(index) {
        return Ok(index);
    }
    let position = plan_index(base) + carrier_position(index);
    let declared = usize::try_from(position).ok().and_then(|at| enums.get(at));
    if declared.is_some_and(|declaration| name.is_empty() || declaration.name == name) {
        return Ok(position);
    }
    Err(format!("plan names no carrier {name} at the place a product reported"))
}

/// One settled function's existing evidence and the optional real product event read for a complete interface.
struct SettledEvent<'a> {
    module: &'a str,
    function: &'a AdmittedFunction,
    product: &'a AdmittedProduct,
    page_event: Option<usize>,
}

/// A changed scalar report row or a settled definition with the same ordered publication membership.
#[derive(Clone, Copy)]
enum PublicationMember<'a> {
    Scalar(&'a ScalarMember),
    Admitted {
        module: &'a str,
        function: &'a AdmittedFunction,
        product: &'a AdmittedProduct,
        event: Option<&'a EventCapture>,
    },
}

impl<'a> PublicationMember<'a> {
    /// The whole-program function this member witnesses.
    fn function(self) -> &'a str {
        match self {
            Self::Scalar(scalar) => &scalar.function,
            Self::Admitted { function, .. } => &function.function,
        }
    }

    /// Name the entry supplier from authenticated membership, including a module's compact record.
    fn entry(self) -> EntryWitness<'a> {
        match self {
            Self::Scalar(scalar) => EntryWitness {
                identity: &scalar.identity,
                key: &scalar.key,
                module: &scalar.module,
            },
            Self::Admitted {
                module,
                function,
                product,
                ..
            } => EntryWitness {
                identity: &function.identity,
                key: &product.key,
                module,
            },
        }
    }
}

/// Ordered scalar and admitted members and the independently hashed compact set from the same publication pass.
struct AdmittedPublication<'a> {
    scalar: Vec<ScalarMember>,
    settled: Vec<SettledEvent<'a>>,
    page_events: Vec<EventCapture>,
    compact: PublishedPlanAdmissions,
}

/// Borrowed publication membership. A duplicate name is present but has no unique witness.
type PublicationIndex<'a> = HashMap<&'a str, Option<PublicationMember<'a>>>;

impl AdmittedPublication<'_> {
    /// Collect membership and preserve publication order for products that can supply native helper frames.
    fn index_members(&self) -> (PublicationIndex<'_>, Vec<PublicationMember<'_>>) {
        let mut members = HashMap::new();
        let mut carrier_inputs = Vec::new();
        for member in self.members() {
            members
                .entry(member.function())
                .and_modify(|slot| *slot = None)
                .or_insert(Some(member));
            let can_carry_helpers = match member {
                PublicationMember::Scalar(scalar) => scalar.carries_frames,
                PublicationMember::Admitted { product, .. } => !product.helpers.is_empty(),
            };
            if can_carry_helpers {
                carrier_inputs.push(member);
            }
        }
        (members, carrier_inputs)
    }

    /// The sorted scalar files precede members in their existing module and note order.
    fn members(&self) -> impl Iterator<Item = PublicationMember<'_>> {
        let members = self
            .scalar
            .iter()
            .map(PublicationMember::Scalar)
            .chain(self.settled.iter().map(|settled| PublicationMember::Admitted {
                module: settled.module,
                function: settled.function,
                product: settled.product,
                event: settled.page_event.map(|index| &self.page_events[index]),
            }));
        #[cfg(test)]
        let members = members.inspect(|_| PUBLICATION_MEMBER_VISITS.with(|visits| visits.set(visits.get() + 1)));
        members
    }
}

/// Add settled definitions for functions restored through a module page. When the plan contains functions with no
/// witnessed product, the native publisher needs only the already checked keys, digests and helper names. A possible
/// complete interface still reads the authoritative products and applies their current positions.
fn append_admitted_events<'a>(
    scalar: Vec<ScalarMember>,
    products: &str,
    report: &Path,
    admission_output: &Path,
    functions_in_plan: usize,
    admissions: &'a PlanAdmissions,
) -> Result<AdmittedPublication<'a>, String> {
    let mut reported: HashSet<String> = scalar.iter().map(|member| member.function.clone()).collect();
    let mut definitions = Vec::new();
    let mut restored = Vec::new();
    let mut page_events = Vec::new();
    let mut compact_notes = Vec::new();
    let mut compact_definitions = Vec::new();
    let mut selected_pages = 0;
    let modules = admissions.modules();
    let frames = admissions.staged(Path::new(products))?;
    let candidates = modules.values().try_fold(0usize, |total, module| {
        total
            .checked_add(module.count())
            .ok_or("native admission function count overflows its directory; rebuild the native request")
    })?;
    let available = scalar
        .len()
        .checked_add(candidates)
        .ok_or("native publication function count overflows; rebuild the native request")?;
    let needs_products = functions_in_plan <= available;
    for module in modules.values() {
        let module = module.get()?;
        let SettledMembers {
            note,
            products: settled,
        } = module.members.as_ref();
        let path = frames.module_page(&note.module)?;
        if path.to_string_lossy().ends_with(REPOSITION_MODULE_PAGE) && !note.inspected {
            return Err("inspected module lacks its placement report".into());
        }
        let mut page = None;
        let compact = publish_settled_module_note(admission_output, report, module, &reported)?;
        if let Some(digest) = compact {
            compact_notes.push((note.module.as_str(), digest));
        }
        for (function, product) in note.functions.iter().zip(settled) {
            if reported.contains(&function.function) {
                continue;
            }
            let page_event = if needs_products {
                let page = match &page {
                    Some(page) => page,
                    None => {
                        let selected = frames
                            .publication_page(&path, &note.module)
                            .map_err(|error| format!("cannot read admitted plan module: {error}"))?;
                        selected_pages += 1;
                        page.insert(selected)
                    }
                };
                let (mut event, captured) = page
                    .open(&function.function)
                    .map_err(|error| format!("cannot open admitted plan function {}: {error}", function.function))?;
                if event.key != product.key {
                    return Err("admitted plan function key differs from its settled product".into());
                }
                place_admitted_event(&mut event, &note.module, function)?;
                event.reused = true;
                event.admitted = true;
                let index = page_events.len();
                page_events.push(EventCapture {
                    event,
                    product: captured,
                });
                Some(index)
            } else {
                None
            };
            let definition = product.definition(function);
            if compact.is_some() {
                compact_definitions.push(definition);
            } else {
                definitions.push(definition);
            }
            reported.insert(function.function.clone());
            restored.push(SettledEvent {
                module: &note.module,
                function,
                product,
                page_event,
            });
        }
    }
    let listed = report.join(ADMITTED_DEFINITIONS);
    if !definitions.is_empty() {
        file_access::write_file(&listed, &encode_admitted_definitions(&definitions)?)?;
    } else if listed.is_file() {
        file_access::remove_file(&listed)?;
    }
    if crate::trace_channel::tracing_products() {
        let counts = serde_json::json!({
            "admitted_functions": restored.len(),
            "compact_modules": compact_notes.len(),
            "full_page_selections": selected_pages,
        });
        crate::trace_channel::emit("admitted_plan_publication", "", &counts.to_string());
    }
    Ok(AdmittedPublication {
        scalar,
        settled: restored,
        page_events,
        compact: PublishedPlanAdmissions {
            pin: admissions
                .selection()
                .map(|_| compact_admission_pin(compact_notes))
                .transpose()?,
            definitions: compact_definitions,
        },
    })
}

#[cfg(test)]
mod tests {
    use incan_mir_plan_native::{
        EnumDeclaration, Function, NominalKind, NominalReference, Parameter, Plan, PlanType, carrier_index, source_span,
    };

    use super::{ordinary_entry, plan_positions};

    fn function(name: &str, parameters: Vec<Parameter>, return_type: PlanType) -> Function {
        Function::new(
            name.into(),
            parameters,
            return_type,
            Vec::new(),
            Vec::new(),
            source_span("main.incn", 1, 1),
        )
    }

    fn plan(functions: Vec<Function>) -> Plan {
        let span = source_span("main.incn", 1, 1);
        let enums = ["Color", "Option_i64"]
            .iter()
            .map(|name| EnumDeclaration::new((*name).into(), false, Vec::new(), Vec::new(), span.clone()))
            .collect();
        Plan::new(enums, Vec::new(), functions, Vec::new(), span)
    }

    #[test]
    fn only_a_synchronous_unit_main_is_the_ordinary_entry() {
        let main = || function("main", Vec::new(), PlanType::Unit);
        let select = |plan: &Plan| ordinary_entry(&plan.programs, &plan.functions[..]);
        assert_eq!(
            select(&plan(vec![function("helper", Vec::new(), PlanType::Int), main()])),
            Ok("main".into())
        );
        let mut selected = plan(vec![main()]);
        selected.programs = vec!["main".into()];
        assert!(select(&selected).is_ok());
        selected.programs = vec!["serve".into()];
        assert!(select(&selected).is_err());
        assert!(select(&plan(vec![function("main", Vec::new(), PlanType::Int)])).is_err());
        let mut asynchronous = main();
        asynchronous.is_async = true;
        assert!(select(&plan(vec![asynchronous])).is_err());
        assert!(select(&plan(vec![function("helper", Vec::new(), PlanType::Unit)])).is_err());
    }

    /// Resolve carrier ordinals using only the final enum declaration table of the unit.
    #[test]
    fn a_product_carrier_takes_its_place_after_the_source_enums() {
        let whole = plan(Vec::new());
        let reference = |kind: NominalKind, index: i64, name: &str| NominalReference {
            kind,
            index,
            name: name.into(),
        };
        let placed = plan_positions(
            &whole.enums,
            1,
            &[
                reference(NominalKind::Enum, carrier_index(0), "Option_i64"),
                reference(NominalKind::Enum, 0, "Color"),
                reference(NominalKind::Model, carrier_index(0), "Point"),
            ],
        );
        assert_eq!(
            placed,
            Ok(vec![
                reference(NominalKind::Enum, 1, "Option_i64"),
                reference(NominalKind::Enum, 0, "Color"),
                reference(NominalKind::Model, carrier_index(0), "Point"),
            ])
        );
        assert!(
            plan_positions(
                &whole.enums,
                1,
                &[reference(NominalKind::Enum, carrier_index(0), "Option_str")]
            )
            .is_err()
        );
        assert!(plan_positions(&whole.enums, 1, &[reference(NominalKind::Enum, carrier_index(1), "")]).is_err());
        assert_eq!(
            plan_positions(&whole.enums, 1, &[reference(NominalKind::Enum, carrier_index(0), "")]),
            Ok(vec![reference(NominalKind::Enum, 1, "")])
        );
    }
}
