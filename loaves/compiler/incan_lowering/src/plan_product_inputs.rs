//! The checked inputs that key a body's plan product, shared by ordinary frames and closed generic instances.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use incan_mir_plan_native::{SourceSpan, native_crate, source_span};
use incan_semantics_core::body_ir::{Body, BodyIrModule, CallableParamDefault};
use incan_semantics_core::executable_representation::CheckedBodyRole;
use incan_semantics_core::native_positions::SourceCoordinate;
use incan_semantics_core::semantic_digest::semantic_digest;
use incan_semantics_core::stable_identity::StableDeclarationId;
use incan_semantics_core::stable_identity::source_signature::SourceSignatureContext;
use incan_semantics_core::wire_digest::WireDigest;
use incan_semantics_core::{
    CompilerNodeId, SemanticSourceTargetKind, SymbolNamespace, encode_checked_declaration_identity,
};
use internal_models_native::namespace_layout_records::PlanFrameWitness;
use serde::{Serialize, Serializer};
use sha2::{Digest, Sha256};

use crate::async_::evaluator_name;
use crate::body_positions::{body_position_map, indexed_body_positions};
use crate::checked_values::{indexed_location, line_starts, location};
use crate::classes::body_module_identity;
use crate::namespace_executable::CheckedExecutableIdentity;
use crate::nominal_records::RecordedLayouts;
use crate::scalar_store::{record_scalar_inputs, scalar_inputs};

/// One located product demand, shared by lookup and publication of the exact same product.
pub struct ProductInputs<'a> {
    /// Ordered inputs of the retained function key.
    pub key: Vec<String>,
    /// Current coordinates of the function's declaration.
    pub span: SourceSpan,
    /// Positions relative to the declaration, in stable node order.
    pub positions: Cow<'a, [(i64, i64)]>,
}

impl<'a> ProductInputs<'a> {
    /// Assemble a records key from a checked meaning and an independently placed frame.
    fn recorded(
        meaning: &str,
        name: &str,
        span: SourceSpan,
        positions: Cow<'a, [(i64, i64)]>,
        overflow_checks: bool,
        witness: &str,
        generation: &str,
    ) -> Self {
        let mut key = record_scalar_inputs(meaning, name, &span, overflow_checks, witness, positions.len());
        key.push(generation.to_owned());
        Self { key, span, positions }
    }
}

/// A pre-report scalar product uses the exact serialized body and its declaration's physical location.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct AuthoredScalarInput {
    exact: String,
    line: i64,
    column: i64,
    native: Option<AuthoredNativeFrame>,
}

/// The checked meaning and node placements of a source frame, which identify its native executable without the byte
/// offsets that the exact serialized body carries, as a positioned frame does.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct AuthoredNativeFrame {
    meaning: String,
    positions: Vec<(i64, i64)>,
}

impl AuthoredScalarInput {
    /// Hash the same bytes as the live scalar lookup before staging removes the checked executable fields, and place
    /// a source frame's meaning and nodes for its native input.
    pub(crate) fn capture(body: &Body, lines: &[i64]) -> Option<Self> {
        let writer = WireDigest::new(std::io::sink());
        let (_, digest) = postcard::to_io(body, writer).ok()?.finish();
        let span = indexed_location(lines, &body.span, "");
        let native = body
            .canonical
            .as_ref()
            .and_then(|_| semantic_digest(body).ok())
            .map(|meaning| AuthoredNativeFrame {
                meaning,
                positions: indexed_body_positions(body, lines, "", &span),
            });
        Some(Self {
            exact: format!("sha256:{}", hex::encode(digest)),
            line: span.line,
            column: span.column,
            native,
        })
    }
}

/// Project positioned key facts from the exact published source frames, each under its checked record address. Their
/// record must be bound to the same checked namespace as the witnesses that establish eligibility.
pub fn namespace_plan_frames(
    module: &BodyIrModule,
    source: &str,
    admitted: &BTreeSet<&CompilerNodeId>,
) -> Vec<PlanFrameWitness> {
    let mut frames = Vec::new();
    let mut lines = None;
    for (body, role) in module.executable_roles() {
        let owner = role.record_node(&body.direct_call_id);
        if !admitted.contains(owner.as_ref()) {
            continue;
        }
        let Some(canonical) = &body.canonical else {
            continue;
        };
        let Ok(meaning) = semantic_digest(body) else {
            continue;
        };
        let starts = lines.get_or_insert_with(|| line_starts(source));
        let span = indexed_location(starts, &body.span, "");
        frames.push(PlanFrameWitness {
            owner: owner.path().to_owned(),
            declaration: signed_template(body).map_or_else(
                || encode_checked_declaration_identity(canonical),
                |identity| identity.render_compact(),
            ),
            meaning,
            line: span.line,
            column: span.column,
            positions: indexed_body_positions(body, starts, "", &span),
        });
    }
    frames.sort_unstable_by(|left, right| left.owner.cmp(&right.owner));
    frames
}

/// Whether joining or specializing the unit preserves the source frame represented by a namespace record.
pub(crate) fn recorded_source_frame(body: &Body) -> bool {
    graph_owner(body)
        && body
            .canonical
            .as_ref()
            .is_some_and(|identity| identity.kind == SemanticSourceTargetKind::Function)
        && body.nominal_instantiation.is_empty()
        && body.trait_default_instantiation.is_none()
        && body.declaring_receiver_type().is_none()
}

/// The crates the unit links, as its checked external callables and runtime bindings name them: a restored product may
/// name a function of these crates and no other.
pub fn linked_crates(context: &BodyIrModule) -> BTreeSet<String> {
    let callables = context.loaf_callables.iter().map(|callable| callable.item.as_str());
    let bindings = context
        .runtime_callable_bindings
        .iter()
        .map(|binding| binding.path.as_str());
    let scopes = context
        .runtime_binding_scopes
        .iter()
        .flat_map(|(_, paths)| paths.iter().map(String::as_str));
    callables
        .chain(bindings)
        .chain(scopes)
        .filter_map(native_crate)
        .map(str::to_owned)
        .collect()
}

/// The immutable producer profile for this request's selected product directory.
pub fn producer_generation(products: Option<&str>) -> Option<String> {
    let directory = products?;
    std::fs::read(std::path::Path::new(directory).join("producer-profile"))
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
}

/// Retain exact checked input only for frames whose complete read witnesses the source producer proved.
///
/// A records key is the checked meaning; the body's node positions return beside it as the product's position map. A
/// body no consumer checks, such as a toolchain runtime generic, keys by `unchecked` in place of a witness. `Ok(None)`
/// is a body with no product.
#[allow(clippy::too_many_arguments)]
pub fn ordinary_product_inputs<'a>(
    context: &BodyIrModule,
    body: &Body,
    source: &str,
    file: &str,
    overflow_checks: bool,
    products: Option<&str>,
    admitted: &BTreeMap<CompilerNodeId, String>,
    records: bool,
    generation: Option<&str>,
    unchecked: Option<&str>,
    recorded: &'a RecordedLayouts,
) -> Result<Option<ProductInputs<'a>>, String> {
    if products.is_none() {
        return Ok(None);
    }
    let witness = match admitted.get(&body.direct_call_id) {
        Some(value) => value.as_str(),
        None => match unchecked {
            Some(value) => value,
            None => return Ok(None),
        },
    };
    let name = evaluator_name(context, body);
    if records {
        // A records key is the checked meaning; positions travel beside it, and without a producer profile the body
        // has no product.
        let Some(profile) = generation else {
            return Ok(None);
        };
        if let Some(frame) = positioned_frame(recorded, body)? {
            let meaning = recorded_meaning(frame, body)?;
            return Ok(Some(ProductInputs::recorded(
                &meaning,
                &name,
                source_span(file, frame.line, frame.column),
                Cow::Borrowed(&frame.positions),
                overflow_checks,
                witness,
                profile,
            )));
        }
        if recorded.is_deferred(body)? {
            return Ok(None);
        }
        let Ok(meaning) = semantic_digest(body) else {
            return Ok(None);
        };
        let span = location(&body.span, source, file);
        let positions = body_position_map(body, source, file, &span);
        return Ok(Some(ProductInputs::recorded(
            &meaning,
            &name,
            span,
            Cow::Owned(positions),
            overflow_checks,
            witness,
            profile,
        )));
    }
    if recorded.is_deferred(body)? {
        return Ok(recorded.authored_scalar(&body.direct_call_id).map(|input| {
            let span = source_span(file, input.line, input.column);
            ProductInputs {
                key: scalar_inputs(&input.exact, &name, &span, overflow_checks, witness),
                span,
                positions: Cow::Borrowed(&[]),
            }
        }));
    }
    // The cold scalar witness includes all checked fields and physical positions; only its digest enters the graph.
    let Ok(encoded) = postcard::to_allocvec(body) else {
        return Ok(None);
    };
    let span = location(&body.span, source, file);
    let exact = format!("sha256:{}", hex::encode(Sha256::digest(&encoded)));
    Ok(Some(ProductInputs {
        key: scalar_inputs(&exact, &name, &span, overflow_checks, witness),
        span,
        positions: Cow::Borrowed(&[]),
    }))
}

/// Select the admitted checked position and meaning, which must describe this exact source frame.
pub(crate) fn recorded_frame<'a>(
    records: &'a RecordedLayouts,
    body: &Body,
) -> Result<Option<&'a PlanFrameWitness>, String> {
    if body.canonical.is_none() {
        return Ok(None);
    }
    records.plan_frame(&body_module_identity(body)?, &body.direct_call_id)
}

/// Lend the positioned product witness admitted by the selected graph or by the authored body spool producer.
pub(crate) fn positioned_frame<'a>(
    records: &'a RecordedLayouts,
    body: &Body,
) -> Result<Option<&'a PlanFrameWitness>, String> {
    positioned_role(records, body, CheckedBodyRole::Callable)
}

/// Lend the positioned witness of one checked role, whose record address names its initializer or decorated original.
fn positioned_role<'a>(
    records: &'a RecordedLayouts,
    body: &Body,
    role: CheckedBodyRole,
) -> Result<Option<&'a PlanFrameWitness>, String> {
    if body.canonical.is_none() {
        return Ok(None);
    }
    Ok(records
        .positioned_plan_frames(&body_module_identity(body)?)?
        .get(&role.record_node(&body.direct_call_id)))
}

/// Information that identifies the checked executable input to rustc, independent of how it is leased when possible.
#[derive(Serialize)]
pub(crate) enum NativeExecutableInput<'a> {
    /// The authenticated source frame and the checked inputs that authorize its executable.
    Positioned {
        witness: &'a str,
        meaning: Cow<'a, str>,
        placement: NativePlacement<'a>,
    },
    /// An exact executable authority for a role or body with no authenticated positioned witness.
    Lease(Option<&'a str>, CheckedExecutableIdentity<'a>),
    /// A dependency's authenticated receiver template closed over one of this unit's classes. No spool of either
    /// unit holds the instantiation, so the unit lowers it live and its checked meaning is the input.
    Inherited(String),
}

impl NativeExecutableInput<'_> {
    /// Take the declaration's line out of a positioned input, which then stays equal when the declaration moves.
    ///
    /// Read the remaining input outside a producer digest: there each node keeps its authored distance from the
    /// declaration. An input without node places has no line to take.
    pub(crate) fn take_line(&mut self) -> Option<i64> {
        match self {
            Self::Positioned { placement, .. } => Some(std::mem::replace(&mut placement.line, 1)),
            Self::Lease(..) | Self::Inherited(_) => None,
        }
    }
}

/// Prove executable admission before using the positioned input that an authored or retained source frame shares.
/// The frame is the one the product key reads: the graph's, the library's own positioned authored frame, or, without
/// a Plan record report, the meaning and placements the unit's authored spool captured. An exact lease still supplies
/// the identity for roles whose frame or checked input is unavailable.
pub(crate) fn native_executable_input<'a>(
    records: &'a RecordedLayouts,
    body: &Body,
    role: CheckedBodyRole,
    witness: Option<&'a str>,
    file: &'a str,
) -> Result<Option<NativeExecutableInput<'a>>, String> {
    let Some(lease) = records.executable_identity(body, role)? else {
        return Ok(None);
    };
    let Some(witness) = witness else {
        return Ok(Some(NativeExecutableInput::Lease(None, lease)));
    };
    let (meaning, line, column, positions) = if let Some(frame) = positioned_role(records, body, role)? {
        (
            recorded_meaning(frame, body)?,
            frame.line,
            frame.column,
            &frame.positions,
        )
    } else if role == CheckedBodyRole::Callable
        && let Some(authored) = records.authored_scalar(&body.direct_call_id)
        && let Some(native) = &authored.native
    {
        let meaning = qualified_meaning(&native.meaning, body)?;
        (meaning, authored.line, authored.column, &native.positions)
    } else {
        return Ok(Some(NativeExecutableInput::Lease(Some(witness), lease)));
    };
    Ok(Some(NativeExecutableInput::Positioned {
        witness,
        meaning,
        placement: NativePlacement {
            file,
            line,
            column,
            positions,
        },
    }))
}

/// A frame's declaration coordinate and its node placements, whose lines are relative to the declaration. A producer
/// digest reads them through the frame file's native position map, as it reads the Plan's spans, so a documentation
/// or trivia edit leaves the digest unchanged. Outside a producer digest the authored coordinates stand.
pub(crate) struct NativePlacement<'a> {
    file: &'a str,
    line: i64,
    column: i64,
    positions: &'a [(i64, i64)],
}

impl NativePlacement<'_> {
    /// Project one authored coordinate of the frame's file.
    fn native(&self, line: i64, column: i64) -> SourceCoordinate {
        incan_mir_plan_native::native_coordinate(self.file, SourceCoordinate { line, column })
    }
}

impl Serialize for NativePlacement<'_> {
    /// Write the projected declaration coordinate, then the projected node placements.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let declaration = self.native(self.line, self.column);
        let nodes = NodePlacements {
            placement: self,
            declaration: declaration.line,
        };
        (declaration.line, declaration.column, nodes).serialize(serializer)
    }
}

/// A frame's node placements relative to its projected declaration line.
struct NodePlacements<'p, 'a> {
    placement: &'p NativePlacement<'a>,
    declaration: i64,
}

impl Serialize for NodePlacements<'_, '_> {
    /// Project each node as the sequence is written, without collecting the projection.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let placement = self.placement;
        serializer.collect_seq(placement.positions.iter().map(|&(offset, column)| {
            let node = placement.native(placement.line + offset, column);
            (node.line - self.declaration, node.column)
        }))
    }
}

/// Qualify a source body's recorded executable meaning with the checked types of its closed planning frame.
///
/// Trait adoption, inheritance and nominal closure preserve the statement sequence while substituting types.
/// These bindings therefore enter the key independently of the original executable payload.
pub(crate) fn recorded_meaning<'a>(frame: &'a PlanFrameWitness, body: &Body) -> Result<Cow<'a, str>, String> {
    qualified_meaning(&frame.meaning, body)
}

/// Qualify a source frame's checked meaning, recorded or captured, as `recorded_meaning` does.
fn qualified_meaning<'a>(meaning: &'a str, body: &Body) -> Result<Cow<'a, str>, String> {
    if recorded_source_frame(body) {
        return Ok(Cow::Borrowed(meaning));
    }
    let locals = body.locals.iter().map(|local| &local.ty).collect::<Vec<_>>();
    let parameters = body.params.iter().map(|parameter| &parameter.ty).collect::<Vec<_>>();
    let adoption = body
        .trait_default_instantiation
        .as_ref()
        .map(|adoption| (&adoption.receiver_type, &adoption.arguments));
    semantic_digest(&(
        meaning,
        &body.type_parameters,
        &body.nominal_instantiation,
        adoption,
        locals,
        parameters,
        &body.return_type,
        &body.checked_input_profile,
    ))
    .map(Cow::Owned)
    .map_err(|error| error.to_string())
}

/// Project the checked overload through the same signature used by the native declaration.
pub fn signed_template(body: &Body) -> Option<StableDeclarationId> {
    StableDeclarationId::from_canonical(body.canonical.as_ref()?, Some(body.checked_callable_signature()?), None)
}

/// Whether the compiled graph records this body as an owner: a module-level declaration, never a member.
pub fn graph_owner(body: &Body) -> bool {
    body.canonical
        .as_ref()
        .is_some_and(|identity| identity.namespace == SymbolNamespace::OrdinaryLexical)
}
