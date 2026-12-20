//! Declare the contextual input forwarder for a checked named function value.

use std::collections::{BTreeMap, BTreeSet};

use incan_mir_plan_native::{Callee, CalleeKind, EnumDeclaration, ExternalFunction, Parameter, PlanType, SourceSpan};
use incan_semantics_core::body_ir::{
    Body, CallableParamDefault, CallableTarget, Callee as SourceCallee, Rvalue, Statement, StatementKind,
};
use incan_semantics_core::{HirSourceSpan, IncanInputAccess, IncanType, SemanticSourceTargetKind};
use internal_models_native::namespace_nominal_records::{
    CallableItemFacts, CheckedOperandAccess, CheckedTextInput, ClosureBranch, NativeOperandFacts, OwnedCloneKind,
};

use crate::call_arguments::declare_call_parameter_type;
use crate::callable_adapters::{InputTransfer, adapter_argument, explicit_access, item_adapter_name};
use crate::callable_optionals::{OptionalAdapterHeader, optional_slot_layout};
use crate::checked_values::indexed_location;
use crate::closure_constructor::ClosureConstructor;
use crate::closure_evaluator::LiftedDeclaration;
use crate::closures::callable_signature;
use crate::function_frames::FrameSelection;
use crate::helper_sites::HelperSite;

/// Retain the checked target of a stateless item before its input or storage boundary selects a native adapter.
pub(crate) fn checked_named_item(
    owner: &Body,
    source: &Statement,
    statement: usize,
    branches: &[ClosureBranch],
) -> Option<CallableItemFacts> {
    let StatementKind::Assign {
        place,
        rvalue: Rvalue::Closure {
            captured_operands,
            body,
            ..
        },
    } = &source.kind
    else {
        return None;
    };
    if !body.function_item || !captured_operands.is_empty() || !body.capture_locals.is_empty() {
        return None;
    }
    let destination = crate::nominal_frames::whole_slot(place)?;
    let IncanType::Function { .. } = owner.locals.get(destination)?.ty.callable_view_signature() else {
        return None;
    };
    if let Some(target) = &body.original_callable {
        if !body.stmts.is_empty() || target.kind != SemanticSourceTargetKind::Function {
            return None;
        }
        return Some(CallableItemFacts {
            target: target.clone(),
            original: true,
            arguments: Vec::new(),
            destination,
            statement,
            branches: branches.to_vec(),
            start: source.span.start,
        });
    }
    let [
        Statement {
            kind:
                StatementKind::Call {
                    callee: SourceCallee::Function(CallableTarget::Named(target)),
                    ..
                },
            ..
        },
    ] = body.stmts.as_slice()
    else {
        return None;
    };
    let identity = target.canonical.as_ref()?;
    if identity.kind != SemanticSourceTargetKind::Function || target.builtin.is_some() {
        return None;
    }
    Some(CallableItemFacts {
        target: identity.clone(),
        original: false,
        arguments: target.type_args.clone(),
        destination,
        statement,
        branches: branches.to_vec(),
        start: source.span.start,
    })
}

/// Owning model slots and the stateless environments shared by a frame's typed value boundaries.
#[derive(Default)]
pub(crate) struct StoredItemUses {
    fields: BTreeMap<usize, Vec<StoredItemField>>,
    constructors: BTreeSet<String>,
    pointer_conversions: BTreeSet<String>,
    pending_pointer_uses: Vec<StoredPointerUse>,
    bound_arguments: BTreeMap<(usize, usize), PlanType>,
    named_materializations: BTreeSet<(usize, i64, i64)>,
    observed_items: BTreeSet<usize>,
    called_items: BTreeMap<usize, Vec<usize>>,
}

/// One storage boundary for which the checked input is a whole callable local.
struct StoredItemField {
    signature: Vec<PlanType>,
    exclusive: bool,
    span: SourceSpan,
}

/// A checked value boundary whose source may settle to an item, pointer, or already owned callable.
struct StoredPointerUse {
    local: usize,
    site: String,
    signature: Vec<PlanType>,
    exclusive: bool,
    span: SourceSpan,
}

impl StoredItemUses {
    /// Keep a whole callable source until its named-item and literal storage selection has settled.
    pub(crate) fn retain_pointer_use(
        &mut self,
        local: usize,
        site: &str,
        (signature, exclusive): (&[PlanType], bool),
        span: &SourceSpan,
    ) {
        self.pending_pointer_uses.push(StoredPointerUse {
            local,
            site: site.to_owned(),
            signature: signature.to_vec(),
            exclusive,
            span: span.clone(),
        });
    }

    /// Whether a checked value needs the same final storage selection as named item uses.
    pub(crate) fn has_pointer_uses(&self) -> bool {
        !self.pending_pointer_uses.is_empty()
    }

    /// Admit forwarding only for occurrences whose selected storage is still a pointer.
    pub(crate) fn declare_pointer_uses(
        &mut self,
        owner: &str,
        carriers: &BTreeMap<usize, PlanType>,
        helpers: &mut Vec<LiftedDeclaration>,
    ) -> Result<(), String> {
        use crate::closure_evaluator::PointerCallableFrame;

        for selected in std::mem::take(&mut self.pending_pointer_uses) {
            if self.has_named_materialization(selected.local, &selected.span) {
                continue;
            }
            match carriers.get(&(selected.local + 1)) {
                Some(PlanType::FunctionItem(name, actual)) if actual == &selected.signature => {
                    self.declare_constructor(
                        owner,
                        name,
                        (&selected.signature, selected.exclusive),
                        &selected.span,
                        helpers,
                    );
                }
                Some(carrier) if !matches!(carrier, PlanType::FunctionPointer(actual) if actual == &selected.signature) =>
                    {}
                _ => PointerCallableFrame::declare_once(
                    (owner, &selected.site, &selected.span),
                    (&selected.signature, selected.exclusive),
                    (&mut self.pointer_conversions, helpers),
                )?,
            }
        }
        Ok(())
    }

    /// Admit each needed forwarding helper once when several reached writes use the same checked storage.
    pub(crate) fn declare_pointer_conversions(
        &mut self,
        site: (&str, &str, &SourceSpan),
        source: &PlanType,
        target: &PlanType,
        intrinsics: &[EnumDeclaration],
        helpers: &mut Vec<LiftedDeclaration>,
    ) -> Result<(), String> {
        crate::closure_evaluator::PointerCallableFrame::declare_conversions(
            site,
            source,
            target,
            intrinsics,
            (&mut self.pointer_conversions, helpers),
        )
    }

    /// Keep a generator callback's named storage when a typed adapter receives the item.
    pub(crate) fn retain_observed_item(&mut self, input: &NativeOperandFacts) {
        if input.access == CheckedOperandAccess::Direct
            && input.fields.is_empty()
            && let CheckedTextInput::Local { slot, .. } = input.value
        {
            self.observed_items.insert(slot);
        }
    }

    /// Keep a named value's actual native item and any result slot its checked invocation initializes.
    pub(crate) fn retain_called_item(&mut self, receiver: usize, result: Option<usize>) {
        self.observed_items.insert(receiver);
        self.called_items.entry(receiver).or_default().extend(result);
    }

    /// Keep a checked field's exact erased signature without allocating a declaration for other input kinds.
    pub(crate) fn retain(&mut self, input: &NativeOperandFacts, expected: &PlanType, span: &SourceSpan) {
        self.retain_view(input, owned_signature(expected), span);
    }

    /// Keep a call's owning representation, including an erased temporary lent through an inferred shared input.
    pub(crate) fn retain_parameter(
        &mut self,
        input: &NativeOperandFacts,
        expected: &PlanType,
        access: IncanInputAccess,
        span: &SourceSpan,
    ) {
        self.retain_view(
            input,
            materialized_signature(expected, access).map(|signature| (signature, false)),
            span,
        );
    }

    /// Share the ABI selected for a written generic argument with the lexical lending helper at the same call site.
    pub(crate) fn retain_bound_parameter(
        &mut self,
        start: usize,
        input: &NativeOperandFacts,
        expected: &PlanType,
        access: IncanInputAccess,
        span: &SourceSpan,
    ) {
        self.retain_parameter(input, expected, access, span);
        if access == IncanInputAccess::Inferred
            && matches!(expected, PlanType::ExclusiveClosure(_) | PlanType::LendingClosure(_))
        {
            self.bound_arguments.insert((start, input.parameter), expected.clone());
        }
        // A pointer instance receives the named item itself, which its local stores as that item.
        if matches!(expected, PlanType::FunctionPointer(_)) {
            self.retain_observed_item(input);
        }
    }

    /// Tell a call site whether its exact local item already has a stateless environment at this use.
    pub(crate) fn has_named_materialization(&self, slot: usize, span: &SourceSpan) -> bool {
        self.named_materializations.contains(&(slot, span.line, span.column))
    }

    /// Consume the selected generic argument ABI once at its checked lexical boundary.
    pub(crate) fn take_bound_argument(&mut self, start: usize, slot: usize) -> Option<PlanType> {
        self.bound_arguments.remove(&(start, slot))
    }

    /// Retain the selected constructor field ABI for a checked carrier that stores a callable.
    pub(crate) fn retain_callable_carrier(&mut self, start: usize, slot: usize, expected: &PlanType) {
        self.bound_arguments.insert((start, slot), expected.clone());
    }

    /// Associate the checked whole source with its selected owning ABI.
    fn retain_view(&mut self, input: &NativeOperandFacts, view: Option<(&[PlanType], bool)>, span: &SourceSpan) {
        let CheckedTextInput::Local { slot, .. } = input.value else {
            return;
        };
        if input.access == CheckedOperandAccess::Direct
            && input.fields.is_empty()
            && let Some((signature, exclusive)) = view
        {
            self.fields.entry(slot).or_default().push(StoredItemField {
                signature: signature.to_vec(),
                exclusive,
                span: span.clone(),
            });
        }
    }

    /// Resolve contextual forwarders and stateless owning environments while callable source facts are borrowed.
    pub(crate) fn declare(
        &mut self,
        frame: &FrameSelection<'_>,
        items: &[CallableItemFacts],
        types: &[PlanType],
        intrinsics: &[EnumDeclaration],
        (owner, line_starts): (&str, &[i64]),
        externals: &mut Vec<ExternalFunction>,
        carriers: &mut BTreeMap<usize, PlanType>,
    ) -> Result<Vec<LiftedDeclaration>, String> {
        let mut repeated_slots = BTreeSet::new();
        let mut slots = BTreeSet::new();
        for item in items {
            if (item.original
                || self.fields.contains_key(&item.destination)
                || self.observed_items.contains(&item.destination))
                && !slots.insert(item.destination)
            {
                repeated_slots.insert(item.destination);
            }
        }
        let mut helpers = Vec::new();
        for item in items {
            let target = types
                .get(item.destination + 1)
                .ok_or("checked named callable has no destination carrier")?;
            let span = indexed_location(line_starts, &HirSourceSpan::new(item.start, item.start), frame.file);
            let adapter = ItemAdapter::declare(frame, item, target, intrinsics, owner, &span, externals)?;
            let local_view = owned_signature(target);
            let fields = if local_view.is_none() && !repeated_slots.contains(&item.destination) {
                self.fields.remove(&item.destination).unwrap_or_default()
            } else {
                Vec::new()
            };
            // The emitted store holds an adapter as its own item, as it holds an observed or original item.
            let observed = (item.original || adapter.is_some() || self.observed_items.contains(&item.destination))
                && !repeated_slots.contains(&item.destination)
                && matches!(target, PlanType::FunctionPointer(_));
            if observed || local_view.is_some() || !fields.is_empty() {
                let selected = match &adapter {
                    Some(adapter) => Some(SelectedItem {
                        name: adapter.name.clone(),
                        has_defaults: adapter.provides_defaults,
                        signature: callable_signature(target)?,
                    }),
                    None => native_item(frame, item, intrinsics)?,
                };
                if let Some(SelectedItem {
                    name,
                    has_defaults,
                    signature: actual,
                }) = selected
                {
                    if observed {
                        if let Some(result) = actual.last()
                            && let Some(destinations) = self.called_items.get(&item.destination)
                        {
                            for &destination in destinations {
                                if let Some(ty) = types.get(destination + 1)
                                    && crate::callable_calls::retains_callable_result(result, || {
                                        matches!(ty, PlanType::FunctionPointer(_))
                                    })
                                {
                                    carriers.insert(destination + 1, result.clone());
                                }
                            }
                        }
                        carriers.insert(
                            item.destination + 1,
                            PlanType::FunctionItem(name.clone(), actual.clone()),
                        );
                    }
                    for (signature, exclusive, site, is_use) in fields
                        .iter()
                        .map(|field| (field.signature.as_slice(), field.exclusive, &field.span, true))
                        .chain(local_view.map(|(s, e)| (s, e, &span, false)))
                    {
                        if let Some(name) = self.adapted_item(
                            owner,
                            &name,
                            has_defaults,
                            &actual,
                            (signature, exclusive),
                            intrinsics,
                            site,
                            &mut helpers,
                        )? {
                            self.declare_constructor(owner, &name, (signature, exclusive), site, &mut helpers);
                            if is_use && actual == signature {
                                self.named_materializations
                                    .insert((item.destination, site.line, site.column));
                            }
                        }
                    }
                }
            }
            if let Some(adapter) = adapter {
                helpers.push(LiftedDeclaration::ItemAdapter(adapter));
            }
        }
        Ok(helpers)
    }

    /// Prepare a stateless adapter only when the view changes an input to a presence slot or omits it entirely.
    #[allow(clippy::too_many_arguments)] // The two checked signatures share one declaration owner and source site.
    fn adapted_item(
        &mut self,
        owner: &str,
        name: &str,
        has_defaults: bool,
        actual: &[PlanType],
        (signature, exclusive): (&[PlanType], bool),
        intrinsics: &[EnumDeclaration],
        span: &SourceSpan,
        helpers: &mut Vec<LiftedDeclaration>,
    ) -> Result<Option<String>, String> {
        if actual == signature || !has_defaults {
            return Ok(Some(name.to_owned()));
        }
        let Some(((result, inputs), (caller_result, caller_inputs))) = actual.split_last().zip(signature.split_last())
        else {
            return Ok(None);
        };
        if result != caller_result
            || caller_inputs.len() > inputs.len()
            || caller_inputs.iter().zip(inputs).any(|(caller, input)| {
                caller != input && optional_slot_layout(intrinsics, caller).is_none_or(|(_, payload)| payload != input)
            })
        {
            return Ok(None);
        }
        let (adapter, constructor) = OptionalAdapterHeader::declare(
            owner,
            CalleeKind::Planned(name.to_owned()),
            name,
            signature,
            exclusive,
            span,
        )?;
        if self.constructors.insert(constructor.signature().name.to_owned()) {
            helpers.extend([
                LiftedDeclaration::OptionalAdapter(adapter),
                LiftedDeclaration::Constructor(constructor),
            ]);
        }
        Ok(None)
    }

    /// Select a stateless literal's owning constructor only for fields that accept the selected item's ABI.
    pub(crate) fn declare_literal(
        &mut self,
        destination: usize,
        carrier: &PlanType,
        owner: &str,
        helpers: &mut Vec<LiftedDeclaration>,
    ) {
        let PlanType::FunctionItem(name, actual) = carrier else {
            return;
        };
        if let Some(fields) = self.fields.remove(&destination) {
            for field in fields {
                if &field.signature == actual {
                    self.declare_constructor(owner, name, (&field.signature, field.exclusive), &field.span, helpers);
                }
            }
        }
    }

    /// Reuse one zero-capture environment when several exact field uses select the same callback and view.
    pub(crate) fn declare_constructor(
        &mut self,
        owner: &str,
        name: &str,
        (signature, exclusive): (&[PlanType], bool),
        span: &SourceSpan,
        helpers: &mut Vec<LiftedDeclaration>,
    ) {
        let constructor = ClosureConstructor::for_named_item(owner, name, signature, exclusive, span);
        if self.constructors.insert(constructor.signature().name.to_owned()) {
            helpers.push(LiftedDeclaration::Constructor(constructor));
        }
    }
}

/// An inferred argument may materialize an erased owner directly or before lending exact storage.
pub(crate) fn materialized_signature(expected: &PlanType, access: IncanInputAccess) -> Option<&[PlanType]> {
    match (access, expected) {
        (IncanInputAccess::Inferred, PlanType::Closure(signature)) => Some(signature),
        (IncanInputAccess::InferredShared, PlanType::ScalarRef(referent))
            if let [PlanType::Closure(signature)] = referent.as_slice() =>
        {
            Some(signature)
        }
        _ => None,
    }
}

/// The erased ABI for a reusable stored environment, including its receiver mode.
fn owned_signature(ty: &PlanType) -> Option<(&[PlanType], bool)> {
    match ty {
        PlanType::Closure(signature) => Some((signature, false)),
        PlanType::ExclusiveClosure(signature) => Some((signature, true)),
        _ => None,
    }
}

/// Name the same local callback used by function-item lowering, with its checked applied arguments.
fn native_item(
    frame: &FrameSelection<'_>,
    item: &CallableItemFacts,
    intrinsics: &[EnumDeclaration],
) -> Result<Option<SelectedItem>, String> {
    if item.original {
        return declare_original_item(frame, item, intrinsics).map(Some);
    }
    let Some(target) = frame.module.body_for_canonical_target(&item.target).or_else(|| {
        let position = frame.program.body_indices.unique(&item.target)?;
        frame.module.bodies.get(position)
    }) else {
        return Ok(None);
    };
    let template = target;
    let closed;
    let target = if item.arguments.is_empty() {
        target
    } else {
        let arguments = crate::frame_call_types::close_arguments(frame, &item.arguments)?;
        closed = crate::type_parameters::instantiate_declaration(target, &arguments, &[])?;
        &closed
    };
    let name = crate::async_::evaluator_name(frame.module, target);
    let generator = frame.program.recorded.is_generator(template)?;
    select_item_abi(frame, target, name, generator, intrinsics).map(Some)
}

/// Resolve an original item from the owning decorator recipe and the current initializer's checked arguments.
fn declare_original_item(
    frame: &FrameSelection<'_>,
    item: &CallableItemFacts,
    intrinsics: &[EnumDeclaration],
) -> Result<SelectedItem, String> {
    use crate::decorator_caches::{DecoratorFrame, validate_binding_policy};
    use incan_semantics_core::body_ir::DecoratedInitialization;

    let binding = frame
        .module
        .decorated_bindings
        .iter()
        .find(|binding| binding.original_body.canonical.as_ref() == Some(&item.target))
        .ok_or("checked original item has no owning decorator")?;
    validate_binding_policy(binding)?;
    let template = &binding.original_body;
    let closed;
    let target = if binding.initialization == DecoratedInitialization::PerInstantiation {
        if frame.role != DecoratorFrame::Initializer || frame.body.canonical.as_ref() != Some(&item.target) {
            return Err("checked original item is outside its closed decorator initializer".into());
        }
        closed = crate::type_parameters::instantiate_declaration(template, frame.type_arguments, &[])?;
        &closed
    } else {
        template
    };
    let name = crate::function_items::original_item_name(frame.module, target);
    let generator = frame.program.recorded.is_generator_for_role(
        template,
        incan_semantics_core::executable_representation::CheckedBodyRole::OriginalCallable,
    )?;
    select_item_abi(frame, target, name, generator, intrinsics)
}

/// A checked item's physical symbol, signature and permission to omit defaulted inputs.
struct SelectedItem {
    name: String,
    signature: Vec<PlanType>,
    has_defaults: bool,
}

/// Select the same source declaration ABI before either a named environment or its call result acquires storage.
fn select_item_abi(
    frame: &FrameSelection<'_>,
    target: &Body,
    mut name: String,
    generator: bool,
    intrinsics: &[EnumDeclaration],
) -> Result<SelectedItem, String> {
    let mut signature = crate::function_items::checked_item_abi(&target.params, target, generator, |ty| {
        crate::layout_types::native_source_type(
            &frame.program.constructors,
            &frame.program.nominals,
            &frame.program.enums,
            frame.unions,
            ty,
            intrinsics,
            frame.file,
        )
    })?;
    if target.is_async {
        name.push_str("__incan_future");
        let output = signature.last_mut().ok_or("checked future item has no result")?;
        *output = PlanType::Future(vec![output.clone()]);
    }
    let has_defaults = target
        .params
        .iter()
        .any(|param| !matches!(param.default, CallableParamDefault::Required));
    Ok(SelectedItem {
        name,
        signature,
        has_defaults,
    })
}

/// Native signature and injected operations selected for one contextual named-item adapter.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct ItemAdapter {
    name: String,
    parameters: Vec<Parameter>,
    result: PlanType,
    span: SourceSpan,
    effects: Vec<Callee>,
    provides_defaults: bool,
}

impl ItemAdapter {
    /// Close the original and contextual signatures, preparing the corresponding argument transfers.
    pub(crate) fn declare(
        frame: &FrameSelection<'_>,
        item: &CallableItemFacts,
        contextual: &PlanType,
        intrinsics: &[EnumDeclaration],
        owner: &str,
        span: &SourceSpan,
        externals: &mut Vec<ExternalFunction>,
    ) -> Result<Option<Self>, String> {
        // The decorator passes the checked original's own signature. Any contextual conversion belongs to its use.
        if item.original {
            return Ok(None);
        }
        let Some(IncanType::Function { params: parameters, .. }) = frame
            .body
            .locals
            .get(item.destination)
            .map(|local| local.ty.callable_view_signature())
        else {
            return Err("checked named item lost its contextual inputs".into());
        };
        let target = frame.module.body_for_canonical_target(&item.target).or_else(|| {
            if let Some(position) = frame.program.body_indices.unique(&item.target) {
                return frame.module.bodies.get(position);
            }
            frame
                .module
                .loaf_callables
                .iter()
                .find(|call| call.canonical == item.target)?
                .declaration_frame()
        });
        let Some(target) = target else { return Ok(None) };
        let provides_defaults = target
            .params
            .iter()
            .any(|param| !matches!(param.default, CallableParamDefault::Required));
        let explicit = provides_defaults
            || parameters
                .iter()
                .any(|parameter| explicit_access(parameter.input_access));
        // Only a frame that takes a collection owned, or a generic frame that may, can copy a lent collection input.
        if !explicit && !target.params.iter().any(|param| param.native_owned) && target.type_parameters.is_empty() {
            return Ok(None);
        }

        let closed;
        let target = if item.arguments.is_empty() {
            target
        } else {
            let arguments = item
                .arguments
                .iter()
                .map(|ty| crate::type_parameters::substitute(ty, &frame.body.type_parameters, frame.type_arguments))
                .collect::<Result<Vec<_>, _>>()?;
            closed = crate::type_parameters::instantiate_declaration(target, &arguments, &[])?;
            &closed
        };
        let contextual = callable_signature(contextual)?;
        let Some((result, provided)) = contextual.split_last() else {
            return Err("checked named item lost its contextual return type".into());
        };
        if target.params.len() != provided.len() || parameters.len() != provided.len() {
            return Ok(None);
        }
        let mut required = Vec::with_capacity(target.params.len());
        for source in &target.params {
            required.push(declare_call_parameter_type(
                frame.program,
                target.into(),
                source,
                frame.unions,
                intrinsics,
                frame.file,
            )?);
        }
        let accesses = parameters
            .iter()
            .map(|parameter| parameter.input_access)
            .collect::<Vec<_>>();
        if !explicit && !InputTransfer::copies_any(provided, &required, &accesses) {
            return Ok(None);
        }
        let mut differs = false;
        let mut effects = Vec::new();
        for (((provided, access), source), required) in provided.iter().zip(accesses).zip(&target.params).zip(required)
        {
            let transfer = InputTransfer::select(provided, &required, access, source.input_access)?;
            differs |= *provided != required;
            declare_transfer(frame, transfer, provided, span, externals, &mut effects)?;
        }
        if !differs {
            return Ok(None);
        }
        let suffix = HelperSite::closure_suffix(&item.branches, item.statement);
        Ok(Some(Self {
            name: item_adapter_name(owner, &suffix),
            parameters: provided
                .iter()
                .enumerate()
                .map(|(index, ty)| adapter_argument(index, ty, span))
                .collect(),
            result: result.clone(),
            span: span.clone(),
            effects,
            provides_defaults,
        }))
    }

    /// Lend the exact adapter header before any of the enclosing executable is authorized.
    pub(crate) fn signature(&self) -> crate::OrdinaryFrameSignature<'_> {
        crate::OrdinaryFrameSignature {
            name: &self.name,
            parameters: &self.parameters,
            yield_parameter: None,
            return_type: &self.result,
            span: &self.span,
            is_async: false,
            attributes: &[],
            signature_lifetimes: &[],
            generic_loans: &[],
            retained_result_source: -1,
            injected_call: None,
            native_effects: crate::NativeFrameEffects::independent(&self.effects),
            rust_items: &[],
            future_callee: None,
        }
    }
}

/// Admit the native loan or materialization of one selected forwarded argument.
fn declare_transfer(
    frame: &FrameSelection<'_>,
    transfer: InputTransfer,
    provided: &PlanType,
    span: &SourceSpan,
    externals: &mut Vec<ExternalFunction>,
    effects: &mut Vec<Callee>,
) -> Result<(), String> {
    match transfer {
        InputTransfer::Direct | InputTransfer::Borrow => {}
        InputTransfer::ViewList => {
            let (leaf, depth) = crate::lists::list_shape(provided).ok_or("callable list view lost its carrier")?;
            let element = crate::lists::list_element(&leaf, depth);
            externals.push(crate::operand_borrows::list_slice_declaration(
                PlanType::ListRef(leaf, depth),
                &[element],
                false,
                span,
            )?);
        }
        InputTransfer::Materialize => {
            if let Some(copy) = crate::frame_collection_uses::declare_collection_copy(provided, span)? {
                externals.push(copy);
            } else if let Some(kind) = crate::frame_clone_uses::declare_copy_carrier(
                frame,
                provided.clone(),
                OwnedCloneKind::Value,
                span,
                externals,
            ) {
                effects.push(Callee {
                    kind,
                    span: span.clone(),
                });
            }
        }
    }
    Ok(())
}
