//! Keep generic instance requests and closed generic instances in keyed plan products.
//!
//! A request names its generic by the declaration's stable identity, never by a source position, beside its closed
//! type arguments, owned callable slots and execution role. A caller's product carries the requests its lowering
//! made, so a reused caller still schedules its instances. A closed instance is its own product, keyed by its generic
//! body's checked witness and that request identity.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use incan_mir_plan_native::record_types::CheckedType;
use incan_mir_plan_native::{
    CHECKED_MEMBER_INSTANCE, CallableDefaultInstanceRecord, ExternalFunction, FrameRequestRecord, Function,
    NominalReference, UnitNominals, decode_frame_request, encode_callable_default_instance, encode_instance_request,
};
use incan_semantics_core::body_ir::{Body, BodyIrModule};
use incan_semantics_core::semantic_digest::semantic_digest;
use incan_semantics_core::stable_identity::StableDeclarationId;
use incan_semantics_core::{
    CanonicalSymbolId, CompilerNodeId, IncanType, SemanticSourceTargetKind, SymbolNamespace, SymbolOrigin,
    decode_checked_declaration_identity, encode_checked_declaration_identity,
};
use internal_models_native::compiler_records::RUNTIME_INSTANCE_IDENTITY;
use sha2::{Digest, Sha256};

use crate::compiler_record_adapters::{checked_type, checked_type_matches_native, native_checked_type};
use crate::function_frames::FrameRequests;
use crate::generic_callable_defaults::{current_default_requests, encode_supplier, restore_supplier};
use crate::nominal_frames::closed_type;
use crate::nominal_records::encode_named_scalar;
use crate::plan_product_inputs::{
    ProductInputs, PublishedProductSource, graph_owner, ordinary_product_inputs_with_published_source,
    producer_generation, recorded_frame, signed_template,
};
use crate::program_context::ProgramContext;
use crate::scalar_store::{
    KeyedCapture, ProductEvent, report_retained_scalar, report_scalar_product, report_scalar_refusal, reported,
    restore_keyed_product,
};
use crate::trace_channel::frame_product;
use crate::type_parameters::{Instance, request_instance_with_defaults};

/// Separates a closed instance's request identity from its generic body's checked witness in the product key.
const INSTANCE_FUNCTION: &str = "incan.instance-function/3";
/// A checker-qualified member name and exact closed receiver frame in a generic request.
const MEMBER_REQUEST: &str = "incan.member-instance-request/1:";
/// An already authenticated dependency's exact member and checked receiver.
const DEPENDENCY_MEMBER_REQUEST: &str = "incan.dependency-member-instance-request/1:";
/// A carrier that a product's callbacks return.
const CARRIER_REQUEST: &str = "incan.callback-carrier-request/1";
/// The toolchain Loaf whose generics lowering instantiates for list and copy operations.
const RUNTIME_LIBRARY: &str = "incan_native_runtime";
/// Stands in for a checker witness in a runtime generic's instance key; its checked meaning is keyed beside it.
const RUNTIME_BODY: &str = "runtime-body:incan_native_runtime";

/// The keyed-product transport of one records request, shared by every closed instance its unit lowers.
#[derive(Clone, Debug)]
pub struct InstanceProducts {
    pub directory: String,
    pub generation: Option<String>,
    /// The checker's witness of each body it could name completely, shared with the unit's ordinary products.
    pub admitted: Arc<BTreeMap<CompilerNodeId, String>>,
    pub report: Option<String>,
    pub overflow_checks: bool,
    /// The link domain a restored instance can name in its native functions and values.
    pub linked: Arc<BTreeSet<String>>,
}

/// A closed instance's reused native function with its runtime demand, carried frames and own requests.
pub struct InstanceProduct {
    pub function: Function,
    pub runtime: Vec<ExternalFunction>,
    pub frames: Vec<Function>,
    pub requests: FrameRequests,
    /// The unit's declarations the restored product names.
    pub references: Vec<NominalReference>,
}

/// The source frame a closed instance lowers in.
pub struct InstanceSource<'a> {
    pub source: &'a str,
    pub file: &'a str,
}

/// A freshly lowered closed instance: its function, runtime demand, synthesized frames and its own requests.
pub type LoweredInstance<'a> = (&'a Function, &'a [ExternalFunction], &'a [Function], &'a FrameRequests);

/// A located instance product and the exact declaration identity used for its event.
pub struct InstanceKey<'a> {
    inputs: ProductInputs<'a>,
    identity: String,
}

impl<'a> InstanceKey<'a> {
    /// Lend the product key and the template's node positions it is placed at.
    pub(crate) fn inputs(&self) -> &ProductInputs<'a> {
        &self.inputs
    }
}

/// Name a free generic request without source coordinates, preserving its existing wire.
///
/// A member's request is refused too. Its instance is named for the receiver it was requested on, such as each model
/// that adopts one trait default method, and this identity names no receiver, so a restored request could select
/// another receiver's instance.
pub fn request_identity(request: &Instance) -> Result<Vec<u8>, String> {
    if !graph_owner(&request.body) {
        return Err("generic instance of a member is named for its receiver".into());
    }
    let Some(stable) = signed_template(&request.body) else {
        return Err("generic instance has no checked declaration signature".into());
    };
    encode_named_request(request, &stable.render_compact())
}

impl FrameRequests {
    /// Encode everything a product asks of its unit: its instances, its carriers, then the declared content it holds.
    pub(crate) fn encode(&self, context: &BodyIrModule, program: &ProgramContext) -> Result<Vec<Vec<u8>>, String> {
        let mut rows = encode_requests(&self.instances, context, program)?;
        for carrier in &self.carriers {
            rows.push(encode_instance_request(
                CARRIER_REQUEST,
                &[checked_argument(carrier)?],
                &[],
                false,
            )?);
        }
        rows.extend(self.taken.encode()?);
        Ok(rows)
    }

    /// Read what a stored product asks of its unit. An instance the unit no longer has, or content of a declaration
    /// that has changed since, refuses them all.
    pub(crate) fn restore(encoded: &[Vec<u8>], context: &BodyIrModule, program: &ProgramContext) -> Option<Self> {
        read_requests(encoded, context, Some(program))
    }
}

/// Give a type its checked form, or refuse one that wouldn't return as itself.
pub(crate) fn checked_argument(native: &IncanType) -> Result<CheckedType, String> {
    let argument = checked_type(native, "", "");
    if !checked_type_matches_native(&argument, native)? {
        return Err("generic instance argument differs from its native checked type".into());
    }
    Ok(argument)
}

/// Encode the checked declaration together with the method's own closed type arguments and execution role.
fn encode_named_request(request: &Instance, declaration: &str) -> Result<Vec<u8>, String> {
    let arguments = request
        .arguments
        .iter()
        .map(checked_argument)
        .collect::<Result<Vec<_>, _>>()?;
    if request.callable_defaults.is_empty() {
        return encode_instance_request(
            declaration,
            &arguments,
            &request.owned_callable_slots,
            request.original_callable,
        );
    }
    encode_callable_default_instance(CallableDefaultInstanceRecord {
        declaration: declaration.to_owned(),
        arguments,
        owned_callable_slots: request.owned_callable_slots.clone(),
        original_callable: request.original_callable,
        default_sources: request.callable_defaults.iter().map(encode_supplier).collect(),
    })
}

/// Encode each request against the one checker-qualified table for this invocation.
pub fn encode_requests(
    requests: &[Instance],
    context: &BodyIrModule,
    program: &ProgramContext,
) -> Result<Vec<Vec<u8>>, String> {
    requests
        .iter()
        .map(|request| encode_selected_request(request, context, program))
        .collect()
}

/// Select the checked source or frozen dependency member at its unique current receiver.
fn encode_selected_request(
    request: &Instance,
    context: &BodyIrModule,
    program: &ProgramContext,
) -> Result<Vec<u8>, String> {
    if graph_owner(&request.body) {
        if let Some(frame) = recorded_frame(&program.recorded, &request.body)? {
            return encode_named_request(request, &frame.declaration);
        }
        return request_identity(request);
    }
    let id = request
        .body
        .canonical
        .as_ref()
        .ok_or("generic member has no checked identity")?;
    if matches!(id.origin, SymbolOrigin::Package { .. })
        && !program
            .recorded
            .has_source_roster(&crate::classes::body_module_identity(&request.body)?)
    {
        let frame = dependency_member_frame(&request.body).ok_or("generic dependency member has no checked frame")?;
        let position = dependency_member_position(context, program, id, &frame)
            .ok_or("generic dependency member has no unique checked receiver")?;
        if context.bodies.get(position) != Some(&request.body) {
            return Err("generic dependency member request selects another checked frame".into());
        }
        return encode_named_request(
            request,
            &format!(
                "{DEPENDENCY_MEMBER_REQUEST}{}|{frame}",
                encode_checked_declaration_identity(id)
            ),
        );
    }
    let owner = program
        .member_owners
        .get(id)
        .ok_or("generic member has no checked owner")?;
    let frame = closed_member_frame(&request.body).ok_or("generic member has no closed checked receiver")?;
    let position =
        member_position(context, program, owner, &frame).ok_or("generic member has no unique checked receiver")?;
    if context.bodies.get(position) != Some(&request.body) {
        return Err("generic member request selects another checked frame".into());
    }
    encode_named_request(request, &format!("{MEMBER_REQUEST}{owner}|{frame}"))
}

/// Qualify a dependency template by its checked callable shape and closing bindings. A nongeneric method can
/// still be a lazy instance when the method belongs to a generic receiver.
fn dependency_member_frame(body: &Body) -> Option<String> {
    let canonical = body.canonical.as_ref()?;
    if canonical.namespace != SymbolNamespace::Member
        || canonical.kind != SemanticSourceTargetKind::Method
        || !matches!(canonical.origin, SymbolOrigin::Package { .. })
        || (body.type_parameters.is_empty()
            && body.nominal_instantiation.is_empty()
            && body.trait_default_instantiation.is_none())
        || !body
            .nominal_instantiation
            .iter()
            .all(|binding| closed_type(&binding.argument))
    {
        return None;
    }
    let inputs = (
        &body.type_parameters,
        &body.nominal_instantiation,
        body.declaring_receiver_type(),
        &body.params,
        &body.return_type,
        &body.implements,
        &body.callable_representation,
        &body.checked_input_profile,
    );
    match &body.trait_default_instantiation {
        Some(adoption) => semantic_digest(&(inputs, &adoption.receiver_type, &adoption.arguments)),
        None => semantic_digest(&inputs),
    }
    .ok()
}

/// Restore a frozen dependency request only at the independently selected and uniquely matching template.
fn dependency_member_position(
    context: &BodyIrModule,
    program: &ProgramContext,
    identity: &CanonicalSymbolId,
    frame: &str,
) -> Option<usize> {
    let mut matching = program
        .body_indices
        .positions(identity)
        .iter()
        .copied()
        .filter(|&position| {
            context
                .bodies
                .get(position)
                .filter(|body| body.canonical.as_ref() == Some(identity))
                .and_then(dependency_member_frame)
                .as_deref()
                == Some(frame)
        });
    let position = matching.next()?;
    matching.next().is_none().then_some(position)
}

/// Derive the receiver discriminator from its checked ordered owner bindings, independent of the method body.
fn closed_member_frame(body: &Body) -> Option<String> {
    let canonical = body.canonical.as_ref()?;
    if canonical.namespace != SymbolNamespace::Member
        || canonical.kind != SemanticSourceTargetKind::Method
        || canonical.declaration_span.expansion.is_some()
        || body.trait_default_instantiation.is_some()
        || body.nominal_instantiation.is_empty()
        || !body
            .nominal_instantiation
            .iter()
            .all(|binding| closed_type(&binding.argument))
    {
        return None;
    }
    semantic_digest(&body.nominal_instantiation).ok()
}

/// Select one current Body IR frame from the authenticated checker owner and its exact receiver.
fn member_position(context: &BodyIrModule, program: &ProgramContext, owner: &str, frame: &str) -> Option<usize> {
    let mut identities = program.member_owners.iter().filter(|(_, name)| *name == owner);
    let (identity, _) = identities.next()?;
    if identities.next().is_some() {
        return None;
    }
    let mut matches = program
        .body_indices
        .positions(identity)
        .iter()
        .copied()
        .filter(|position| context.bodies.get(*position).and_then(closed_member_frame).as_deref() == Some(frame));
    let position = matches.next()?;
    matches.next().is_none().then_some(position)
}

/// Rebuild a product's instances from the current checked names, refusing missing or ambiguous frames.
pub fn restore_requests(
    encoded: &[Vec<u8>],
    context: &BodyIrModule,
    program: Option<&ProgramContext>,
) -> Option<Vec<Instance>> {
    read_requests(encoded, context, program).map(|requests| requests.instances)
}

/// Rebuild everything a product asks of its unit from the current checked names.
fn read_requests(
    encoded: &[Vec<u8>],
    context: &BodyIrModule,
    program: Option<&ProgramContext>,
) -> Option<FrameRequests> {
    let mut restored = FrameRequests::default();
    for row in encoded {
        let (declaration, authored, slots, original, defaults) = match decode_frame_request(row).ok()? {
            FrameRequestRecord::DeclaredContent(content) => {
                restored.taken.restore_row(content, context, program?)?;
                continue;
            }
            FrameRequestRecord::Instance {
                declaration,
                arguments,
                owned_callable_slots,
                original_callable,
            } => (
                declaration,
                arguments,
                owned_callable_slots,
                original_callable,
                Vec::new(),
            ),
            FrameRequestRecord::CallableDefault(record) => {
                let defaults = record
                    .default_sources
                    .into_iter()
                    .map(|source| restore_supplier(context, program, source))
                    .collect::<Option<Vec<_>>>()?;
                if defaults.windows(2).any(|pair| pair[0].slot >= pair[1].slot) {
                    return None;
                }
                (
                    record.declaration,
                    record.arguments,
                    record.owned_callable_slots,
                    record.original_callable,
                    defaults,
                )
            }
        };
        let mut arguments = Vec::with_capacity(authored.len());
        for ty in &authored {
            arguments.push(native_checked_type(ty).ok()?);
        }
        if declaration == CARRIER_REQUEST {
            restored.carriers.append(&mut arguments);
            continue;
        }
        let position = if let Some(member) = declaration.strip_prefix(DEPENDENCY_MEMBER_REQUEST) {
            let (identity, frame) = member.rsplit_once('|')?;
            let identity = decode_checked_declaration_identity(identity).ok()??;
            dependency_member_position(context, program?, &identity, frame)?
        } else if let Some(member) = declaration.strip_prefix(MEMBER_REQUEST) {
            let (owner, frame) = member.rsplit_once('|')?;
            member_position(context, program?, owner, frame)?
        } else {
            template_position(context, program, &declaration)?
        };
        let body = &context.bodies[position];
        if let Some(program) = program {
            program.recorded.record_body(body).ok()?;
        }
        if !defaults.is_empty() {
            let fresh_indices;
            let indices = if let Some(program) = program {
                &program.body_indices
            } else {
                fresh_indices = crate::body_index::body_index(context);
                &fresh_indices
            };
            if !current_default_requests(context, indices, program, body, &defaults) {
                return None;
            }
        }
        request_instance_with_defaults(&mut restored.instances, body, arguments, slots, original, defaults);
    }
    restored.taken.complete().then_some(restored)
}

/// Read a closed instance's product when its generic body and request identity are unchanged, and report the reuse.
pub fn reused_instance(
    products: &InstanceProducts,
    context: &BodyIrModule,
    program: &ProgramContext,
    key: &InstanceKey<'_>,
    nominals: &UnitNominals,
) -> Result<Option<InstanceProduct>, String> {
    let Some((product, capture)) = restore_instance(products, context, program, key, nominals) else {
        return Ok(None);
    };
    report_reused_instance(products, key, &product, capture)?;
    Ok(Some(product))
}

/// Restore a closed instance's product at the template's current node positions with the requests it carries, and
/// the record it was read from. A missing or stale product, or a generic it requests that is gone, is a miss.
pub(crate) fn restore_instance<'a>(
    products: &'a InstanceProducts,
    context: &BodyIrModule,
    program: &ProgramContext,
    InstanceKey { inputs, .. }: &'a InstanceKey<'_>,
    nominals: &UnitNominals,
) -> Option<(InstanceProduct, KeyedCapture<'a>)> {
    let ((function, runtime, references, frames, encoded), capture) = restore_keyed_product(
        &products.directory,
        &inputs.key,
        nominals,
        &products.linked,
        None,
        Some(&inputs.span),
        &inputs.positions,
    )
    .ok()?;
    let requests = FrameRequests::restore(&encoded, context, program)?;
    let product = InstanceProduct {
        function,
        runtime,
        frames,
        requests,
        references,
    };
    Some((product, capture))
}

/// Report a restored instance's reuse, unless an earlier pass of the request already reported it.
pub(crate) fn report_reused_instance(
    products: &InstanceProducts,
    InstanceKey { inputs, identity }: &InstanceKey<'_>,
    product: &InstanceProduct,
    capture: KeyedCapture<'_>,
) -> Result<(), String> {
    // A runtime retry drains the instances again. The first pass already reused or retained this product and reported
    // which, so the retry restores the same product and keeps that verdict.
    if !reported(products.report.as_deref(), &inputs.key)? {
        let event = ProductEvent {
            products: &products.directory,
            inputs: &inputs.key,
            identity,
            function: &product.function.name,
            reused: true,
            runtime: product.runtime.len(),
            references: &product.references,
            positions: &inputs.positions,
            module: "",
        };
        report_retained_scalar(products.report.as_deref(), &event, capture)?;
    }
    frame_product("reused", "instance", &product.function.name);
    Ok(())
}

/// Report a freshly lowered closed instance as its own product, or report why it has none.
///
/// Every instance of a records request ends in a product event or a refusal, so publication sees each plan function.
/// The event carries the record; Oven keeps it and stages it under its key for the next request, so the compiler never
/// writes into the directory it reads products from.
pub fn retain_instance_product(
    products: &InstanceProducts,
    context: &BodyIrModule,
    program: &ProgramContext,
    key: Result<&InstanceKey<'_>, &str>,
    (function, runtime, frames, pending): LoweredInstance<'_>,
    nominals: &UnitNominals,
) -> Result<(), String> {
    let report = products.report.as_deref();
    let InstanceKey { inputs, identity } = match key {
        Ok(key) => key,
        Err(reason) => return report_scalar_refusal(report, "", &function.name, reason),
    };
    frame_product("lowered", "instance", &function.name);
    let encoded = match pending.encode(context, program) {
        Ok(encoded) => encoded,
        Err(reason) => return report_scalar_refusal(report, identity, &function.name, &reason),
    };
    match encode_named_scalar(
        function,
        runtime,
        nominals,
        &inputs.key,
        &inputs.positions,
        frames,
        &encoded,
    ) {
        Ok((references, captured)) => {
            let Some(report) = report else { return Ok(()) };
            let event = ProductEvent {
                products: &products.directory,
                inputs: &inputs.key,
                identity,
                function: &function.name,
                reused: false,
                runtime: runtime.len(),
                references: &references,
                positions: &inputs.positions,
                module: "",
            };
            report_scalar_product(report, &event, captured)
        }
        Err(reason) => report_scalar_refusal(report, identity, &function.name, &reason),
    }
}

/// Key one closed instance by its generic body's witness and request identity, with the generic's positions.
/// The inner refusal is a valid lowered instance without a reusable product. The outer error means a checked input
/// could not be read and stops the compile.
///
/// A governed dependency body has already been checked by its producer. Its own checked meaning and the selected
/// provider generation anchor its native product when the consumer has no authored witness for that body.
pub fn instance_key<'a>(
    products: &InstanceProducts,
    context: &BodyIrModule,
    program: &'a ProgramContext,
    request: &Instance,
    frame: &InstanceSource<'_>,
) -> Result<Result<InstanceKey<'a>, String>, String> {
    let Some(canonical) = &request.body.canonical else {
        return Ok(Err("generic instance template has no checked identity".into()));
    };
    let witness = dependency_witness(&request.body, program)?;
    let symbol = encode_checked_declaration_identity(canonical);
    let identity = if witness.is_some() {
        format!("{RUNTIME_INSTANCE_IDENTITY}{symbol}")
    } else {
        symbol
    };
    let geometry = program
        .dependency_diagnostics
        .sources
        .get(canonical)
        .and_then(|source| {
            let SymbolOrigin::Package { library, .. } = &canonical.origin else {
                return None;
            };
            Some(PublishedProductSource { source, library })
        });
    let selected = ordinary_product_inputs_with_published_source(
        context,
        &request.body,
        frame.source,
        frame.file,
        products.overflow_checks,
        Some(&products.directory),
        &products.admitted,
        products.report.is_some(),
        products.generation.as_deref(),
        witness.as_deref(),
        &program.recorded,
        geometry,
    )?;
    let Some(mut inputs) = selected else {
        return Ok(Err("generic instance has no checked body witness".into()));
    };
    let named = match encode_selected_request(request, context, program) {
        Ok(named) => named,
        Err(reason) => return Ok(Err(reason)),
    };
    inputs.key.push(INSTANCE_FUNCTION.to_owned());
    inputs
        .key
        .push(format!("sha256:{}", hex::encode(Sha256::digest(&named))));
    if let Some(owner) = program.member_owners.get(canonical) {
        inputs.key.push(format!("{CHECKED_MEMBER_INSTANCE}{owner}"));
    }
    Ok(Ok(InstanceKey { inputs, identity }))
}

/// Select installed runtime authority or the exact dependency manifest already admitted by the frontend.
fn dependency_witness(body: &Body, program: &ProgramContext) -> Result<Option<std::sync::Arc<str>>, String> {
    program.recorded.record_body(body)?;
    let Some(CanonicalSymbolId {
        origin: SymbolOrigin::Package { library, .. },
        ..
    }) = &body.canonical
    else {
        return Ok(None);
    };
    if library == RUNTIME_LIBRARY {
        return Ok(Some(RUNTIME_BODY.into()));
    }
    if program
        .recorded
        .has_source_roster(&crate::classes::body_module_identity(body)?)
    {
        return Ok(None);
    }
    Ok(program.recorded.dependency_generation(library))
}

/// Restore one uniquely matching overload. Older unsigned requests require a unique declaration.
pub(crate) fn template_position(
    context: &BodyIrModule,
    program: Option<&ProgramContext>,
    declaration: &str,
) -> Option<usize> {
    let name = declaration.split('|').next().unwrap_or_default();
    if let Some(program) = program.filter(|program| program.body_indices.count == context.bodies.len()) {
        let mut positions = program
            .body_indices
            .templates(name)
            .iter()
            .copied()
            .filter(|&position| {
                name == declaration
                    || signed_template(&context.bodies[position]).is_some_and(|id| id.render_compact() == declaration)
            });
        let selected = positions.next()?;
        return positions.next().is_none().then_some(selected);
    }
    let mut selected = None;
    for (position, body) in context.bodies.iter().enumerate() {
        let Some(canonical) = &body.canonical else {
            continue;
        };
        let Some(stable) = StableDeclarationId::from_canonical(canonical, None, None) else {
            continue;
        };
        if stable.render_compact() != name {
            continue;
        }
        if name != declaration {
            let Some(signed) = signed_template(body) else {
                continue;
            };
            if signed.render_compact() != declaration {
                continue;
            }
        }
        if selected.is_some() {
            return None;
        }
        selected = Some(position);
    }
    selected
}

/// Share one records request's keyed-product transport with its closed instances; other requests keep none.
pub fn instance_transport(
    linked: Arc<BTreeSet<String>>,
    directory: Option<String>,
    admitted: &BTreeMap<CompilerNodeId, String>,
    report: Option<String>,
    overflow_checks: bool,
) -> Option<InstanceProducts> {
    let root = directory?;
    let generation = producer_generation(Some(&root));
    Some(InstanceProducts {
        directory: root,
        admitted: Arc::new(admitted.clone()),
        report,
        overflow_checks,
        generation,
        linked,
    })
}
