//! Checked callable frames that contribute nominal layouts without adding executable bodies.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::convert::Infallible;

use incan_semantics_core::body_ir::{
    ArgumentElement, Body, BodyIrModule, Callee, Constant, DecoratedBinding, DecoratedInitialization, LocalOrigin,
    MethodTarget, Operand, Place, PlaceElem, Statement, StaticInitializer,
};
use incan_semantics_core::executable_representation::CheckedBodyRole;
use incan_semantics_core::{CanonicalSymbolId, IncanType, SemanticSourceTargetKind, SymbolOrigin};
pub(crate) use internal_models_native::namespace_nominal_records::SelectedMember;
use internal_models_native::namespace_nominal_records::{
    CloneCallFacts, CollectionCallFacts, CollectionCallKind, FrameFormatFacts, FrameMemberRead, FrameMemberReceiver,
    FrameStorageFacts, NativeCallFacts, NominalFrameFacts, OwnedCloneFacts, StaticMethodFacts,
};

use crate::native_type_identity::ConstructorIndex;
use crate::nominal_records::{RecordedLayouts, RecordedNominalFrame};
use crate::type_parameters::{
    UNBOUND_TYPE_PARAMETER, indexed_associated_type_arguments, instantiated_layout_types, substitute,
};

mod calls;
mod native_calls;
use calls::{GenericCall, visit_nominal_calls};
use internal_models_native::namespace_operation_sites::OperationInput;
use native_calls::selected_native_call;
pub(crate) use native_calls::{
    fixed_written_arguments, future_result_type, native_call, positioned_free_arguments, positioned_generic_arguments,
    positioned_receiver_method, positioned_source_arguments,
};

#[path = "nominal_frame_walk.rs"]
mod frame_walk;
pub(crate) use frame_walk::StatementSelection;
use frame_walk::{ReachedSites, StatementSites, visit_block};

#[path = "closure_frame_facts.rs"]
pub(crate) mod closure_frames;

#[path = "nominal_frame_projection.rs"]
mod projection;
pub use projection::namespace_nominal_frames;
pub(crate) use projection::{
    evaluator_owner, model_default_owner, project_default, project_lifted_scope, project_race_arm,
};

/// The storage and selected-member inputs of a nominal frame. Closing a generic's types does not copy its statements.
pub enum NominalFrame<'a> {
    /// Checked storage available directly from a source or dependency that built executable Body IR.
    Authored(&'a Body),
    /// Checked declaration storage with the original statement-derived member demands.
    Projected(&'a Body, &'a NominalFrameFacts),
    /// The checked result of an in-request instantiation, with its template's executable statements still borrowed.
    Instantiated {
        template: &'a Body,
        locals: Vec<IncanType>,
        result: IncanType,
        facts: Option<&'a NominalFrameFacts>,
    },
}

impl<'a> NominalFrame<'a> {
    /// Select the authored body or its exact statement-derived planning record for this frame.
    pub fn checked(body: &'a Body, recorded: &'a RecordedLayouts) -> Result<Self, String> {
        Ok(recorded
            .namespace_frame(body)?
            .map_or(Self::Authored(body), |selection| Self::Projected(body, selection.facts)))
    }

    /// Close a checked generic frame's storage while borrowing the member calls from its original block.
    fn instantiated(
        body: &'a Body,
        role: CheckedBodyRole,
        arguments: &[IncanType],
        recorded: &'a RecordedLayouts,
    ) -> Result<Self, String> {
        let (locals, result) = instantiated_layout_types(body, arguments)?;
        Ok(Self::Instantiated {
            template: body,
            locals,
            result,
            facts: selected_role(recorded, body, role)?.map(|frame| frame.facts),
        })
    }

    /// Borrow one checked local's effective type for member selection.
    fn local_type(&self, index: usize) -> &IncanType {
        match self {
            Self::Authored(body) | Self::Projected(body, _) => &body.locals[index].ty,
            Self::Instantiated { locals, .. } => &locals[index],
        }
    }

    /// Borrow the type of the declaring receiver used for nominal ownership.
    pub fn receiver(&self) -> Option<&IncanType> {
        let has_receiver = match self {
            Self::Authored(body) | Self::Projected(body, _) | Self::Instantiated { template: body, .. } => body
                .locals
                .first()
                .is_some_and(|local| matches!(local.origin, LocalOrigin::Receiver { .. })),
        };
        has_receiver.then(|| self.local_type(0))
    }

    /// Lend the instantiated result when one was closed, or the checked authored result otherwise.
    pub fn result(&self) -> &IncanType {
        match self {
            Self::Authored(body) | Self::Projected(body, _) => &body.return_type,
            Self::Instantiated { result, .. } => result,
        }
    }

    /// Lend each effective local type in stable slot order.
    pub fn local_types(&self) -> impl Iterator<Item = &IncanType> {
        let count = match self {
            Self::Authored(body) | Self::Projected(body, _) => body.locals.len(),
            Self::Instantiated { locals, .. } => locals.len(),
        };
        (0..count).map(|index| self.local_type(index))
    }

    /// Inventory selected member identities without admitting unused protocol defaults.
    pub fn retain_called_members(&self, types: &MemberReceiverTypes<'_>, selected: &mut Vec<SelectedMember>) {
        match self {
            Self::Projected(_, facts) | Self::Instantiated { facts: Some(facts), .. } => {
                for member in &facts.demands.members {
                    let receiver = match &member.receiver {
                        FrameMemberReceiver::Local(index) => Some(Cow::Borrowed(self.local_type(*index))),
                        FrameMemberReceiver::Fields { local, path } => {
                            types.fields(self.local_type(*local), path.iter().map(Some))
                        }
                        FrameMemberReceiver::Token(ty) => Some(Cow::Borrowed(ty)),
                    };
                    if let Some(receiver) = receiver {
                        retain_member(&member.target, &receiver, selected);
                    }
                }
            }
            Self::Authored(body) | Self::Instantiated { template: body, .. } => {
                let _: Result<(), Infallible> = visit_nominal_calls(&body.block.stmts, &mut |callee, args, _| {
                    retain_member_call(self, callee, args, types, selected);
                    Ok(())
                });
            }
        }
    }
}

/// Resolve checked receiver fields before native storage slots exist, using the same nominal declarations as layout.
pub struct MemberReceiverTypes<'a> {
    /// The joined checked declarations, before nominal specialization removes their templates.
    pub module: &'a BodyIrModule,
    /// Constructor positions in those declarations.
    pub constructors: &'a ConstructorIndex,
}

impl MemberReceiverTypes<'_> {
    /// Follow canonical source fields through the active frame's closed storage type.
    fn fields<'a, 'field>(
        &self,
        root: &'a IncanType,
        fields: impl Iterator<Item = Option<&'field CanonicalSymbolId>>,
    ) -> Option<Cow<'a, IncanType>> {
        let mut ty = Cow::Borrowed(root);
        for field in fields {
            ty = Cow::Owned(self.field_type(&ty, field?)?);
        }
        Some(ty)
    }

    /// Substitute the receiver layout's checked arguments into one authenticated field's declared type.
    fn field_type(&self, owner: &IncanType, field: &CanonicalSymbolId) -> Option<IncanType> {
        let mut owner = owner;
        while let IncanType::Ref(inner) | IncanType::RefMut(inner) = owner {
            owner = inner;
        }
        let (position, arguments) = match owner {
            IncanType::Named(name) => (self.constructors.owners.get(name)?, &[][..]),
            IncanType::Generic { base, args } => (self.constructors.generic_owners.get(base)?, args.as_slice()),
            _ => return None,
        };
        let declaration = self.module.nominal_declarations.get(*position)?;
        let slot = declaration
            .field_identities
            .iter()
            .position(|identity| identity == field)?;
        let ty = declaration.field_types.get(slot)?;
        substitute(ty, &declaration.type_parameters, arguments).ok()
    }
}

/// A checked stored-field step contributes its declaration identity to the receiver path.
fn receiver_field(step: &PlaceElem) -> Option<&CanonicalSymbolId> {
    match step {
        PlaceElem::Field { canonical, .. } => canonical.as_ref(),
        _ => None,
    }
}

/// Visit directly selected runtime calls while checked control flow fixes their order.
pub(crate) fn visit_runtime_calls<'a>(
    declarations: impl Fn(&CanonicalSymbolId) -> Option<&'a Body>,
    body: &'a Body,
    mut visit: impl FnMut(&str, usize),
) {
    visit_declared_inputs(
        declarations,
        (body, &body.block.stmts),
        None,
        &FrameStorageFacts::default(),
        None,
        |input, start, _| {
            if let DeclaredFrameInput::Runtime(path)
            | DeclaredFrameInput::TypedRuntime(path, _)
            | DeclaredFrameInput::JsonWriter(path, _) = input
            {
                visit(path, start);
            }
        },
        None,
    )
}

/// Exact checked effects that require independently injected native declarations.
pub(crate) enum FrameNativeUse<'a> {
    /// An admitted foreign ABI at its checked source position.
    Foreign(&'a incan_semantics_core::body_ir::CheckedForeignCall),
    /// A pure type-level field-table operation.
    FieldTable(&'a incan_semantics_core::body_ir::TypeMetadataTarget),
    /// A clone selected for a checked whole receiver.
    Clone(&'a CloneCallFacts),
    /// An implicit nominal copy selected by a value boundary or pattern binding.
    OwnedClone(&'a OwnedCloneFacts),
    /// An actual native guard needed by a checked static method, at its operation address when it has one.
    StaticMethod(
        &'a StaticMethodFacts,
        Option<internal_models_native::namespace_operation_sites::OperationAddress>,
    ),
}

/// Select foreign declarations and metadata only from their exact checked operations.
pub(crate) fn checked_native_use<'a>(callee: &'a Callee, args: &[ArgumentElement]) -> Option<FrameNativeUse<'a>> {
    use incan_semantics_core::body_ir::TypeMetadataOperation;
    match callee {
        Callee::CheckedForeign(target) => Some(FrameNativeUse::Foreign(target)),
        Callee::TypeMetadata(target) if target.operation == TypeMetadataOperation::Fields && args.is_empty() => {
            Some(FrameNativeUse::FieldTable(target))
        }
        _ => None,
    }
}

/// The native linkage input selected by a reached checked statement.
pub(crate) enum DeclaredFrameInput<'a> {
    /// A fixed runtime signature shared by the declared and emitted operation.
    Runtime(&'static str),
    /// A selected runtime formatter or call at its checked operation input.
    PositionedRuntime(
        &'static str,
        internal_models_native::namespace_operation_sites::OperationInput,
    ),
    /// Runtime facade whose exact native signature reads one checked carrier slot.
    TypedRuntime(&'static str, usize),
    /// The JSON writer a checked `json_stringify` call names at its primary input: a stored operand's slot closes
    /// the writer's instantiation, and a literal names a fixed writer.
    JsonWriter(&'static str, Option<usize>),
    /// An exact checked call whose linkage can depend on its destination and argument contract.
    Call(&'a Callee, &'a [ArgumentElement], Option<&'a Place>),
    /// A canonical call whose checked operands and result have already been selected.
    SelectedCall(NativeCallFacts),
    /// Checked collection operation and the slot that determines its native declaration.
    Collection(CollectionCallFacts),
    /// An indexed value whose checked operand position must supply its read ABI.
    IndexedValue(CollectionCallFacts, OperationInput),
    /// A selected race also lends the exact authored evaluator inputs during declaration preparation.
    Race(CollectionCallFacts, [&'a incan_semantics_core::body_ir::RaceArm; 2]),
    /// Checked plain-local clone whose native carrier is selected after closing its receiver.
    Clone(CloneCallFacts),
    /// A formatting site belonging to this executable.
    Format(OperationInput, FrameFormatFacts),
    /// Literal interpolation part, recorded even though it has no native input or effect.
    FormatText(usize),
    /// Stored authority for an implicit copy.
    OwnedClone(OwnedCloneFacts),
    /// Checked borrower of a whole static model's native guard.
    StaticMethod(StaticMethodFacts),
    /// Whole checked static snapshot read.
    StaticAccess(
        internal_models_native::namespace_nominal_records::StaticAccessFacts,
        Option<OperationInput>,
    ),
    /// A structural field written under the owning static cell's exclusive guard.
    StaticWrite(internal_models_native::namespace_nominal_records::StaticFieldWriteFacts),
    /// A shared guarded call on a dictionary or set retained by the static.
    StaticCollectionRead(
        internal_models_native::namespace_nominal_records::StaticCollectionReadFacts,
        Option<OperationInput>,
    ),
    /// Path of one directly selected, named Rust constant operand.
    RustItem(&'a str),
}

/// Project the native dependencies selected by checked statements, including their operand preparation.
pub(crate) fn visit_declared_inputs<'a, 'visit>(
    declarations: impl Fn(&CanonicalSymbolId) -> Option<&'a Body>,
    (body, statements): (&'a Body, &'a [Statement]),
    generator: Option<bool>,
    storage: &FrameStorageFacts,
    statics: Option<&[incan_semantics_core::body_ir::StaticDeclaration]>,
    mut visit: impl FnMut(DeclaredFrameInput<'a>, usize, Option<frame_walk::ReachedStatement<'_>>),
    reached: Option<&'visit mut StatementSites<'a, 'visit>>,
) {
    let generator = generator.map_or_else(std::cell::OnceCell::new, std::cell::OnceCell::from);
    let mut reached = ReachedSites {
        branches: Vec::new(),
        text_loops: Vec::new(),
        visit: reached,
        named_return_source: None,
    };
    let mut cursors = BTreeMap::new();
    visit_block(
        body,
        statements,
        Some(body.block.scope),
        false,
        &mut false,
        &mut |statement, site| {
            let mut visit = |input, start| visit(input, start, site);
            let start = statement.span.start;
            if let Some(result) = site.and_then(|site| site.match_result) {
                if let incan_semantics_core::body_ir::StatementKind::Assign { place, .. } = &statement.kind
                    && let Some(boundary) =
                        crate::frame_collection_uses::checked_value_store(body, place, result, start)
                {
                    visit(DeclaredFrameInput::Collection(boundary), start);
                }
                return;
            }
            if let Some(site) = site
                && let Some(generator) = site.generator_expression
            {
                visit_generator_expression(site, generator, start, &mut visit);
                return;
            }
            let active_loops = site
                .filter(|site| !site.inside_unsafe)
                .map_or(&[] as &[(usize, usize)], |site| site.text_loops);
            let text_loops = storage.text_loops.as_deref().unwrap_or(&[]);
            let cached = |slot| {
                crate::frame_text_reads::checked_string_root(body, slot)
                    && active_loops.iter().any(|&active| {
                        crate::text_positions::loop_roots(text_loops, active)
                            .binary_search(&slot)
                            .is_ok()
                    })
            };
            if let incan_semantics_core::body_ir::StatementKind::Loop { body } = &statement.kind {
                if site.is_some_and(|site| !site.inside_unsafe) {
                    for &slot in crate::text_positions::loop_roots(text_loops, (body.scope.0 as usize, start)) {
                        if !cached(slot) {
                            visit(
                                DeclaredFrameInput::TypedRuntime(crate::text_positions::CHECKPOINT_STORAGE_PATH, slot),
                                start,
                            );
                        }
                    }
                }
                return;
            }

            visit_statement_storage(body, statement, site, statics, &mut visit);
            visit_collection_inputs(body, statement, site, storage, &mut cursors, &cached, &mut visit);
            if let incan_semantics_core::body_ir::StatementKind::Call {
                callee,
                args,
                destination,
                ..
            } = &statement.kind
            {
                visit_call_inputs(
                    body,
                    (callee, args, destination.as_ref()),
                    start,
                    site,
                    statics,
                    &generator,
                    &declarations,
                    &cached,
                    &mut visit,
                );
            } else {
                use incan_semantics_core::body_ir::{Rvalue, StatementKind};
                let input = match &statement.kind {
                    StatementKind::Assign {
                        rvalue: Rvalue::Use(input),
                        ..
                    }
                    | StatementKind::Return { value: Some(input) } => Some(input),
                    _ => None,
                };
                if let Some(copy) =
                    input.and_then(|source| crate::frame_collection_uses::checked_field_clone(source, start))
                {
                    visit(DeclaredFrameInput::Collection(copy), start);
                }
                crate::runtime_calls::visit_checked_statement_facades(
                    body,
                    &statement.kind,
                    &storage.polls,
                    |path, position| {
                        let input = match (site, position) {
                            (Some(_), Some(position)) => DeclaredFrameInput::PositionedRuntime(path, position),
                            _ => DeclaredFrameInput::Runtime(path),
                        };
                        visit(input, start);
                    },
                );
                if let Some(frame_walk::ReachedStatement { position, branches, .. }) = site
                    && let Some(statics) = statics
                    && let Some(write) =
                        crate::frame_static_writer::checked_field_write(statement, statics, position, branches)
                {
                    visit(DeclaredFrameInput::StaticWrite(write), start);
                }
            }
        },
        Some(&mut reached),
    );
}

/// Project a generator's source into the owning reached statement's selected carrier.
fn visit_generator_expression<'a>(
    site: frame_walk::ReachedStatement<'_>,
    generator: crate::frame_generator_expressions::GeneratorExpressionSite<'_>,
    start: usize,
    visit: &mut impl FnMut(DeclaredFrameInput<'a>, usize),
) {
    use crate::frame_generator_expressions::GeneratorFirstSource;
    use incan_semantics_core::body_ir::OwnershipFact;
    use internal_models_native::namespace_nominal_records::{FrozenGeneratorFacts, GeneratorExpressionFacts};

    let kind = match generator.source {
        GeneratorFirstSource::Frozen(source) => CollectionCallKind::FrozenGenerator(FrozenGeneratorFacts {
            source: source.clone(),
            item: generator.item,
            statement: site.position,
            branches: site.branches.to_vec(),
        }),
        GeneratorFirstSource::Local(source) => {
            let may_move = matches!(source, Operand::Place(read) if read.fact == OwnershipFact::Move);
            let Some(source) = crate::frame_native_operands::checked_operand(0, source) else {
                return;
            };
            CollectionCallKind::GeneratorExpression(GeneratorExpressionFacts {
                source,
                may_move,
                item: generator.item,
                statement: site.position,
                branches: site.branches.to_vec(),
            })
        }
    };
    visit(
        DeclaredFrameInput::Collection(CollectionCallFacts {
            local: generator.result,
            kind,
            text_literal: None,
            start,
        }),
        start,
    );
}

mod declared_inputs;
use declared_inputs::{visit_call_inputs, visit_collection_inputs, visit_statement_storage};

/// Project the lifted evaluator's formatting uses from its own reached statements.
pub(crate) fn closure_format_uses(owner: &Body, statements: &[Statement]) -> Vec<FrameFormatFacts> {
    let mut formats = Vec::new();
    visit_block(
        owner,
        statements,
        None,
        false,
        &mut false,
        &mut |statement, site| {
            if site.is_some_and(|site| site.match_result.is_none()) {
                crate::frame_format_uses::visit_format_uses(owner, statement, |format| {
                    if let crate::frame_format_uses::FormatInput::Value(_, format) = format {
                        formats.push(format);
                    }
                });
            }
        },
        None,
    );
    formats
}

/// Keep only a plain local's declaration index, independently of any projected storage.
pub(crate) fn whole_slot(place: &Place) -> Option<usize> {
    place
        .projection
        .is_empty()
        .then_some(place.local_id()?)
        .map(|local| local.index())
}

/// Capture the same selected receiver input in a form that can be resolved after specialization.
pub(crate) fn member_read(callee: &Callee, args: &[ArgumentElement]) -> Option<FrameMemberRead> {
    if let Some((target, receiver)) = crate::stored_members::checked_shape_receiver(callee, args) {
        return Some(FrameMemberRead {
            target: target.clone(),
            receiver: FrameMemberReceiver::Token(receiver.clone()),
        });
    }
    let Callee::Method(target) = callee else { return None };
    let ArgumentElement::One(operand) = args.first()? else {
        return None;
    };
    let receiver = match operand {
        Operand::Constant(Constant::TypeToken(ty)) => FrameMemberReceiver::Token(ty.clone()),
        Operand::Place(read) => {
            let local = read.place.local_id()?.index();
            if read.place.projection.is_empty() {
                FrameMemberReceiver::Local(local)
            } else {
                FrameMemberReceiver::Fields {
                    local,
                    path: read
                        .place
                        .projection
                        .iter()
                        .map(|step| receiver_field(step).cloned())
                        .collect::<Option<_>>()?,
                }
            }
        }
        _ => return None,
    };
    Some(FrameMemberRead {
        target: target.canonical.clone()?,
        receiver,
    })
}

/// Keep each checked target and receiver pair once in first-use order.
fn retain_member(identity: &CanonicalSymbolId, receiver: &IncanType, selected: &mut Vec<SelectedMember>) {
    if !selected
        .iter()
        .any(|retained| retained.identity == *identity && retained.receiver == *receiver)
    {
        selected.push(SelectedMember {
            identity: identity.clone(),
            receiver: receiver.clone(),
        });
    }
}

/// Exclude planner-derived frames whose storage may differ from their checked source template.
fn records_nominal_frame(body: &Body) -> bool {
    body.canonical
        .as_ref()
        .is_some_and(|identity| matches!(identity.origin, SymbolOrigin::Module(_) | SymbolOrigin::Package { .. }))
        && body.nominal_instantiation.is_empty()
        && body.trait_default_instantiation.is_none()
}

/// Retain the checked receiver and identity of a selected method call.
fn retain_member_call(
    body: &NominalFrame<'_>,
    callee: &Callee,
    args: &[ArgumentElement],
    types: &MemberReceiverTypes<'_>,
    selected: &mut Vec<SelectedMember>,
) {
    if let Callee::Method(target) = callee
        && let Some(ArgumentElement::One(first)) = args.first()
    {
        collect_member_target(body, target, first, types, selected);
    }
}

/// Record a method target's canonical identity with the receiver type its first argument proves, once per identity and
/// receiver; an unproven receiver or a target without an identity adds nothing.
fn collect_member_target(
    body: &NominalFrame<'_>,
    target: &MethodTarget,
    operand: &Operand,
    types: &MemberReceiverTypes<'_>,
    selected: &mut Vec<SelectedMember>,
) {
    if let Some(identity) = &target.canonical
        && let Some(receiver) = selected_operand_type(body, operand, types)
    {
        retain_member(identity, &receiver, selected);
    }
}

/// Read a type token, local or checked stored-field receiver without materializing its executable place.
fn selected_operand_type<'a>(
    body: &'a NominalFrame<'_>,
    value: &'a Operand,
    types: &MemberReceiverTypes<'_>,
) -> Option<Cow<'a, IncanType>> {
    match value {
        Operand::Constant(Constant::TypeToken(ty)) => Some(Cow::Borrowed(ty)),
        Operand::Constant(_) => None,
        Operand::Place(read) => {
            let root = body.local_type(read.place.local_id()?.index());
            types.fields(root, read.place.projection.iter().map(receiver_field))
        }
    }
}

/// One canonical source callable and the checked arguments closing its frame, with its call ancestry.
struct ScheduledFrame<'a> {
    body: &'a Body,
    arguments: Vec<IncanType>,
    ancestors: Vec<String>,
    decoration: Option<&'a DecoratedBinding>,
}

/// A checked callable application that needs no separate receiver or callable-storage selection.
pub(crate) struct ClosedCallable {
    /// The positioned template declaration selected by the checked call.
    pub(crate) template: CanonicalSymbolId,
    /// Arguments closed against all enclosing binders.
    pub(crate) arguments: Vec<IncanType>,
}

impl<'a> ScheduledFrame<'a> {
    /// A closed decorated wrapper materializes its original and one initializer under separate checked roles.
    fn roles(&self) -> impl Iterator<Item = (&'a Body, CheckedBodyRole)> {
        std::iter::once((self.body, CheckedBodyRole::Callable)).chain(self.decoration.into_iter().flat_map(|binding| {
            std::iter::once((&binding.original_body, CheckedBodyRole::OriginalCallable)).chain(
                binding
                    .initializer
                    .as_deref()
                    .map(|body| (body, CheckedBodyRole::DecoratorInitializer)),
            )
        }))
    }
}

/// Drain layout requests in discovery order while retaining only exact checked keys after processing.
#[derive(Default)]
struct ScheduledFrames<'a> {
    pending: VecDeque<ScheduledFrame<'a>>,
    seen: BTreeSet<(CanonicalSymbolId, Vec<IncanType>)>,
    declarations: Option<HashMap<&'a CanonicalSymbolId, Option<&'a Body>>>,
}

/// Visit checked return, parameter and local types at their owning declarations in published order.
pub fn declaration_storage(module: &BodyIrModule) -> impl Iterator<Item = &IncanType> {
    module
        .loaf_callables
        .iter()
        .filter_map(|callable| callable.declaration_frame())
        .flat_map(|body| {
            std::iter::once(&body.return_type)
                .chain(body.params.iter().map(|parameter| &parameter.ty))
                .chain(body.locals.iter().map(|local| &local.ty))
        })
}

/// Borrow the executable bodies of computed statics in declaration order.
pub(crate) fn computed_static_frames(module: &BodyIrModule) -> impl Iterator<Item = &Body> {
    module
        .static_declarations
        .iter()
        .filter_map(|declaration| match &declaration.initial {
            StaticInitializer::Computed(body) => Some(body.as_ref()),
            _ => None,
        })
}

/// Prepare only newly closed callable frames. Complete scheduling before the caller consumes the layout inputs.
pub(crate) fn instantiated_nominal_frames<'a>(
    constructors: &ConstructorIndex,
    module: &'a BodyIrModule,
    recorded: &'a RecordedLayouts,
    mut callables: Option<&mut Vec<ClosedCallable>>,
) -> Result<Vec<NominalFrame<'a>>, String> {
    let mut frames = Vec::new();
    let mut pending = ScheduledFrames::default();
    for (body, role) in module.executable_roles() {
        if role == CheckedBodyRole::StaticInitializer || body.type_parameters.is_empty() {
            schedule_frame(
                constructors,
                module,
                body,
                selected_role(recorded, body, role)?,
                (&[], &[]),
                &mut pending,
                &[],
            )?;
        }
    }
    while let Some(request) = pending.pending.pop_front() {
        let Some(identity) = &request.body.canonical else {
            return Err("unsupported Body IR nominal frame without canonical identity".into());
        };
        let mut ancestry = request.ancestors.clone();
        ancestry.push(identity.render_compact());
        if let Some(callables) = callables.as_deref_mut()
            && matches!(
                identity.kind,
                SemanticSourceTargetKind::Function | SemanticSourceTargetKind::Method
            )
            && !request
                .arguments
                .iter()
                .any(|ty| matches!(ty, IncanType::Function { .. }))
        {
            callables.push(ClosedCallable {
                template: identity.clone(),
                arguments: request.arguments.clone(),
            });
        }
        for (body, role) in request.roles() {
            // An unresolved owner binder contributes no layout. Every other instantiation failure is refused.
            match NominalFrame::instantiated(body, role, &request.arguments, recorded) {
                Ok(frame) => frames.push(frame),
                Err(error) if owner_dependent(body) && error.starts_with(UNBOUND_TYPE_PARAMETER) => continue,
                Err(error) => return Err(error),
            }
            schedule_frame(
                constructors,
                module,
                body,
                selected_role(recorded, body, role)?,
                (&body.type_parameters, &request.arguments),
                &mut pending,
                &ancestry,
            )?;
        }
    }
    Ok(frames)
}

/// Read layout demands under the same exact executable role used for this frame's checked body lease.
fn selected_role<'a>(
    recorded: &'a RecordedLayouts,
    body: &Body,
    role: CheckedBodyRole,
) -> Result<Option<RecordedNominalFrame<'a>>, String> {
    if role == CheckedBodyRole::Callable {
        recorded.namespace_frame(body)
    } else {
        recorded.namespace_role(body, role)
    }
}

/// Methods and properties close their owner's placeholders through the receiver; plain functions never do.
fn owner_dependent(body: &Body) -> bool {
    body.canonical
        .as_ref()
        .is_some_and(|identity| identity.kind != SemanticSourceTargetKind::Function)
}

/// Schedule generic layout demands from the selected nominal facts or an executable frame authored in this request.
fn schedule_frame<'a>(
    constructors: &ConstructorIndex,
    module: &'a BodyIrModule,
    body: &Body,
    facts: Option<RecordedNominalFrame<'_>>,
    (names, arguments): (&[String], &[IncanType]),
    pending: &mut ScheduledFrames<'a>,
    ancestors: &[String],
) -> Result<(), String> {
    let mut schedule = |call: GenericCall<'_>, rebound: Option<&BTreeMap<_, _>>| {
        let target = call.target.map(|target| {
            if call.rebindable {
                rebound.and_then(|moved| moved.get(target)).unwrap_or(target)
            } else {
                target
            }
        });
        let associated;
        let type_args = if call.receiver.is_some() {
            associated = indexed_associated_type_arguments(constructors, call.receiver, call.arguments)?;
            associated.as_slice()
        } else {
            call.arguments
        };
        schedule_call(module, target, type_args, names, arguments, pending, ancestors)
    };
    if let Some(frame) = facts {
        for call in &frame.facts.generic_calls {
            schedule(GenericCall::from_record(call), frame.rebound_calls)?;
        }
        return Ok(());
    }
    visit_nominal_calls(&body.block.stmts, &mut |callee, _, _| {
        if let Some(call) = GenericCall::from_callee(callee) {
            schedule(call, None)?;
        }
        Ok(())
    })
}

/// Queue a unique closed source call; unresolved binders and recursive ancestry contribute no layout.
fn schedule_call<'a>(
    module: &'a BodyIrModule,
    canonical: Option<&CanonicalSymbolId>,
    type_args: &[IncanType],
    names: &[String],
    arguments: &[IncanType],
    pending: &mut ScheduledFrames<'a>,
    ancestors: &[String],
) -> Result<(), String> {
    if type_args.is_empty() {
        return Ok(());
    }
    let Some(identity) = canonical else {
        return Ok(());
    };
    if identity.kind != SemanticSourceTargetKind::Function
        && identity.kind != SemanticSourceTargetKind::Method
        && identity.kind != SemanticSourceTargetKind::Property
    {
        return Ok(());
    }
    if ancestors.contains(&identity.render_compact()) {
        return Ok(());
    }
    let Some(body) = pending.checked_callable_body(module, identity)? else {
        return Ok(());
    };
    if body.type_parameters.is_empty() || body.type_parameters.len() != type_args.len() {
        return Ok(());
    }
    let mut closed = Vec::with_capacity(type_args.len());
    for argument in type_args {
        match substitute(argument, names, arguments) {
            Ok(value) => closed.push(value),
            // The only refusal is an unresolved binder, which contributes no layout.
            Err(_) => return Ok(()),
        }
    }
    if !closed_arguments(&closed) {
        return Ok(());
    }
    let key = (identity.clone(), closed.clone());
    if !pending.seen.insert(key) {
        return Ok(());
    }
    pending.pending.push_back(ScheduledFrame {
        body,
        arguments: closed,
        ancestors: ancestors.to_vec(),
        decoration: per_instantiation_binding(module, identity),
    });
    Ok(())
}

/// Lend the per-instance decorator that owns the application's additional checked roles.
pub(crate) fn per_instantiation_binding<'a>(
    module: &'a BodyIrModule,
    identity: &CanonicalSymbolId,
) -> Option<&'a DecoratedBinding> {
    per_instantiation_binding_index(module, identity).map(|index| &module.decorated_bindings[index])
}

/// Address the selected per-instance binding in the joined checked declaration roster.
pub(crate) fn per_instantiation_binding_index(module: &BodyIrModule, identity: &CanonicalSymbolId) -> Option<usize> {
    module.decorated_bindings.iter().position(|binding| {
        binding.initialization == DecoratedInitialization::PerInstantiation
            && binding.original_body.canonical.as_ref() == Some(identity)
    })
}

/// Require closed argument trees; native carrier admission validates the remaining type forms.
pub fn closed_arguments(arguments: &[IncanType]) -> bool {
    arguments.iter().all(closed_type)
}

/// Require every structural component to be closed, including borrowed referents and callable inputs and output.
pub fn closed_type(ty: &IncanType) -> bool {
    match ty {
        IncanType::TypeVar(_) | IncanType::SelfType | IncanType::Infer | IncanType::Unknown => false,
        IncanType::Generic { args, .. } => args.iter().all(closed_type),
        IncanType::Tuple(elements) => elements.iter().all(closed_type),
        IncanType::Ref(inner) | IncanType::RefMut(inner) | IncanType::TypeToken(inner) => closed_type(inner),
        IncanType::NativeArray { element, .. } => closed_type(element),
        IncanType::Function { params, return_type } => {
            params.iter().all(|parameter| closed_type(&parameter.ty)) && closed_type(return_type)
        }
        _ => true,
    }
}

impl<'a> ScheduledFrames<'a> {
    /// Index borrowed declarations on the first generic call and preserve the existing ambiguity rules.
    fn checked_callable_body(
        &mut self,
        module: &'a BodyIrModule,
        identity: &CanonicalSymbolId,
    ) -> Result<Option<&'a Body>, String> {
        let declarations = self.declarations.get_or_insert_with(|| {
            let mut declarations = HashMap::new();
            for body in &module.bodies {
                if let Some(canonical) = &body.canonical {
                    declarations
                        .entry(canonical)
                        .and_modify(|candidate| *candidate = None)
                        .or_insert(Some(body));
                }
            }
            declarations
        });
        match declarations.get(identity) {
            Some(Some(body)) => Ok(Some(body)),
            Some(None) if identity.kind == SemanticSourceTargetKind::Function => {
                Err("unsupported Body IR ambiguous canonical nominal frame".into())
            }
            _ => Ok(None),
        }
    }
}
