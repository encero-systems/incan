//! The checked inputs that key a body's plan product, shared by ordinary frames and closed generic instances.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use incan_mir_plan_native::{SourceSpan, native_crate, source_span};
use incan_semantics_core::body_ir::{Body, BodyIrModule};
use incan_semantics_core::executable_representation::CheckedBodyRole;
use incan_semantics_core::native_positions::SourceCoordinate;
use incan_semantics_core::semantic_digest::{PreparedFrameScope, semantic_digest};
use incan_semantics_core::stable_identity::StableDeclarationId;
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
    /// Assemble a records key from checked meaning and the existing witness's node count, independently of newly
    /// placed geometry. A restored declaration can carry less body data than that witness, so its count stays fixed.
    #[allow(clippy::too_many_arguments)]
    fn recorded(
        meaning: &str,
        name: &str,
        span: SourceSpan,
        positions: Cow<'a, [(i64, i64)]>,
        nodes: usize,
        overflow_checks: bool,
        witness: &str,
        generation: &str,
    ) -> Self {
        let mut key = record_scalar_inputs(meaning, name, &span, overflow_checks, witness, nodes);
        key.push(generation.to_owned());
        Self { key, span, positions }
    }

    /// Place the authenticated producer's coordinates only after the existing key inputs have been fixed.
    fn placed(mut self, span: Option<SourceSpan>) -> Self {
        if let Some(span) = span {
            self.span = span;
        }
        self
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
    let mut digests = FrameDigests::default();
    for (body, role) in module.executable_roles() {
        let owner = role.record_node(&body.direct_call_id);
        if admitted.contains(owner.as_ref()) {
            let starts = lines.get_or_insert_with(|| line_starts(source));
            frames.extend(plan_frame(body, owner.path(), starts, &mut digests));
        }
    }
    frames.sort_unstable_by(|left, right| left.owner.cmp(&right.owner));
    frames
}

#[cfg(test)]
thread_local! {
    static FRAME_DIGESTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Count actual plan-frame meaning computations on this test thread.
#[cfg(test)]
pub(crate) fn computed_frame_digests() -> usize {
    FRAME_DIGESTS.with(std::cell::Cell::get)
}

/// Prepared scope bytes belong only to one frame-admission operation. Each entry retains its Arc, so its address
/// cannot be reused until all frames have been visited. Known or retained frames create no entry.
#[derive(Default)]
pub(crate) struct FrameDigests {
    scopes: HashMap<usize, PreparedFrameScope>,
}

impl FrameDigests {
    /// Prepare a shared immutable scope once and hash only the current body's remaining fields through serde.
    fn digest(&mut self, body: &Body) -> Option<String> {
        let scope = &body.named_type_identities;
        let prepared = match self.scopes.entry(std::sync::Arc::as_ptr(scope).addr()) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => entry.insert(PreparedFrameScope::new(scope).ok()?),
        };
        prepared.digest(body).ok()
    }
}

/// Know one checked body by its meaning and its nodes' places in the source, under its role's record address. A body
/// without a checked identity or a meaning has no such facts.
pub(crate) fn plan_frame(
    body: &Body,
    owner: &str,
    lines: &[i64],
    digests: &mut FrameDigests,
) -> Option<PlanFrameWitness> {
    body.canonical.as_ref()?;
    #[cfg(test)]
    FRAME_DIGESTS.with(|count| count.set(count.get() + 1));
    let meaning = digests.digest(body)?;
    plan_frame_with_meaning(body, owner, lines, meaning)
}

/// Place an authenticated full-frame meaning at the current source coordinates without recomputing it.
pub(crate) fn plan_frame_with_meaning(
    body: &Body,
    owner: &str,
    lines: &[i64],
    meaning: String,
) -> Option<PlanFrameWitness> {
    let canonical = body.canonical.as_ref()?;
    let span = indexed_location(lines, &body.span, "");
    Some(PlanFrameWitness {
        owner: owner.to_owned(),
        declaration: signed_template(body).map_or_else(
            || encode_checked_declaration_identity(canonical),
            |identity| identity.render_compact(),
        ),
        meaning,
        line: span.line,
        column: span.column,
        positions: indexed_body_positions(body, lines, "", &span),
    })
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
    ordinary_product_inputs_with_published_source(
        context,
        body,
        source,
        file,
        overflow_checks,
        products,
        admitted,
        records,
        generation,
        unchecked,
        recorded,
        None,
    )
}

/// The producer index used by a frozen generic, independently of the canonical file in its existing product key.
#[derive(Clone, Copy)]
pub(crate) struct PublishedProductSource<'a> {
    /// Authenticated producer coordinates, borrowed until an eligible product needs placement.
    pub source: &'a incan_semantics_core::executable_representation::PublishedSource,
    /// The canonical producer library whose registry supplies the native filename.
    pub library: &'a str,
}

/// Bind published geometry while preparing the product, so the cold path never builds a discarded position map.
/// The key retains the canonical file and the recorded witness's node count; only placement uses producer geometry.
#[allow(clippy::too_many_arguments)]
pub(crate) fn ordinary_product_inputs_with_published_source<'a>(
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
    published: Option<PublishedProductSource<'_>>,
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
            let span = source_span(file, frame.line, frame.column);
            let (placed, positions) = product_position_map(body, source, file, &span, Some(frame), published);
            return Ok(Some(
                ProductInputs::recorded(
                    &meaning,
                    &name,
                    span,
                    positions,
                    frame.positions.len(),
                    overflow_checks,
                    witness,
                    profile,
                )
                .placed(placed),
            ));
        }
        if recorded.is_deferred(body)? {
            return Ok(None);
        }
        let Ok(meaning) = semantic_digest(body) else {
            return Ok(None);
        };
        let span = location(&body.span, source, file);
        let (placed, positions) = product_position_map(body, source, file, &span, None, published);
        let nodes = positions.len();
        return Ok(Some(
            ProductInputs::recorded(
                &meaning,
                &name,
                span,
                positions,
                nodes,
                overflow_checks,
                witness,
                profile,
            )
            .placed(placed),
        ));
    }
    if recorded.is_deferred(body)? {
        return Ok(None);
    }
    // The cold scalar witness includes all checked fields and physical positions; only its digest enters the graph.
    let Ok(encoded) = postcard::to_allocvec(body) else {
        return Ok(None);
    };
    let span = location(&body.span, source, file);
    let exact = format!("sha256:{}", hex::encode(Sha256::digest(&encoded)));
    let key = scalar_inputs(&exact, &name, &span, overflow_checks, witness);
    let (placed, positions) = match published {
        Some(_) => product_position_map(body, source, file, &span, None, published),
        None => (None, Cow::Borrowed(&[][..])),
    };
    Ok(Some(ProductInputs { key, span, positions }.placed(placed)))
}

/// Build a fresh position map once from the selected producer index, or borrow the existing authored witness.
/// A cold authored body indexes its own text; a published body never reads that text or creates a throwaway map.
fn product_position_map<'a>(
    body: &Body,
    source: &str,
    file: &str,
    owner: &SourceSpan,
    frame: Option<&'a PlanFrameWitness>,
    published: Option<PublishedProductSource<'_>>,
) -> (Option<SourceSpan>, Cow<'a, [(i64, i64)]>) {
    if let Some(published) = published {
        let file = published.source.native_file(published.library);
        let starts = &published.source.index.starts;
        let span = indexed_location(starts, &body.span, &file);
        let positions = indexed_body_positions(body, starts, &file, &span);
        return (Some(span), Cow::Owned(positions));
    }
    let positions = match frame {
        Some(frame) => Cow::Borrowed(frame.positions.as_slice()),
        None => Cow::Owned(body_position_map(body, source, file, owner)),
    };
    (None, positions)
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

/// Lend the frame that the selected graph, or else the unit itself, knows by its meaning and its nodes' places.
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
    /// The body's checked meaning and node places, with the checker's witness of the inputs that it was checked
    /// against.
    Positioned {
        witness: Option<&'a str>,
        meaning: Cow<'a, str>,
        placement: NativePlacement<'a>,
    },
    /// The identity that another source published the body under, when no meaning and node places are known for it.
    Lease(Option<&'a str>, CheckedExecutableIdentity<'a>),
    /// A dependency's authenticated receiver template closed over one of this unit's classes. Neither unit's sources
    /// hold the instantiation, so the unit lowers it live and its checked meaning is the input.
    Inherited(&'a str),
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

/// Name the executable that a role's body is read from, without opening it. A body that its declaration still holds has
/// no such input.
///
/// The body's meaning and node places name it, from the graph or from the unit's own checked frame, which are also what
/// the product key reads. A published body that the checker has no witness for, or whose frame isn't known, is named by
/// its publication.
pub(crate) fn native_executable_input<'a>(
    records: &'a RecordedLayouts,
    body: &Body,
    role: CheckedBodyRole,
    witness: Option<&'a str>,
    file: &'a str,
) -> Result<Option<NativeExecutableInput<'a>>, String> {
    let Some(source) = records.executable_source(body, role)? else {
        return Ok(None);
    };
    let published = source.identity_for_role(body, role)?;
    if (witness.is_some() || published.is_none())
        && let Some(frame) = positioned_role(records, body, role)?
    {
        return Ok(Some(NativeExecutableInput::Positioned {
            witness,
            meaning: recorded_meaning(frame, body)?,
            placement: NativePlacement {
                file,
                line: frame.line,
                column: frame.column,
                positions: &frame.positions,
            },
        }));
    }
    Ok(published.map(|identity| NativeExecutableInput::Lease(witness, identity)))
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

#[cfg(test)]
mod tests {
    use super::{FrameDigests, plan_frame, plan_frame_with_meaning, semantic_digest};
    use crate::checked_values::line_starts;
    use crate::tests::bodies::empty_body;
    use incan_semantics_core::body_ir::{IdentityScope, Statement, StatementKind};
    use incan_semantics_core::semantic_digest::PreparedFrameScope;
    use incan_semantics_core::{
        CanonicalSymbolId, HirSourceSpan, IncanPrimitiveType, IncanType, SemanticSourceTargetKind,
    };
    use std::collections::BTreeMap;
    use std::sync::Arc;

    /// Prepared nominal bytes preserve complete frame bytes across owners, scopes, placements and semantic edits.
    #[test]
    fn prepared_frame_scope_preserves_each_owner_digest() -> Result<(), Box<dyn std::error::Error>> {
        // ---- Shared, extended and empty checked scopes ----
        let identity = CanonicalSymbolId::module_declaration(
            vec!["dependency".into()],
            "Value",
            SemanticSourceTargetKind::Model,
            HirSourceSpan::new(1, 100).with_expansion(Some([3; 32])),
        );
        let scope = IdentityScope::share(BTreeMap::from([
            ("Value".into(), identity.clone()),
            ("Alias".into(), identity),
        ]));
        let mut digests = FrameDigests::default();
        let lines = line_starts("é\nabcdefghij\nklmnopqrst\n");
        let mut prior = None;
        for (index, scope) in [
            Arc::clone(&scope),
            Arc::clone(&scope),
            IdentityScope::with_native(
                &scope,
                Arc::new(BTreeMap::from([(
                    "Native".into(),
                    CanonicalSymbolId::module_declaration(
                        vec!["runtime".into()],
                        "Carrier",
                        SemanticSourceTargetKind::Model,
                        HirSourceSpan::new(0, 10),
                    ),
                )])),
            ),
            IdentityScope::share(BTreeMap::new()),
        ]
        .into_iter()
        .enumerate()
        {
            // ---- Complete frame equivalence after placement and meaning edits ----
            let mut body = empty_body("frame");
            body.named_type_identities = scope;
            body.canonical = Some(CanonicalSymbolId::module_declaration(
                vec!["app".into()],
                "frame",
                SemanticSourceTargetKind::Function,
                body.span,
            ));
            for span in [HirSourceSpan::new(3, 10), HirSourceSpan::new(14, 21)] {
                body.span = span;
                Arc::make_mut(&mut body.block).stmts.push(Statement {
                    kind: StatementKind::Continue,
                    span: span.with_expansion(Some([7; 32])),
                });
                let expected = plan_frame_with_meaning(&body, "owner", &lines, semantic_digest(&body)?)
                    .ok_or("original frame is absent")?;
                let actual = plan_frame(&body, "owner", &lines, &mut digests).ok_or("prepared frame is absent")?;
                assert_eq!(postcard::to_allocvec(&actual)?, postcard::to_allocvec(&expected)?);
                body.return_type = IncanType::Primitive(IncanPrimitiveType::Int);
                let edited = plan_frame(&body, "owner", &lines, &mut digests).ok_or("edited frame is absent")?;
                assert_eq!(edited.meaning, semantic_digest(&body)?);
                if actual.meaning != edited.meaning {
                    prior = Some(actual.meaning);
                }
            }
            // Two owners share one preparation; an extended or empty scope has its own exact byte stream.
            assert_eq!(digests.scopes.len(), if index == 0 { 1 } else { index });
        }
        assert!(prior.is_some(), "an owner edit must change its frame digest");

        // ---- Missing owners and mismatched immutable scopes ----
        let body = empty_body("unidentified");
        assert!(plan_frame(&body, "owner", &lines, &mut digests).is_none());
        assert_eq!(digests.scopes.len(), 3, "an unidentified body prepares nothing");
        let prepared = PreparedFrameScope::new(&scope)?;
        assert!(prepared.digest(&body).is_err(), "a different scope is refused");
        Ok(())
    }
}
