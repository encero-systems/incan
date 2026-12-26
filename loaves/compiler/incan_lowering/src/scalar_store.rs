//! Read and atomically retain native plan products under their producer's complete input witnesses.
//!
//! A product is one `<digest>.incnfunction` file in the request's product directory, named by the semantic digest of
//! its complete producer inputs. A records request also reports each product's event, or why a frame has none, in its
//! report directory for Bakery admission; an ordinary keyed request reports nothing.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use incan_mir_plan_native::{
    EventPosition, EventReference, ExternalFunction, Function, FunctionSlot, LoweringEvent, LoweringRefusal,
    NominalKind, NominalReference, PlacedRecord, PlanFunctionRecord, PositionChange, ProductNominal,
    RestoreApplicability, RestoredSlot, SourceSpan, UnitNominals, WirePositions, borrowed_product_nominals,
    decode_plan_function_record, decode_product_parts, encode_borrowed_product, encode_evaluated_lowering_refusal,
    encode_lowering_event, encode_lowering_refusal, encode_plan_function_record, encode_product,
    open_plan_function_record, place_mapped_product_record, place_product_record, plan_function_digest,
    resolve_nominals, take_lowering_event, unresolved_nominal,
};
use incan_semantics_core::body_ir::BodyIrModule;
use incan_semantics_core::semantic_digest::semantic_digest;
use internal_models_bindings::MappedView;

use crate::file_access;
use crate::plan_indices::plan_index;
use crate::plan_modules::SelectedPlanEvent;
use crate::plan_product_inputs::ProductInputs;
use crate::producer_trace::{enter_producer, finish_producer};
use crate::record_positions::{
    index_positions, indexed_product, place_positions, positioned_product, relocate_product,
};
use crate::resident_products::resident_placed;
use crate::runtime_calls::sealed_runtime_path;
use crate::trace_channel::emit;

/// A record whose key is its checked meaning; its spans name Body IR nodes by ordinal through a request-local position
/// map.
pub const RECORD_FUNCTION: &str = "incan.record-function/8";

/// The first input of an ordinary keyed product.
const SCALAR_FUNCTION: &str = "incan.scalar-function/10";

/// A restored product: its function, runtime demand, resolved declarations, helper frames and its still-encoded
/// generic instance requests.
pub type RetainedProduct = (
    Function,
    Vec<ExternalFunction>,
    Vec<NominalReference>,
    Vec<Function>,
    Vec<Vec<u8>>,
);

/// One verified member of a selected Plan page and its native publication evidence.
pub(crate) struct RetainedModuleScalar {
    /// Relative node coordinates agree with the selected event.
    pub(crate) coordinates_match: bool,
    pub(crate) event: LoweringEvent,
    /// Digest of the checked function product and its encoded generic requests.
    pub(crate) digest: String,
    pub(crate) product: RetainedProduct,
    /// The record inside the page, which the product was read from.
    pub(crate) record: MappedView,
}

/// Bind a native product to its checked body, consumed signatures, physical frame and diagnostic provenance.
pub fn scalar_inputs(body: &str, name: &str, span: &SourceSpan, overflow_checks: bool, reads: &str) -> Vec<String> {
    vec![
        SCALAR_FUNCTION.to_owned(),
        body.to_owned(),
        name.to_owned(),
        span.file.to_string(),
        span.line.to_string(),
        span.column.to_string(),
        overflow_checks.to_string(),
        reads.to_owned(),
    ]
}

/// Key a record by its checked meaning and its Body IR node count; node positions are a separate map.
///
/// The count keeps a position map aligned with the nodes it was captured from, as when a docstring adds a node the
/// meaning digest leaves out.
pub fn record_scalar_inputs(
    body: &str,
    name: &str,
    span: &SourceSpan,
    overflow: bool,
    reads: &str,
    nodes: usize,
) -> Vec<String> {
    vec![
        RECORD_FUNCTION.to_owned(),
        body.to_owned(),
        name.to_owned(),
        span.file.to_string(),
        overflow.to_string(),
        reads.to_owned(),
        nodes.to_string(),
    ]
}

/// The exact bytes admitted and restored for a keyed product. The report can consume this capture without rereading
/// its shared source file. The placed value shares native storage with the restoration operation.
pub(crate) struct KeyedCapture<'a> {
    directory: &'a str,
    inputs: &'a [String],
    key: String,
    encoded: Vec<u8>,
    placed: PlacedRecord,
}

impl KeyedCapture<'_> {
    /// Lend the record that the product was read from.
    pub(crate) fn encoded(&self) -> &[u8] {
        &self.encoded
    }
}

/// Read, verify and restore a keyed function once, returning its exact capture or the first failed condition.
pub(crate) fn restore_keyed_product<'a>(
    directory: &'a str,
    inputs: &'a [String],
    unit: &UnitNominals,
    linked: &BTreeSet<String>,
    runtime_scope: Option<&BodyIrModule>,
    span: Option<&SourceSpan>,
    positions: &[(i64, i64)],
) -> Result<(RetainedProduct, KeyedCapture<'a>), Cow<'static, str>> {
    let key = scalar_key(inputs).map_err(|_| "its inputs have no product key")?;
    let encoded =
        std::fs::read(scalar_path_for_key(directory, &key)).map_err(|_| "no product is stored under its key")?;
    let (placed, requests) = record_payload(&encoded, inputs, span, positions)?;
    let resolved = resolve_nominals(placed.nominals(), unit).ok_or_else(|| {
        unresolved_nominal(placed.nominals(), unit).unwrap_or("a declaration it names does not resolve")
    })?;
    let (function, runtime, frames) = restore_scalar_product(&placed, &resolved, linked, runtime_scope)?;
    Ok((
        (function, runtime, resolved, frames, requests),
        KeyedCapture {
            directory,
            inputs,
            key,
            encoded,
            placed,
        },
    ))
}

/// Restore a keyed test fixture without keeping publication evidence.
#[cfg(test)]
pub fn retained_scalar(
    directory: &str,
    inputs: &[String],
    unit: &UnitNominals,
    linked: &BTreeSet<String>,
    runtime_scope: Option<&BodyIrModule>,
    span: Option<&SourceSpan>,
    positions: &[(i64, i64)],
) -> Option<RetainedProduct> {
    restore_keyed_product(directory, inputs, unit, linked, runtime_scope, span, positions)
        .ok()
        .map(|(product, _)| product)
}

/// Restore the same keyed product directly from a selected module event. The authenticated page already owns its
/// record bytes, so it can lend the indexed function without publishing or rereading a scalar file.
pub(crate) fn retained_module_scalar(
    event: &SelectedPlanEvent<'_>,
    inputs: &ProductInputs<'_>,
    unit: &UnitNominals,
    linked: &BTreeSet<String>,
    runtime_scope: &BodyIrModule,
) -> Option<RetainedModuleScalar> {
    let payload = place_selected_payload(event, &inputs.span, Some(&inputs.positions), |stored, _| {
        if stored != inputs.key.as_slice() {
            return Err("its page product has other key inputs");
        }
        Ok(())
    })
    .ok()?;
    let resolved = resolve_nominals(payload.placed.nominals(), unit)?;
    let (function, runtime, frames) =
        restore_scalar_product(&payload.placed, &resolved, linked, Some(runtime_scope)).ok()?;
    Some(RetainedModuleScalar {
        event: payload.event,
        digest: payload.digest,
        coordinates_match: payload.coordinates_match,
        product: (function, runtime, resolved, frames, payload.requests),
        record: payload.record,
    })
}

/// Publish a loss-checked native function without changing compilation's verdict.
///
/// 1. Encode and authenticate every function field and named declaration against its producer inputs.
/// 2. Write a complete temporary record and atomically replace its destination.
#[allow(clippy::too_many_arguments)]
#[cfg(test)]
pub fn retain_scalar(
    directory: &str,
    inputs: &[String],
    function: &Function,
    runtime: &[ExternalFunction],
    nominals: &[ProductNominal],
    positions: &[(i64, i64)],
    frames: &[Function],
    requests: &[Vec<u8>],
) -> Result<(), String> {
    // 1. Records mode must preserve an unsupported native shape as an explicit producer refusal.
    let encoded = encoded_record(inputs, function, runtime, nominals, positions, frames.iter(), requests)?;
    // 2. The request-local transport is required input to Bakery publication, so failed writes refuse the producer.
    publish_record(directory, inputs, &encoded)
}

/// One product event a records request reports: the product's directory and inputs, the owner's identity, the native
/// function name, whether the product was reused, its runtime demand, the declaration positions its ordinals resolved
/// to, its Body IR node positions and the module an ordinary frame declares.
pub struct ProductEvent<'a> {
    pub products: &'a str,
    pub inputs: &'a [String],
    pub identity: &'a str,
    pub function: &'a str,
    pub reused: bool,
    pub runtime: usize,
    pub references: &'a [NominalReference],
    pub positions: &'a [(i64, i64)],
    pub module: &'a str,
}

/// Publish one bounded product event for Bakery admission; records mode refuses incomplete transport.
#[cfg(test)]
pub fn report_scalar(directory: Option<&str>, event: &ProductEvent<'_>) -> Result<(), String> {
    let Some(directory) = directory else {
        return Ok(());
    };
    let key = scalar_key(event.inputs)?;
    let encoded = std::fs::read(scalar_path_for_key(event.products, &key))
        .map_err(|error| format!("cannot read plan-function product {error}"))?;
    if !valid_record(&encoded, event.inputs) {
        return Err("plan-function product failed its lowering codec round trip".into());
    }
    report_keyed_product(directory, event, key, encoded)
}

/// Validate and publish a freshly encoded product through the receipt's writable report.
pub(crate) fn report_scalar_product(directory: &str, event: &ProductEvent<'_>, encoded: Vec<u8>) -> Result<(), String> {
    if !valid_record(&encoded, event.inputs) {
        return Err("plan-function product failed its lowering codec round trip".into());
    }
    report_keyed_product(directory, event, scalar_key(event.inputs)?, encoded)
}

/// Publish the already authenticated capture after proving its native product restores at its own stored ordinals.
pub(crate) fn report_retained_scalar(
    directory: Option<&str>,
    event: &ProductEvent<'_>,
    capture: KeyedCapture<'_>,
) -> Result<(), String> {
    let Some(directory) = directory else { return Ok(()) };
    if capture.directory != event.products
        || capture.inputs != event.inputs
        || !capture.placed.restores_at_own_ordinals()
    {
        return Err("plan-function product failed its lowering codec round trip".into());
    }
    report_keyed_product(directory, event, capture.key, capture.encoded)
}

/// Publish the one authenticated capture under its scalar key, preserving an earlier evaluation in this request.
fn report_keyed_product(
    directory: &str,
    event: &ProductEvent<'_>,
    key: String,
    encoded: Vec<u8>,
) -> Result<(), String> {
    let path = Path::new(directory).join(format!("{key}.event"));
    let mut reused = event.reused;
    // Oven empties this report for each compiler request. A runtime retry can read a product this request just
    // produced before its final native function existed. Keep that first production verdict while recording the
    // current nominal ordinals and positions. Other products still require exact equality.
    if event.reused && path.is_file() {
        let (prior, prior_product) = take_lowering_event(file_access::read_file(&path)?)?;
        if prior.key == key
            && prior.module == event.module
            && prior.identity == event.identity
            && prior.function == event.function
            && prior_product.0.as_bytes() == encoded
            && !prior.admitted
        {
            reused = prior.reused;
        }
    }
    let record = LoweringEvent {
        module: event.module.to_owned(),
        identity: event.identity.to_owned(),
        key,
        function: event.function.to_owned(),
        product: encoded,
        reused,
        runtime_requirements: plan_index(event.runtime),
        references: event.references.iter().map(event_reference).collect(),
        positions: event_nodes(event.positions),
        ..LoweringEvent::default()
    };
    write_report(&path, &encode_lowering_event(&record)?)
}

/// Retain an explicit record refusal without changing the ordinary lowering verdict; only a records request has one.
pub fn report_scalar_refusal(
    directory: Option<&str>,
    identity: &str,
    function: &str,
    refusal: &str,
) -> Result<(), String> {
    write_scalar_refusal(directory, identity, function, refusal, None)
}

/// Preserve the product key when an ordinary witnessed evaluation cannot be retained.
pub fn report_evaluated_scalar_refusal(
    directory: Option<&str>,
    identity: &str,
    function: &str,
    refusal: &str,
    inputs: &[String],
) -> Result<(), String> {
    write_scalar_refusal(directory, identity, function, refusal, Some(inputs))
}

/// Write one refusal record and preserve its scalar key when the evaluation was witnessed.
fn write_scalar_refusal(
    directory: Option<&str>,
    identity: &str,
    function: &str,
    reason: &str,
    inputs: Option<&[String]>,
) -> Result<(), String> {
    let Some(root) = directory else {
        return Ok(());
    };
    let refusal = LoweringRefusal {
        identity: identity.to_owned(),
        function: function.to_owned(),
        refusal: reason.to_owned(),
    };
    if std::env::var_os("INCAN_NATIVE_TIMING").is_some() {
        let fields = [identity, function, reason].map(|field| field.replace(['\n', '\r', '\t'], " "));
        emit(
            "native_timing",
            "OVEN_TRACE",
            &format!("lowering-refusal\t{}\t{}", std::process::id(), fields.join("\t")),
        );
    }
    let (key, encoded) = match inputs {
        Some(inputs) if !identity.is_empty() => {
            let key = scalar_key(inputs)?;
            let encoded = encode_evaluated_lowering_refusal(&refusal, &key)?;
            (key, encoded)
        }
        _ => (
            scalar_key(&[identity.to_owned(), function.to_owned(), reason.to_owned()])?,
            encode_lowering_refusal(&refusal)?,
        ),
    };
    write_report(&Path::new(root).join(format!("{key}.refusal")), &encoded)
}

/// Publish an immutable report record. Existing readers may still hold a view of its previous inode.
pub(crate) fn write_report(path: &Path, encoded: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        file_access::create_dir(parent)?;
    }
    publish_capture(path, encoded).map_err(|error| format!("cannot write {}: {error}", path.display()))
}

/// Keep one resolved declaration position in an event or a module note.
pub fn event_reference(reference: &NominalReference) -> EventReference {
    let kind = match reference.kind {
        NominalKind::Model => "model",
        NominalKind::Enum => "enum",
        NominalKind::Static => "static",
    };
    EventReference {
        kind: kind.to_owned(),
        index: reference.index,
        name: reference.name.clone(),
    }
}

/// Read the positions a reported product's ordinals resolved to in this request.
pub fn event_references(event: &LoweringEvent) -> Result<Vec<NominalReference>, String> {
    nominal_references(&event.references)
}

/// Bind the ordinal positions already selected by an authenticated event or module note.
pub(crate) fn nominal_references(references: &[EventReference]) -> Result<Vec<NominalReference>, String> {
    references
        .iter()
        .map(|reference| {
            Ok(NominalReference {
                kind: event_reference_kind(&reference.kind)?,
                index: reference.index,
                name: reference.name.clone(),
            })
        })
        .collect()
}

/// Recognize the exact nominal table a reported product names before resolving its position.
pub(crate) fn event_reference_kind(kind: &str) -> Result<NominalKind, String> {
    match kind {
        "enum" => Ok(NominalKind::Enum),
        "model" => Ok(NominalKind::Model),
        "static" => Ok(NominalKind::Static),
        _ => Err("invalid lowering event nominal kind".into()),
    }
}

/// Read the Body IR node positions a reported product's spans were placed at in this request.
pub fn event_positions(event: &LoweringEvent) -> Vec<(i64, i64)> {
    event
        .positions
        .iter()
        .map(|position| (position.line, position.column))
        .collect()
}

/// Carry a body's node positions in a request-local event.
pub fn event_nodes(positions: &[(i64, i64)]) -> Vec<EventPosition> {
    positions
        .iter()
        .map(|(line, column)| EventPosition {
            line: *line,
            column: *column,
        })
        .collect()
}

/// Whether this request already reported a product under these inputs, as a retried instance pass does, or why the
/// inputs have no digest.
pub fn reported(directory: Option<&str>, inputs: &[String]) -> Result<bool, String> {
    let Some(root) = directory else {
        return Ok(false);
    };
    let digest = fingerprint(inputs)?;
    Ok(Path::new(root)
        .join(format!("{}.event", digest.replace("sha256:", "")))
        .is_file())
}

/// Authenticate the entire native payload after the codec proves an exact structural round trip.
///
/// A keyed record's spans are owner-relative, and each span that locates a Body IR node names that node's ordinal, so
/// the record holds no line a moved comment or docstring can change.
pub(crate) fn encoded_record<'a>(
    inputs: &[String],
    function: &Function,
    runtime: &[ExternalFunction],
    nominals: &[ProductNominal],
    positions: &[(i64, i64)],
    frames: impl ExactSizeIterator<Item = &'a Function> + Clone,
    requests: &[Vec<u8>],
) -> Result<Vec<u8>, String> {
    let mut payload = encode_borrowed_product(function, runtime, nominals, frames.clone())?;
    if inputs.first().map(String::as_str) == Some(RECORD_FUNCTION) {
        payload = indexed_record(&payload, function, runtime, nominals, positions, frames)?;
    }
    let digest = plan_function_digest(&payload, requests)?;
    let record = PlanFunctionRecord {
        inputs: inputs.to_vec(),
        function: payload,
        requests: requests.to_vec(),
        digest,
    };
    encode_plan_function_record(&record)
}

/// Verify one decoded record and hand its product, read once and placed at this body's positions, and its generic
/// requests to the caller.
fn record_payload(
    encoded: &[u8],
    inputs: &[String],
    span: Option<&SourceSpan>,
    positions: &[(i64, i64)],
) -> Result<(PlacedRecord, Vec<Vec<u8>>), &'static str> {
    let record = decode_plan_function_record(encoded).map_err(|_| "its stored product does not decode")?;
    if record.inputs != inputs {
        return Err(input_difference(&record.inputs, inputs));
    }
    if plan_function_digest(&record.function, &record.requests).map_err(|_| "its stored product has no digest")?
        != record.digest
    {
        return Err("its stored product fails its digest");
    }
    let placed = if inputs.first().map(String::as_str) == Some(RECORD_FUNCTION)
        && let Some(current) = span
    {
        // Node ordinals take this body's positions; a body without those nodes is a miss.
        resident_placed(&record.function, positions, &current.file.to_string(), current.line)
            .map_err(|_| "its stored product does not place at the body's nodes")?
            .0
    } else {
        place_product_record(&record.function, &WirePositions::preserve())
            .map_err(|_| "its stored product does not place at the body's nodes")?
    };
    Ok((placed, record.requests))
}

/// Move a records product's spans into its owner's node coordinate space after proving the move loses nothing.
///
/// A noncanonical spelling must still pass the original codec's independent relocation and index proofs.
fn indexed_record<'a>(
    payload: &[u8],
    function: &Function,
    runtime: &[ExternalFunction],
    nominals: &[ProductNominal],
    positions: &[(i64, i64)],
    frames: impl ExactSizeIterator<Item = &'a Function>,
) -> Result<Vec<u8>, String> {
    let file = function.span.file.to_string();
    let line = function.span.line;
    let indexed = indexed_product(payload, positions, &file, line)?;
    let restored = positioned_product(&indexed, positions, &file, line, &mut Vec::new())?;
    if restored == payload {
        return Ok(indexed);
    }
    let relative = relocate_product(payload, "<owner>", 1)?;
    let original = relocate_product(&relative, &file, line)?;
    if original != payload {
        let references = borrowed_product_nominals(function, runtime, frames)?;
        let (restored_function, restored_runtime, restored_frames, _identities) =
            decode_product_parts(&original, &references)?;
        if encode_product(&restored_function, &restored_runtime, nominals, &restored_frames)? != payload {
            return Err("plan-function position round trip changed native facts".into());
        }
    }
    if place_positions(&indexed, positions)? != relative || indexed != index_positions(&relative, positions)? {
        return Err("plan-function position map changed native facts".into());
    }
    Ok(indexed)
}

/// Require a record to decode completely, binding each named declaration to its own ordinal.
fn valid_record(encoded: &[u8], inputs: &[String]) -> bool {
    record_payload(encoded, inputs, None, &[]).is_ok_and(|(placed, _)| placed.restores_at_own_ordinals())
}

/// A finalized product and the prior reference slots selected by its encoded declaration order.
pub struct FinalizedPlanProduct {
    /// Replacement bytes when the captured product differed from the selected function.
    pub replacement: Option<Vec<u8>>,
    /// The prior slots in final order when re-encoding changes the reference table.
    pub reference_order: Option<Vec<usize>>,
    /// Helper frames named by the captured product, in emission order.
    pub frames: Vec<String>,
    /// The captured product's digest for the carrier evidence.
    pub captured_digest: String,
}

/// Retain the whole-program plan's final function under a keyed product's unchanged inputs and lowering demand.
///
/// 1. Read the product lowering retained or reused for this declaration, at the positions this request resolved.
/// 2. Compare the retained function and helpers with the selected bodies after runtime resolution.
/// 3. Require a reused product to agree. Return a replacement for a fresh capture that differs and update a shared
///    cache when the caller supplied one.
#[allow(clippy::too_many_arguments)]
pub fn finalized_plan_product<T: std::ops::Deref<Target = Function>>(
    cache: Option<&str>,
    key: &str,
    function: &Function,
    reused: bool,
    references: Vec<NominalReference>,
    positions: &[(i64, i64)],
    reported: &MappedView,
    resolve_frames: impl FnOnce(&[String]) -> Result<Vec<T>, String>,
) -> Result<FinalizedPlanProduct, String> {
    // 1. The checked exchange carries the original capture in its report. The shared cache also has its own file.
    if let Some(directory) = cache {
        let path = Path::new(directory).join(format!("{key}.incnfunction"));
        if std::fs::read(&path).map_err(|error| format!("cannot read plan-function product {error}"))?
            != reported.0.as_bytes()
        {
            return Err(format!(
                "plan-function {} event disagrees with its retained capture",
                function.name
            ));
        }
    }
    let (record, captured) = open_plan_function_record(reported)?;
    if scalar_key(&record.inputs)? != key {
        return Err("plan-function event key disagrees with its capture".into());
    }
    if record.digest != plan_function_digest(captured.0.as_bytes(), &record.requests)? {
        return Err("plan-function product digest disagrees with its capture".into());
    }
    let mapping = WirePositions::new(PositionChange::PlaceAt(
        positions.into(),
        String::new(),
        0,
        function.span.file.to_string(),
        function.span.line,
    ));
    let placed = place_mapped_product_record(&captured, &mapping)?;
    let mut finalized = FinalizedPlanProduct {
        replacement: None,
        reference_order: None,
        frames: placed.frame_names().map(str::to_owned).collect(),
        captured_digest: record.digest,
    };
    // 2. Compare the positioned capture to the final stored shape once, before writing any replacement.
    let leases = resolve_frames(&finalized.frames)?;
    let frames = leases.iter().map(std::ops::Deref::deref);
    let (matches, demand) = placed.matches_final_function(function, frames.clone(), &references)?;
    if matches {
        return Ok(finalized);
    }
    let whole = borrowed_product_nominals(function, &demand, frames.clone())?;
    let mut nominals = Vec::with_capacity(whole.len());
    let mut order = Vec::with_capacity(whole.len());
    for reference in &whole {
        match references
            .iter()
            .rposition(|candidate| reference.is_bound_by(candidate))
        {
            Some(position) => {
                nominals.push(placed.nominals()[position].clone());
                order.push(position);
            }
            None => {
                return Err(format!(
                    "plan-function {} names a declaration its keyed product does not",
                    function.name
                ));
            }
        }
    }
    let retried = enter_producer("compiler", "plan-function-reencode", &function.name, key);
    let last = encoded_record(
        &record.inputs,
        function,
        &demand,
        &nominals,
        positions,
        frames,
        &record.requests,
    )?;
    finish_producer(retried, "produced");
    if last == reported.0.as_bytes() {
        return Ok(finalized);
    }
    // 3. A reused product was already final when retained, so any difference is a lowering defect, never a refresh.
    if reused {
        return Err(format!(
            "plan-function {} differs from the whole-program plan",
            function.name
        ));
    }
    if let Some(directory) = cache {
        publish_record(directory, &record.inputs, &last)?;
    }
    let reordered = order.iter().copied().ne(0..references.len());
    finalized.replacement = Some(last);
    finalized.reference_order = reordered.then_some(order);
    Ok(finalized)
}

/// A product restored once from its selected module page and its exact native publication identity.
pub struct AdmittedPayload {
    pub function: AdmittedPlanFunction,
    pub requests: Vec<Vec<u8>>,
    pub event: LoweringEvent,
    pub coordinates_match: bool,
    pub digest: String,
    /// Bytes of the product's source envelope, shared with the mapped page and charged once in its page total.
    pub wire_bytes: usize,
}

/// Own exactly one body representation for a resident module member.
pub enum AdmittedPlanFunction {
    Bound(PlacedRecord),
    Independent(FunctionSlot),
}

impl AdmittedPlanFunction {
    /// Share a resolved slot when the producer's body needs no additional unit context.
    pub(crate) fn retain(placed: PlacedRecord) -> Self {
        match placed.independent_slot() {
            Some(slot) => Self::Independent(slot),
            None => Self::Bound(placed),
        }
    }

    /// The named declarations a new unit must resolve before reusing this body.
    pub(crate) fn nominals(&self) -> &[ProductNominal] {
        match self {
            Self::Bound(placed) => placed.nominals(),
            Self::Independent(_) => &[],
        }
    }
}

/// Read the product of a body from the final event of its module's admitted plan record.
///
/// The selected namespace supplies the current checker witness and, when available, the checked meaning and node
/// placement. The product also has to match its current producer, overflow policy, frame name and file.
/// An unchanged positioned source can retain the event's own ordinal positions. A mismatch returns its reason
/// to the keyed route.
#[allow(clippy::too_many_arguments)]
pub(crate) fn admitted_payload(
    event: &SelectedPlanEvent<'_>,
    span: &SourceSpan,
    name: &str,
    overflow: bool,
    reads: &str,
    generation: &str,
    checked_meaning: Option<&str>,
    current: Option<&[(i64, i64)]>,
) -> Result<AdmittedPayload, &'static str> {
    let payload = place_selected_payload(event, span, current, |stored, nodes| {
        let meaning = checked_meaning
            .or_else(|| stored.get(1).map(String::as_str))
            .ok_or("its page product has no checked meaning")?;
        let mut expected = record_scalar_inputs(meaning, name, span, overflow, reads, nodes);
        expected.push(generation.to_owned());
        if stored != expected {
            return Err(input_difference(stored, &expected));
        }
        Ok(())
    })?;
    Ok(AdmittedPayload {
        function: AdmittedPlanFunction::retain(payload.placed),
        requests: payload.requests,
        event: payload.event,
        coordinates_match: payload.coordinates_match,
        digest: payload.digest,
        wire_bytes: payload.record.0.as_bytes().len(),
    })
}

/// The selected event's native product at the checked coordinates, before its resolved declarations are applied.
struct PlacedModulePayload {
    placed: PlacedRecord,
    event: LoweringEvent,
    coordinates_match: bool,
    digest: String,
    requests: Vec<Vec<u8>>,
    record: MappedView,
}

/// Admit the selected event and bind its relative positions once, after the route verifies the complete input key.
fn place_selected_payload(
    event: &SelectedPlanEvent<'_>,
    span: &SourceSpan,
    current: Option<&[(i64, i64)]>,
    verify: impl FnOnce(&[String], usize) -> Result<(), &'static str>,
) -> Result<PlacedModulePayload, &'static str> {
    let (mut event, product) = event.open()?;
    let (record, function) = open_plan_function_record(&product).map_err(|_| "its page product does not decode")?;
    let positions = current.map_or_else(|| Cow::Owned(event_positions(&event)), Cow::Borrowed);
    verify(&record.inputs, positions.len())?;
    if positions.len() != event.positions.len() {
        return Err("its node positions differ in number from the page event's");
    }
    let coordinates_match = positions
        .iter()
        .copied()
        .eq(event.positions.iter().map(|position| (position.line, position.column)));
    let change = PositionChange::PlaceAt(positions.into(), String::new(), 0, span.file.to_string(), span.line);
    let placed = place_mapped_product_record(&function, &WirePositions::new(change))
        .map_err(|_| "its page product does not place at the body's nodes")?;
    event.positions = Vec::new();
    Ok(PlacedModulePayload {
        placed,
        event,
        coordinates_match,
        digest: record.digest,
        requests: record.requests,
        record: product,
    })
}

/// Name the first records-key input in which an admitted product differs from the body it would restore.
fn input_difference(stored: &[String], current: &[String]) -> &'static str {
    const NAMES: [&str; 8] = [
        "its page product has another producer",
        "its page product has another checked meaning",
        "its page product names another frame",
        "its page product names another file",
        "its page product has another overflow policy",
        "its checker witness differs from the page product's",
        "its node count differs from the page product's",
        "its page product has another producer profile",
    ];
    if stored.len() != current.len() {
        return "its page product has another number of key inputs";
    }
    stored
        .iter()
        .zip(current)
        .position(|(left, right)| left != right)
        .and_then(|index| NAMES.get(index).copied())
        .unwrap_or("its page product has other key inputs")
}

/// Restore an admitted product whose declarations resolved in the current unit: its function, the runtime it demands
/// and the helper frames it carries, from the record already read. Retain the exact refusal for callers that
/// authenticated a complete module rather than selecting a scalar cache candidate.
pub fn admitted_function(
    function: &AdmittedPlanFunction,
    resolved: &[NominalReference],
    linked: &BTreeSet<String>,
    runtime_scope: &BodyIrModule,
) -> Result<RestoredSlot, String> {
    let placed = match function {
        AdmittedPlanFunction::Bound(placed) => placed,
        AdmittedPlanFunction::Independent(slot) => {
            if !resolved.is_empty() {
                return Err("independent Plan slot has resolved declarations".into());
            }
            return Ok(RestoredSlot {
                slot: slot.clone(),
                runtime: Vec::new(),
                frames: Vec::new(),
                applicability: RestoreApplicability::default(),
            });
        }
    };
    let allow = |path: &str| sealed_runtime_path(runtime_scope, path);
    let pending = (!runtime_scope.runtime_binding_scopes.is_empty()).then_some(&allow as &dyn Fn(&str) -> bool);
    placed.restore_slot(resolved, linked, pending)
}

/// Admit deferred call demands only during ordinary planning, where the current sealed scope will resolve them.
pub(crate) fn restore_scalar_product(
    placed: &PlacedRecord,
    resolved: &[NominalReference],
    linked: &BTreeSet<String>,
    runtime_scope: Option<&BodyIrModule>,
) -> Result<(Function, Vec<ExternalFunction>, Vec<Function>), String> {
    match runtime_scope {
        Some(module) if !module.runtime_binding_scopes.is_empty() => {
            placed.restore_with_runtime_demands(resolved, linked, &|path| sealed_runtime_path(module, path))
        }
        _ => placed.restore(resolved, linked),
    }
}

/// Name a native product by the existing semantic digest owner's unambiguous framed serialization.
pub fn scalar_path(directory: &str, inputs: &[String]) -> Result<PathBuf, String> {
    Ok(scalar_path_for_key(directory, &scalar_key(inputs)?))
}

/// Locate the retained scalar product for an existing key.
fn scalar_path_for_key(directory: &str, key: &str) -> PathBuf {
    Path::new(directory).join(format!("{key}.incnfunction"))
}

/// Use the semantic digest without its algorithm prefix as the scalar product key.
fn scalar_key(inputs: &[String]) -> Result<String, String> {
    Ok(fingerprint(inputs)?.replace("sha256:", ""))
}

/// Use the existing digest owner; these fingerprints never define a second declaration identity.
fn fingerprint(inputs: &[String]) -> Result<String, String> {
    semantic_digest(&inputs).map_err(|error| error.to_string())
}

/// Publish one complete shared-cache record by atomically replacing its destination.
pub(crate) fn publish_record(directory: &str, inputs: &[String], encoded: &[u8]) -> Result<(), String> {
    let path = scalar_path(directory, inputs)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| format!("cannot create scalar cache directory {error}"))?;
    }
    publish_capture(&path, encoded).map_err(|error| format!("cannot replace scalar cache {}: {error}", path.display()))
}

/// Write a complete immutable capture by replacing its destination only after the write closes.
pub(crate) fn publish_capture(path: &Path, encoded: &[u8]) -> std::io::Result<()> {
    let (mut output, pending) = PendingRecord::create(path)?;
    output.write_all(encoded)?;
    drop(output);
    pending.publish(path)
}

/// Own a temporary record until its complete bytes are visible at the published path.
struct PendingRecord(Option<PathBuf>);

impl PendingRecord {
    /// Reserve a distinct same-directory sibling even when two publishers share a process and destination.
    fn create(path: &Path) -> std::io::Result<(File, Self)> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let mut temporary = path.as_os_str().to_os_string();
            temporary.push(format!(
                ".{}.{}.pending",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let temporary = PathBuf::from(temporary);
            match OpenOptions::new().create_new(true).write(true).open(&temporary) {
                Ok(file) => return Ok((file, Self(Some(temporary)))),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
    }

    /// Disarm cleanup only after the rename succeeds, which on Windows waits for a program that holds either file for a
    /// moment.
    fn publish(mut self, destination: &Path) -> std::io::Result<()> {
        if let Some(temporary) = self.0.as_ref() {
            incan_std_primitives::held_files::replace_file_when_free(temporary, destination)?;
            self.0 = None;
        }
        Ok(())
    }
}

impl Drop for PendingRecord {
    /// Remove an unpublished file left by a failed write or rename.
    fn drop(&mut self) {
        if let Some(temporary) = self.0.take() {
            let _ = std::fs::remove_file(temporary);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use incan_mir_plan_native::{
        Callee, CalleeKind, Function, Local, PlanType, TerminatorKind, Unwind, block, place, source_span, unit_nominals,
    };

    use super::{retain_scalar, retained_scalar, scalar_inputs, scalar_path};

    /// A plan function returning unit, with one block that returns.
    fn returning_unit(name: &str) -> Function {
        let span = source_span("src/main.incn", 3, 1);
        let locals = vec![Local {
            ty: PlanType::Unit,
            span: span.clone(),
        }];
        let blocks = vec![block(Vec::new(), TerminatorKind::Return, &span)];
        Function::new(name.to_owned(), Vec::new(), PlanType::Unit, locals, blocks, span)
    }

    /// A fresh private product directory for one test.
    fn product_directory(test: &str) -> String {
        let directory = std::env::temp_dir().join(format!("incan-lowering-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        directory.to_string_lossy().into_owned()
    }

    /// Preserve the reference input order and the prior owned digest preimage.
    #[test]
    fn scalar_inputs_spell_the_reference_key() -> Result<(), Box<dyn std::error::Error>> {
        let inputs = scalar_inputs(
            "sha256:ab",
            "main",
            &source_span("src/main.incn", 3, 1),
            false,
            "witness",
        );
        assert_eq!(
            inputs,
            [
                "incan.scalar-function/10",
                "sha256:ab",
                "main",
                "src/main.incn",
                "3",
                "1",
                "false",
                "witness"
            ]
        );
        assert_eq!(super::fingerprint(&inputs)?, super::semantic_digest(&inputs.to_vec())?);
        Ok(())
    }

    /// A failed atomic replace removes the writer's pending file.
    #[test]
    fn failed_scalar_publication_releases_its_pending_file() -> Result<(), String> {
        let directory = product_directory("pending-replace");
        let inputs = ["fixture".to_owned()];
        let path = scalar_path(&directory, &inputs)?;
        crate::file_access::create_dir(&path)?;
        let failed = super::publish_record(&directory, &inputs, b"product").is_err();
        let paths = crate::file_access::read_dir(&directory)?;
        crate::file_access::remove_dir(&directory)?;
        assert!(failed, "a file replaced a directory");
        assert_eq!(paths, [path]);
        Ok(())
    }

    #[test]
    fn retained_product_restores_what_was_retained() -> Result<(), String> {
        let directory = product_directory("restore");
        let span = source_span("src/main.incn", 3, 1);
        let inputs = scalar_inputs("sha256:ab", "main", &span, false, "witness");
        let function = returning_unit("main");
        let requests = vec![b"request".to_vec()];
        retain_scalar(&directory, &inputs, &function, &[], &[], &[], &[], &requests)
            .map_err(|error| format!("retain: {error}"))?;
        let path = scalar_path(&directory, &inputs).map_err(|error| format!("path: {error}"))?;
        assert!(path.is_file(), "the product is one file named by its inputs");
        assert_eq!(
            path.extension().and_then(|extension| extension.to_str()),
            Some("incnfunction")
        );
        let unit = unit_nominals(Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let (restored, runtime, references, frames, encoded) =
            retained_scalar(&directory, &inputs, &unit, &BTreeSet::new(), None, Some(&span), &[])
                .ok_or_else(|| "a retained product was not reused".to_string())?;
        assert_eq!(restored, function);
        assert!(runtime.is_empty() && references.is_empty() && frames.is_empty());
        assert_eq!(encoded, requests);
        let _ = std::fs::remove_dir_all(&directory);
        Ok(())
    }

    #[test]
    fn changed_inputs_and_damaged_products_are_misses() -> Result<(), String> {
        let directory = product_directory("miss");
        let span = source_span("src/main.incn", 3, 1);
        let inputs = scalar_inputs("sha256:ab", "main", &span, false, "witness");
        retain_scalar(&directory, &inputs, &returning_unit("main"), &[], &[], &[], &[], &[])
            .map_err(|error| format!("retain: {error}"))?;
        let unit = unit_nominals(Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let changed = scalar_inputs("sha256:ab", "main", &span, true, "witness");
        assert!(retained_scalar(&directory, &changed, &unit, &BTreeSet::new(), None, Some(&span), &[]).is_none());
        let path = scalar_path(&directory, &inputs).map_err(|error| format!("path: {error}"))?;
        std::fs::write(&path, b"not a product").map_err(|error| format!("damage: {error}"))?;
        assert!(retained_scalar(&directory, &inputs, &unit, &BTreeSet::new(), None, Some(&span), &[]).is_none());
        let _ = std::fs::remove_dir_all(&directory);
        Ok(())
    }

    /// A unit function whose one call reaches a computed static through `kind`.
    fn touching_static(name: &str, kind: CalleeKind) -> Function {
        let span = source_span("src/main.incn", 3, 1);
        let locals = vec![
            Local {
                ty: PlanType::Unit,
                span: span.clone(),
            },
            Local {
                ty: PlanType::Int,
                span: span.clone(),
            },
        ];
        let read = TerminatorKind::Call(
            Callee {
                kind,
                span: span.clone(),
            },
            Vec::new(),
            place(1, &span),
            1,
            Unwind::Continue,
        );
        let blocks = vec![
            block(Vec::new(), read, &span),
            block(Vec::new(), TerminatorKind::Return, &span),
        ];
        Function::new(name.to_owned(), Vec::new(), PlanType::Unit, locals, blocks, span)
    }

    /// Plans name statics by slot, and a static added to an earlier module shifts every later slot. A product names a
    /// cell by its declaration instead, so a function that reads, writes or forces a static, or calls a method under
    /// its guard, is kept only with each cell described; without a description it is refused and nothing is written.
    #[test]
    fn a_function_that_touches_an_undescribed_static_is_never_kept_as_a_product() -> Result<(), String> {
        let directory = product_directory("static");
        let span = source_span("src/main.incn", 3, 1);
        let inputs = scalar_inputs("sha256:ab", "main", &span, false, "witness");
        let kinds = [
            CalleeKind::StaticLoad(0),
            CalleeKind::StaticStore(1),
            CalleeKind::StaticForce(2),
            CalleeKind::StaticMethod(3, "push".into()),
        ];
        for kind in kinds {
            let refused = retain_scalar(
                &directory,
                &inputs,
                &touching_static("main", kind),
                &[],
                &[],
                &[],
                &[],
                &[],
            );
            assert!(
                refused.is_err_and(|reason| reason.contains("without a declaration identity")),
                "a product kept an undescribed static slot"
            );
        }
        assert!(
            !scalar_path(&directory, &inputs)
                .map_err(|error| format!("path: {error}"))?
                .is_file(),
            "a product holding a static slot was written"
        );
        let unit = unit_nominals(Vec::new(), Vec::new(), Vec::new(), Vec::new());
        assert!(retained_scalar(&directory, &inputs, &unit, &BTreeSet::new(), None, Some(&span), &[]).is_none());
        let _ = std::fs::remove_dir_all(&directory);
        Ok(())
    }
}
