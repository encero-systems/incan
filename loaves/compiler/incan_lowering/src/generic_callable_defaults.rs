//! Specialize calls that omit arguments of a statically retained generic function item.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::sync::Arc;

use incan_lang::lang::callables;
use incan_mir_plan_native::{CallableDefaultSourceRecord, PlanType};
use incan_semantics_core::IncanType;
use incan_semantics_core::body_ir::{
    ArgumentBinding, ArgumentElement, Body, BodyIrModule, BoundArgument, CallableParam, CallableParamDefault,
    CallableTarget, Callee, DefaultComputation, LocalId, NamedCallableTarget, Operand, OperandAccess, OwnershipFact,
    Rvalue, Statement, StatementKind, StorageAccess,
};
use incan_semantics_core::semantic_digest::semantic_digest;
use incan_semantics_core::stable_identity::StableDeclarationId;

use crate::body_index::BodyIndex;
use crate::compiler_record_adapters::{checked_type, native_checked_type};
use crate::frame::Builder;
use crate::function_frames::FrameSelection;
use crate::function_items::ItemDefaultSource;
use crate::generic_callables::argument_storage;
use crate::instance_products::template_position;
use crate::method_calls::is_std_primitives_method;
use crate::plan_indices::plan_index;
use crate::plan_product_inputs::signed_template;
use crate::program_context::ProgramContext;
use internal_models_native::namespace_nominal_records::{CallableSupplier, FrameDemandFacts, NativeCallFacts};

/// Default authority for one generic parameter. Its portable identity excludes source positions.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub(crate) struct GenericCallableDefault {
    pub(crate) slot: usize,
    supplier: String,
    pub(crate) source: ItemDefaultSource,
    omitted: Vec<usize>,
    witness: String,
}

impl GenericCallableDefault {
    /// An ordinary request keeps source proof for replay, but it does not specialize the executable frame.
    pub(crate) fn demanded(&self) -> bool {
        !self.omitted.is_empty()
    }

    /// Lend the durable identity shared by declaration scheduling and native instance naming.
    pub(crate) fn recipe_key(&self) -> (usize, &str, &[IncanType], Option<&str>, &[usize], &str) {
        (
            self.slot,
            &self.supplier,
            &self.source.arguments,
            self.source.provider_item.as_deref(),
            &self.omitted,
            &self.witness,
        )
    }
}

/// Retain the declaration of a named item even when a callee currently has no omissions. A body-only edit can
/// add a demand later. Replay must reject the earlier ordinary call when that happens.
pub(crate) fn named_default_suppliers(
    module: &BodyIrModule,
    builder: &Builder,
    template: &Body,
    arguments: &[ArgumentElement],
    binding: &ArgumentBinding,
) -> Result<Vec<GenericCallableDefault>, String> {
    let Some(bindings) = binding.slot_arguments() else {
        return Ok(Vec::new());
    };
    let mut defaults = Vec::new();
    for (argument, bound) in arguments.iter().zip(bindings) {
        let Some(parameter) = template.params.get(bound.slot) else {
            continue;
        };
        if !matches!(parameter.ty, IncanType::TypeVar(_)) {
            continue;
        }
        let Some((source, input_count)) = argument_supplier(builder, argument) else {
            continue;
        };
        let omitted = selected_omissions(module, &builder.program, template, bound.slot, input_count)?
            .into_iter()
            .collect::<Vec<_>>();
        let (supplier, witness) = supplier_witness(module, Some(&builder.program), source, &omitted)?;
        defaults.push(GenericCallableDefault {
            slot: bound.slot,
            supplier,
            source: source.clone(),
            omitted,
            witness,
        });
    }
    defaults.sort_by_key(|binding| binding.slot);
    Ok(defaults)
}

/// Read a named item or a frame parameter that still holds the exact statically selected item.
fn argument_supplier<'a>(builder: &'a Builder, argument: &ArgumentElement) -> Option<(&'a ItemDefaultSource, usize)> {
    let (source, signature) = match argument_storage(builder, argument)? {
        PlanType::FunctionItem(item, signature) => (builder.item_defaults.get(item)?, signature),
        PlanType::FunctionPointer(signature) => {
            let Some(Operand::Place(read)) = argument.as_one() else {
                return None;
            };
            let local = read.place.local_id()?;
            let (_, source) = builder
                .forwarded_callable_defaults
                .iter()
                .find(|(slot, _)| *slot == local)?;
            (source, signature)
        }
        _ => return None,
    };
    Some((source, signature.len().checked_sub(1)?))
}

/// One frame's directly omitted slots and the generic parameters it forwards the same immutable value to.
#[derive(Default)]
struct CallableUses<'a> {
    omitted: BTreeSet<usize>,
    forwarded: Vec<(&'a Body, LocalId)>,
}

/// Visit each reached generic parameter once, so a recursive forwarding cycle contributes its direct demand once.
fn omission_demand(
    module: &BodyIrModule,
    indices: &BodyIndex,
    template: &Body,
    local: LocalId,
    input_count: usize,
) -> Option<BTreeSet<usize>> {
    let mut pending = vec![(template, local)];
    let mut visited = BTreeSet::new();
    let mut omitted = BTreeSet::new();
    while let Some((body, local)) = pending.pop() {
        if !visited.insert((body.canonical.as_ref()?, local)) {
            continue;
        }
        let mut uses = CallableUses::default();
        if !scan_calls(&body.block.stmts, local, input_count, (module, indices), &mut uses) {
            if std::ptr::eq(body, template) {
                return None;
            }
            continue;
        }
        omitted.extend(uses.omitted);
        pending.extend(uses.forwarded);
    }
    Some(omitted)
}

/// Find omissions and exact forwarding through an immutable value. A write or mutable escape invalidates
/// the initial item identity.
fn scan_calls<'a>(
    statements: &[Statement],
    local: LocalId,
    input_count: usize,
    templates: (&'a BodyIrModule, &BodyIndex),
    uses: &mut CallableUses<'a>,
) -> bool {
    statements.iter().all(|statement| match &statement.kind {
        StatementKind::Call {
            destination,
            callee,
            args,
            ..
        } => {
            if destination.as_ref().and_then(|place| place.local_id()) == Some(local) {
                return false;
            }
            if let Some((binding, offset)) = selected_call(callee, args, local) {
                if let Some(slots) = omitted_slots(binding, input_count) {
                    uses.omitted.extend(slots);
                    return !args[offset..].iter().any(|arg| mutable_argument(arg, local));
                }
            }
            let forwarding = resolve_forwarding_target(templates, callee);
            for (position, argument) in args.iter().enumerate() {
                if let Some(forwarded) = forwarded_parameter(forwarding, position, argument, local) {
                    uses.forwarded.push(forwarded);
                } else if mutable_argument(argument, local) {
                    return false;
                }
            }
            true
        }
        StatementKind::Assign {
            rvalue: Rvalue::Match { arms, .. },
            ..
        } => {
            preserves_item(&statement.kind, local)
                && arms.iter().all(|arm| {
                    scan_calls(&arm.guard_stmts, local, input_count, templates, uses)
                        && scan_calls(&arm.body_stmts, local, input_count, templates, uses)
                })
        }
        StatementKind::If {
            then_block, else_block, ..
        } => {
            preserves_item(&statement.kind, local)
                && scan_calls(&then_block.stmts, local, input_count, templates, uses)
                && else_block
                    .as_ref()
                    .is_none_or(|block| scan_calls(&block.stmts, local, input_count, templates, uses))
        }
        StatementKind::Loop { body } | StatementKind::UnsafeRegion { body, .. } => {
            scan_calls(&body.stmts, local, input_count, templates, uses)
        }
        StatementKind::Await { .. } | StatementKind::Race { .. } | StatementKind::Yield { .. } => false,
        _ => preserves_item(&statement.kind, local),
    })
}

/// Use the checked storage-access inventory for every operand outside authenticated forwarding and invocation.
fn preserves_item(statement: &StatementKind, local: LocalId) -> bool {
    let mut preserves = true;
    statement.visit_storage_accesses(|access| {
        preserves &= match access {
            StorageAccess::Destination(place) => place.local_id() != Some(local),
            StorageAccess::Operand(Operand::Place(read), OperandAccess::Write) => read.place.local_id() != Some(local),
            StorageAccess::Unsupported => false,
            _ => true,
        };
    });
    preserves
}

/// Authenticate a generic free call before following the checked binding of any of its arguments.
fn resolve_forwarding_target<'a, 'b>(
    (module, indices): (&'a BodyIrModule, &BodyIndex),
    callee: &'b Callee,
) -> Option<(&'a Body, &'b [BoundArgument])> {
    let Callee::Function(CallableTarget::Named(target)) = callee else {
        return None;
    };
    if target.receiver_type.is_some() || target.type_args.is_empty() {
        return None;
    }
    let index = indices.unique(target.canonical.as_ref()?)?;
    Some((&module.bodies[index], target.binding.slot_arguments()?))
}

/// A checked argument filling a generic value slot carries the same function pointer by value.
/// A genuine reference parameter can change the caller's place and cannot carry this authority.
fn forwarded_parameter<'a>(
    target: Option<(&'a Body, &[BoundArgument])>,
    position: usize,
    argument: &ArgumentElement,
    local: LocalId,
) -> Option<(&'a Body, LocalId)> {
    let (body, bindings) = target?;
    let Operand::Place(read) = argument.as_one()? else {
        return None;
    };
    let parameter = body.params.get(bindings.get(position)?.slot)?;
    (read.place.projection.is_empty() && read.place.local_id() == Some(local) && forwards_callable_value(parameter))
        .then_some((body, parameter.local))
}

/// An inferred generic value slot can rebind its own parameter without replacing the caller's selected item.
pub(crate) fn forwards_callable_value(parameter: &CallableParam) -> bool {
    matches!(parameter.ty, IncanType::TypeVar(_))
        && parameter.input_access == incan_semantics_core::IncanInputAccess::Inferred
}

/// Recognize a checked standard Callable invocation of this exact place, including a retained local target.
pub(crate) fn selected_call<'a>(
    callee: &'a Callee,
    arguments: &'a [ArgumentElement],
    local: LocalId,
) -> Option<(&'a ArgumentBinding, usize)> {
    match callee {
        Callee::Method(target) if is_std_primitives_method(target, "traits", "callable", callables::METHOD_NAME) => {
            let Some(Operand::Place(read)) = arguments.first().and_then(ArgumentElement::as_one) else {
                return None;
            };
            (read.place.projection.is_empty() && read.place.local_id() == Some(local)).then_some((&target.binding, 1))
        }
        Callee::Function(CallableTarget::Local(target)) => (target.operand.place.projection.is_empty()
            && target.operand.place.local_id() == Some(local))
        .then_some((&target.binding, 0)),
        _ => None,
    }
}

/// Refuse to treat a mutable argument as an immutable record of the frame's initial callable.
fn mutable_argument(argument: &ArgumentElement, local: LocalId) -> bool {
    match argument {
        ArgumentElement::One(operand) | ArgumentElement::Named { operand, .. } => mutable_read(operand, local),
        ArgumentElement::Spread(spread) => mutable_read(&spread.source, local),
    }
}

/// Only an exclusive use can change a function item stored in this source parameter.
fn mutable_read(operand: &Operand, local: LocalId) -> bool {
    matches!(operand, Operand::Place(read) if read.fact == OwnershipFact::MutBorrow && read.place.local_id() == Some(local))
}

/// A checked argument binding carries its omissions; a wider supplied declaration adds its trailing optional slots.
fn omitted_slots(binding: &ArgumentBinding, input_count: usize) -> Option<Vec<usize>> {
    let (required_count, defaulted) = omission_binding(binding)?;
    if input_count < required_count {
        return None;
    }
    let mut omitted = defaulted.to_vec();
    omitted.extend(required_count..input_count);
    Some(omitted)
}

/// Keep the invocation's checked arity and omissions as facts independent of its future supplier.
pub(crate) fn omission_binding(binding: &ArgumentBinding) -> Option<(usize, &[usize])> {
    let (arguments, defaulted) = match binding {
        ArgumentBinding::Resolved {
            arguments,
            defaulted_slots,
        }
        | ArgumentBinding::ResolvedDeclarationOrder {
            arguments,
            defaulted_slots,
        } => (arguments, defaulted_slots),
        ArgumentBinding::UnresolvedPositional => return None,
    };
    Some((arguments.len() + defaulted.len(), defaulted))
}

/// Issue the same supplier identity as executable lowering, using only the producer's selected declaration facts.
pub(crate) fn declared_defaults(
    frame: &FrameSelection<'_>,
    call: &NativeCallFacts,
    target: &Body,
    facts: Option<&FrameDemandFacts>,
    forwarded: &[GenericCallableDefault],
) -> Result<Vec<GenericCallableDefault>, String> {
    let Some(supplies) = facts.and_then(|facts| facts.callable_defaults.supplies.get(&call.start)) else {
        return Ok(Vec::new());
    };
    let mut defaults = Vec::new();
    for selected in supplies {
        if !target
            .params
            .get(selected.parameter)
            .is_some_and(|parameter| matches!(parameter.ty, IncanType::TypeVar(_)))
        {
            continue;
        }
        let source = match &selected.source {
            CallableSupplier::Named(declaration, arguments) => {
                let provider_item = frame
                    .module
                    .loaf_callables
                    .iter()
                    .find(|callable| callable.canonical == *declaration)
                    .map(|callable| callable.item.clone());
                ItemDefaultSource {
                    declaration: declaration.clone(),
                    arguments: crate::frame_call_types::close_arguments(frame, arguments)?,
                    provider_item,
                }
            }
            CallableSupplier::Forwarded(slot) => {
                let Some(binding) = forwarded.iter().find(|binding| binding.slot == *slot) else {
                    continue;
                };
                binding.source.clone()
            }
        };
        let (_, arity) = default_target(frame.module, &source)?;
        let omitted = projected_omissions(frame.module, frame.program, target, selected.parameter, arity)?
            .ok_or("generic callable has no checked omission witness")?
            .into_iter()
            .collect::<Vec<_>>();
        let (supplier, witness) = supplier_witness(frame.module, Some(frame.program), &source, &omitted)?;
        defaults.push(GenericCallableDefault {
            slot: selected.parameter,
            supplier,
            source,
            omitted,
            witness,
        });
    }
    defaults.sort_by_key(|binding| binding.slot);
    Ok(defaults)
}

/// Traverse checked forwarding edges without opening the generic template or the supplied implementation.
fn projected_omissions(
    module: &BodyIrModule,
    program: &ProgramContext,
    target: &Body,
    parameter: usize,
    arity: usize,
) -> Result<Option<BTreeSet<usize>>, String> {
    let mut pending = vec![(target, parameter)];
    let mut seen = BTreeSet::new();
    let mut demand = BTreeSet::new();
    while let Some((template, parameter)) = pending.pop() {
        if !seen.insert((&template.direct_call_id, parameter)) {
            continue;
        }
        let Some(record) = program.recorded.namespace_frame(template)? else {
            return Ok(None);
        };
        let Some(uses) = record.facts.demands.callable_defaults.parameters.get(&parameter) else {
            return Ok(None);
        };
        if uses.mutable {
            if std::ptr::eq(template, target) {
                return Ok(Some(BTreeSet::new()));
            }
            continue;
        }
        for (required, explicit) in &uses.invokes {
            if *required <= arity {
                demand.extend(explicit.iter().copied());
                demand.extend(*required..arity);
            }
        }
        for (callee, parameter) in &uses.forwards {
            let callee = record.rebound_calls.and_then(|held| held.get(callee)).unwrap_or(callee);
            let Some(position) = program.body_indices.unique(callee) else {
                continue;
            };
            let body = &module.bodies[position];
            if body.params.get(*parameter).is_some_and(forwards_callable_value) {
                pending.push((body, *parameter));
            }
        }
    }
    Ok(Some(demand))
}

/// Prefer prepared omission facts. A resident body with no checked record still owns its executable.
fn selected_omissions(
    module: &BodyIrModule,
    program: &ProgramContext,
    template: &Body,
    slot: usize,
    arity: usize,
) -> Result<BTreeSet<usize>, String> {
    if let Some(omitted) = projected_omissions(module, program, template, slot, arity)? {
        return Ok(omitted);
    }
    if program.recorded.is_deferred(template)? {
        return Err("generic callable has no checked omission witness".into());
    }
    let parameter = template
        .params
        .get(slot)
        .ok_or("invalid generic callable default parameter")?;
    Ok(omission_demand(module, &program.body_indices, template, parameter.local, arity).unwrap_or_default())
}

/// Reuse the supplier's own checked default computations, with source coordinates excluded from the identity.
fn supplier_witness(
    module: &BodyIrModule,
    program: Option<&ProgramContext>,
    source: &ItemDefaultSource,
    omitted: &[usize],
) -> Result<(String, String), String> {
    let (supplier, defaults) = if let Some(item) = &source.provider_item {
        let declaration = module
            .loaf_callables
            .iter()
            .find(|callable| callable.canonical == source.declaration && &callable.item == item)
            .ok_or("missing checked provider callable default source")?;
        let stable = declaration
            .declaration_frame()
            .and_then(signed_template)
            .or_else(|| StableDeclarationId::from_canonical(&declaration.canonical, None, None))
            .ok_or("provider callable default source has no stable declaration")?;
        let slots = if let Some(body) = declaration.declaration_frame() {
            supplier_defaults(body, program, omitted)?
        } else {
            omitted
                .iter()
                .map(|&slot| {
                    declaration
                        .parameter_defaults
                        .get(slot)
                        .ok_or("invalid provider callable default slot")
                        .map(SupplierDefault::Inline)
                })
                .collect::<Result<_, _>>()?
        };
        (stable.render_compact(), slots)
    } else {
        let body = module
            .bodies
            .iter()
            .find(|body| body.canonical.as_ref() == Some(&source.declaration))
            .ok_or("missing checked callable default declaration")?;
        let stable = signed_template(body).ok_or("callable default source has no stable declaration")?;
        (stable.render_compact(), supplier_defaults(body, program, omitted)?)
    };
    if defaults
        .iter()
        .any(|default| matches!(default, SupplierDefault::Inline(CallableParamDefault::Required)))
    {
        return Err("generic callable source cannot omit a required parameter".into());
    }
    let witness = semantic_digest(&defaults).map_err(|error| error.to_string())?;
    Ok((supplier, witness))
}

/// Lend only the omitted computations, following their independent checked record when selected.
fn supplier_defaults<'a>(
    body: &'a Body,
    program: Option<&'a ProgramContext>,
    omitted: &[usize],
) -> Result<Vec<SupplierDefault<'a>>, String> {
    omitted
        .iter()
        .map(|&slot| {
            let default = &body.params.get(slot).ok_or("invalid callable default slot")?.default;
            if let (Some(program), CallableParamDefault::Source(inline)) = (program, default) {
                return program
                    .recorded
                    .source_default(body, slot, inline)
                    .map(SupplierDefault::Source);
            }
            Ok(SupplierDefault::Inline(default))
        })
        .collect()
}

enum SupplierDefault<'a> {
    Inline(&'a CallableParamDefault),
    Source(Cow<'a, DefaultComputation>),
}

impl serde::Serialize for SupplierDefault<'_> {
    /// Keep the digest of the ordinary checked variant after rebinding its separately retained computation.
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Inline(default) => default.serialize(serializer),
            Self::Source(default) => {
                serializer.serialize_newtype_variant("CallableParamDefault", 1, "Source", default.as_ref())
            }
        }
    }
}

/// Serialize only stable inputs of the generic request, excluding current source positions.
pub(crate) fn encode_supplier(binding: &GenericCallableDefault) -> CallableDefaultSourceRecord {
    CallableDefaultSourceRecord {
        slot: plan_index(binding.slot),
        supplier: binding.supplier.clone(),
        supplier_type_arguments: binding
            .source
            .arguments
            .iter()
            .map(|ty| checked_type(ty, "", ""))
            .collect(),
        omitted: binding.omitted.iter().copied().map(plan_index).collect(),
        witness: binding.witness.clone(),
        provider_item: binding.source.provider_item.clone(),
    }
}

/// Authenticate a recorded default supplier against this request's checked declaration, format and computations.
pub(crate) fn restore_supplier(
    module: &BodyIrModule,
    program: Option<&ProgramContext>,
    record: CallableDefaultSourceRecord,
) -> Option<GenericCallableDefault> {
    let declaration = match &record.provider_item {
        Some(item) => {
            let callable = module.loaf_callables.iter().find(|callable| &callable.item == item)?;
            callable.canonical.clone()
        }
        None => module.bodies[template_position(module, program, &record.supplier)?]
            .canonical
            .clone()?,
    };
    let source = ItemDefaultSource {
        declaration,
        arguments: record
            .supplier_type_arguments
            .iter()
            .map(native_checked_type)
            .collect::<Result<_, _>>()
            .ok()?,
        provider_item: record.provider_item,
    };
    let omitted: Vec<usize> = record
        .omitted
        .into_iter()
        .map(usize::try_from)
        .collect::<Result<_, _>>()
        .ok()?;
    if omitted.windows(2).any(|pair| pair[0] >= pair[1]) {
        return None;
    }
    let (supplier, witness) = supplier_witness(module, program, &source, &omitted).ok()?;
    (supplier == record.supplier && witness == record.witness).then_some(GenericCallableDefault {
        slot: usize::try_from(record.slot).ok()?,
        supplier,
        source,
        omitted,
        witness,
    })
}

/// Uniquely name a specialized frame without making offset changes rename its native symbol.
pub(crate) fn name_default_instance(body: &mut Body, sources: &[GenericCallableDefault]) -> Result<(), String> {
    if sources.iter().any(GenericCallableDefault::demanded) {
        let names = sources
            .iter()
            .filter(|source| source.demanded())
            .map(GenericCallableDefault::recipe_key)
            .collect::<Vec<_>>();
        let hash = semantic_digest(&names).map_err(|error| error.to_string())?;
        body.name.push_str("__callable_defaults_");
        body.name.push_str(
            hash.strip_prefix("sha256:")
                .ok_or("invalid native default instance digest")?,
        );
    }
    Ok(())
}

/// Authenticate that every recorded call would still name the same instance after checking its current call path.
pub(crate) fn current_default_requests(
    module: &BodyIrModule,
    indices: &BodyIndex,
    program: Option<&ProgramContext>,
    template: &Body,
    sources: &[GenericCallableDefault],
) -> bool {
    sources.iter().all(|selected| {
        let Some(parameter) = template.params.get(selected.slot) else {
            return false;
        };
        let Ok((_, input_count)) = default_target(module, &selected.source) else {
            return false;
        };
        if let Some(program) = program {
            match projected_omissions(module, program, template, selected.slot, input_count) {
                Ok(Some(demand)) => return demand.into_iter().eq(selected.omitted.iter().copied()),
                Err(_) => return false,
                Ok(None) if template.block.stmts.is_empty() => return false,
                Ok(None) => {}
            }
        }
        omission_demand(module, indices, template, parameter.local, input_count)
            .into_iter()
            .flatten()
            .eq(selected.omitted.iter().copied())
    })
}

/// The demanded default a call through a callable parameter omits, which `specialize_default_calls` binds to the
/// item's own declaration in the closed frame, with the checked slots that name the invoked value: the standard
/// callable method's receiver precedes the item's parameters. A provider item keeps its metadata route.
pub(crate) fn forwarded_default<'a>(
    body: &Body,
    call: &internal_models_native::namespace_nominal_records::NativeCallFacts,
    sources: &'a [GenericCallableDefault],
) -> Option<(&'a GenericCallableDefault, usize)> {
    use incan_semantics_core::SemanticSourceTargetKind;

    let slot = call.receiver.filter(|_| !call.defaults.is_empty())?;
    let receiver_slots = match call.target.kind {
        SemanticSourceTargetKind::Local | SemanticSourceTargetKind::Parameter => 0,
        _ if crate::method_calls::is_std_primitives_identity(
            &call.target,
            "traits",
            "callable",
            callables::METHOD_NAME,
        ) =>
        {
            1
        }
        _ => return None,
    };
    let selected = sources.iter().find(|selected| {
        selected.demanded()
            && selected.source.provider_item.is_none()
            && body
                .params
                .get(selected.slot)
                .is_some_and(|parameter| parameter.local.index() == slot)
    })?;
    Some((selected, receiver_slots))
}

/// Bind omitted calls in the closed frame to the original declaration, using the checked argument evaluation.
/// Frames with no omitted calls keep sharing the original statement block.
pub(crate) fn specialize_default_calls(
    module: &BodyIrModule,
    program: &ProgramContext,
    body: &mut Body,
    sources: &[GenericCallableDefault],
) -> Result<(), String> {
    for selected in sources {
        let local = body
            .params
            .get(selected.slot)
            .ok_or("invalid generic callable default parameter")?
            .local;
        let (target, input_count) = default_target(module, &selected.source)?;
        let observed = selected_omissions(module, program, body, selected.slot, input_count)?;
        if observed.iter().copied().ne(selected.omitted.iter().copied()) {
            return Err("closed frame differs from the checked callable default request".into());
        }
        if selected.demanded() {
            let statements = &mut Arc::make_mut(&mut body.block).stmts;
            replace_omitted_calls(statements, local, &target, input_count);
        }
    }
    Ok(())
}

/// Select the canonical declaration and physical slot count already checked when the function item was read.
fn default_target(module: &BodyIrModule, source: &ItemDefaultSource) -> Result<(NamedCallableTarget, usize), String> {
    let (name, direct_call_id, input_count) = if let Some(item) = &source.provider_item {
        let callable = module
            .loaf_callables
            .iter()
            .find(|callable| callable.canonical == source.declaration && &callable.item == item)
            .ok_or("missing checked provider callable default target")?;
        (
            source.declaration.declaration_name.to_string(),
            None,
            callable
                .declaration_frame()
                .map_or(callable.parameter_defaults.len(), |body| body.params.len()),
        )
    } else {
        let body = module
            .bodies
            .iter()
            .find(|body| body.canonical.as_ref() == Some(&source.declaration))
            .ok_or("missing checked callable default target")?;
        (body.name.clone(), Some(body.direct_call_id.clone()), body.params.len())
    };
    Ok((
        NamedCallableTarget {
            name,
            direct_call_id,
            builtin: None,
            type_args: source.arguments.clone(),
            binding: ArgumentBinding::UnresolvedPositional,
            canonical: Some(source.declaration.clone()),
            receiver_type: None,
            trait_arguments: None,
        },
        input_count,
    ))
}

/// Replace only checked invocations whose declaration defaults are needed. The receiver is a statically known item
/// and the written argument expressions have already been evaluated in their original order.
fn replace_omitted_calls(
    statements: &mut [Statement],
    local: LocalId,
    target: &NamedCallableTarget,
    input_count: usize,
) {
    for statement in statements {
        match &mut statement.kind {
            StatementKind::Call { callee, args, .. } => {
                let Some((binding, offset)) = selected_call(callee, args, local) else {
                    continue;
                };
                let Some(defaulted_slots) = omitted_slots(binding, input_count) else {
                    continue;
                };
                let Some(arguments) = binding.slot_arguments() else {
                    continue;
                };
                if defaulted_slots.is_empty() {
                    continue;
                }
                let mut target = target.clone();
                target.binding = ArgumentBinding::Resolved {
                    arguments: arguments.to_vec(),
                    defaulted_slots,
                };
                args.drain(..offset);
                *callee = Callee::Function(CallableTarget::Named(target));
            }
            StatementKind::If {
                then_block, else_block, ..
            } => {
                replace_omitted_calls(&mut then_block.stmts, local, target, input_count);
                if let Some(block) = else_block {
                    replace_omitted_calls(&mut block.stmts, local, target, input_count);
                }
            }
            StatementKind::Loop { body } | StatementKind::UnsafeRegion { body, .. } => {
                replace_omitted_calls(&mut body.stmts, local, target, input_count);
            }
            StatementKind::Assign {
                rvalue: Rvalue::Match { arms, .. },
                ..
            } => {
                for arm in arms {
                    replace_omitted_calls(&mut arm.guard_stmts, local, target, input_count);
                    replace_omitted_calls(&mut arm.body_stmts, local, target, input_count);
                }
            }
            _ => {}
        }
    }
}
