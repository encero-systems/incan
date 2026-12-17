//! Checked callable frames that contribute nominal layouts without adding executable bodies.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::convert::Infallible;

use incan_semantics_core::body_ir::{
    ArgumentElement, Body, BodyIrModule, Callee, Constant, LocalOrigin, MethodTarget, Operand, PlaceElem,
    StaticInitializer,
};
use incan_semantics_core::{CanonicalSymbolId, IncanType, SemanticSourceTargetKind, SymbolOrigin};
pub(crate) use internal_models_native::namespace_nominal_records::SelectedMember;
use internal_models_native::namespace_nominal_records::{FrameMemberRead, FrameMemberReceiver, NominalFrameFacts};

use crate::native_type_identity::ConstructorIndex;
use crate::nominal_records::RecordedLayouts;
use crate::type_parameters::{
    UNBOUND_TYPE_PARAMETER, indexed_associated_type_arguments, instantiated_layout_types, substitute,
};

mod calls;
use calls::{GenericCall, visit_nominal_calls};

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
    fn instantiated(body: &'a Body, arguments: &[IncanType], recorded: &'a RecordedLayouts) -> Result<Self, String> {
        let (locals, result) = instantiated_layout_types(body, arguments)?;
        Ok(Self::Instantiated {
            template: body,
            locals,
            result,
            facts: recorded.namespace_frame(body)?.map(|frame| frame.facts),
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
                let _: Result<(), Infallible> = visit_nominal_calls(&body.block.stmts, &mut |callee, args| {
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

/// Keep one positioned source fact per unambiguous owner above the executable frame's statement boundary.
pub fn namespace_nominal_frames(module: &BodyIrModule) -> Vec<NominalFrameFacts> {
    let mut owners = BTreeMap::new();
    for body in &module.bodies {
        if records_nominal_frame(body) {
            owners
                .entry(body.direct_call_id.path())
                .and_modify(|previous| *previous = None)
                .or_insert(Some(body));
        }
    }
    owners
        .into_iter()
        .filter_map(|(owner, body)| {
            let body = body?;
            let mut generic_calls = Vec::new();
            let mut member_reads = Vec::new();
            let _: Result<(), Infallible> = visit_nominal_calls(&body.block.stmts, &mut |callee, args| {
                if let Some(read) = member_read(callee, args) {
                    member_reads.push(read);
                }
                if let Some(call) = GenericCall::from_callee(callee) {
                    generic_calls.push(call.record());
                }
                Ok(())
            });
            Some(NominalFrameFacts {
                owner: owner.to_owned(),
                canonical: body.canonical.clone()?,
                local_count: body.locals.len(),
                generic_calls,
                demands: internal_models_native::namespace_nominal_records::FrameDemandFacts {
                    generator: body.is_generator(),
                    receiver_aliases: crate::class_inheritance::receiver_alias_edges(body),
                    carriers: crate::carrier_reads::record_carrier_reads(body),
                    members: member_reads,
                },
            })
        })
        .collect()
}

/// Capture the same selected receiver input in a form that can be resolved after specialization.
fn member_read(callee: &Callee, args: &[ArgumentElement]) -> Option<FrameMemberRead> {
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
pub fn instantiated_nominal_frames<'a>(
    constructors: &ConstructorIndex,
    module: &'a BodyIrModule,
    recorded: &'a RecordedLayouts,
) -> Result<Vec<NominalFrame<'a>>, String> {
    let mut frames = Vec::new();
    let mut pending = ScheduledFrames::default();
    for body in &module.bodies {
        if body.type_parameters.is_empty() {
            schedule_frame(
                constructors,
                module,
                body,
                Some(recorded),
                (&[], &[]),
                &mut pending,
                &[],
            )?;
        }
    }
    for body in computed_static_frames(module) {
        schedule_frame(constructors, module, body, None, (&[], &[]), &mut pending, &[])?;
    }
    while let Some(request) = pending.pending.pop_front() {
        // This inventory closes layout types only; executable callable ownership is selected by call lowering. A
        // method or property whose owner placeholders the recorded arguments leave open grants no layout; every other
        // instantiation failure is refused.
        match NominalFrame::instantiated(request.body, &request.arguments, recorded) {
            Ok(frame) => frames.push(frame),
            Err(error) => {
                if owner_dependent(request.body) && error.starts_with(UNBOUND_TYPE_PARAMETER) {
                    continue;
                }
                return Err(error);
            }
        }
        let Some(identity) = &request.body.canonical else {
            return Err("unsupported Body IR nominal frame without canonical identity".into());
        };
        let mut ancestry = request.ancestors.clone();
        ancestry.push(identity.render_compact());
        schedule_frame(
            constructors,
            module,
            request.body,
            Some(recorded),
            (&request.body.type_parameters, &request.arguments),
            &mut pending,
            &ancestry,
        )?;
    }
    Ok(frames)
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
    recorded: Option<&RecordedLayouts>,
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
        if matches!(call.receiver, Some(IncanType::Generic { base, .. })
            if base == incan_lang::lang::callables::ARGUMENTS_PROJECTION)
            && crate::model_values::is_json_protocol_member(target, "from_json")
        {
            // The checked JSON derive belongs to the argument model selected at the call's instantiation.
            return Ok(());
        }
        let associated;
        let type_args = if call.receiver.is_some() {
            associated = indexed_associated_type_arguments(constructors, call.receiver, call.arguments)?;
            associated.as_slice()
        } else {
            call.arguments
        };
        schedule_call(module, target, type_args, names, arguments, pending, ancestors)
    };
    if let Some(recorded) = recorded
        && let Some(frame) = recorded.namespace_frame(body)?
    {
        for call in &frame.facts.generic_calls {
            schedule(GenericCall::from_record(call), frame.rebound_calls)?;
        }
        return Ok(());
    }
    visit_nominal_calls(&body.block.stmts, &mut |callee, _| {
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
    });
    Ok(())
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
