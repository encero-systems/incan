//! Closed native callable instances selected exclusively by checked call-site arguments.

use std::collections::{BTreeMap, VecDeque};

use incan_lang::lang::types::collections::{CollectionTypeId, from_str as collection_type};
use incan_semantics_core::body_ir::{
    Body, BodyIrModule, CallableParam, LocalDecl, LocalId, NOMINAL_CARRIER_KEY_PREFIX, NamedCallableTarget,
    TraitDefaultInstantiation, TraitTypeArgument, nominal_carrier_key,
};
use incan_semantics_core::{
    CanonicalSymbolId, HirSourceSpan, IncanType, SemanticSourceTargetKind, SymbolOrigin, function_type, generic,
    native_array_type,
};

use crate::generic_callable_defaults::GenericCallableDefault;
use crate::native_type_identity::{ConstructorIndex, OWNED_CALLABLE_STORAGE};
use crate::plan_indices::table_position;
use crate::symbols::type_component;

/// The refusal for a placeholder no binder of the instantiated frame closes; callers that may leave owner
/// placeholders open recognize their skip by this prefix.
pub const UNBOUND_TYPE_PARAMETER: &str = "unsupported Body IR unbound type parameter";

/// Canonical declaration, closed arguments, owned callable slots and execution role form the exact queue key.
type InstanceKey = (
    Option<CanonicalSymbolId>,
    Vec<IncanType>,
    Vec<i64>,
    bool,
    Vec<GenericCallableDefault>,
);

/// One retained declaration and checked arguments; original-callable requests select the retained source role.
#[derive(Clone, Debug, PartialEq)]
pub struct Instance {
    pub body: Body,
    pub arguments: Vec<IncanType>,
    pub owned_callable_slots: Vec<i64>,
    /// Ordinary recursive calls still request the visible wrapper, even from a retained original.
    pub original_callable: bool,
    /// Declaration defaults selected by direct invocations of immutable named callable arguments.
    pub(crate) callable_defaults: Vec<GenericCallableDefault>,
}

/// A request's locals and the independently checked receiver and adoption bindings. Two receiver instantiations
/// can have the same locals while selecting different native frames.
type InstanceShape = (
    Vec<LocalDecl>,
    Vec<TraitTypeArgument>,
    Option<TraitDefaultInstantiation>,
);

/// Drain executable requests while retaining only their exact checked equivalence shapes after processing.
#[derive(Default)]
pub struct InstanceQueue {
    pub pending: VecDeque<Instance>,
    seen: BTreeMap<InstanceKey, Vec<InstanceShape>>,
}

impl InstanceQueue {
    /// Preserve the first request with the same canonical arguments, local declarations, adoption, storage and role.
    pub fn add(&mut self, mut request: Instance) {
        // A producer records the sources needed to validate cached requests before this queue takes ownership.
        // Undemanded sources do not change the generic's executable ABI or scheduling identity.
        request.callable_defaults.retain(GenericCallableDefault::demanded);
        let key = (
            request.body.canonical.clone(),
            request.arguments.clone(),
            request.owned_callable_slots.clone(),
            request.original_callable,
            request.callable_defaults.clone(),
        );
        let shape = (
            request.body.locals.clone(),
            request.body.nominal_instantiation.clone(),
            request.body.trait_default_instantiation.clone(),
        );
        if let Some(shapes) = self.seen.get(&key)
            && shapes.contains(&shape)
        {
            return;
        }
        self.seen.entry(key).or_default().push(shape);
        self.pending.push_back(request);
    }
}

/// An empty executable queue and its structured, body-free seen inventory.
pub fn instance_queue() -> InstanceQueue {
    InstanceQueue::default()
}

/// Move a producer's requests into the shared queue in source order, leaving its body-owning list empty.
pub fn enqueue_instances(queue: &mut InstanceQueue, additions: &mut Vec<Instance>) {
    for request in additions.drain(..) {
        queue.add(request);
    }
}

/// Queue a checked frame: compare its retained identity and storage, and copy its body only for a new request.
pub fn request_instance(
    instances: &mut Vec<Instance>,
    body: &Body,
    arguments: Vec<IncanType>,
    owned_callable_slots: Vec<i64>,
    original_callable: bool,
) {
    request_instance_with_defaults(
        instances,
        body,
        arguments,
        owned_callable_slots,
        original_callable,
        Vec::new(),
    );
}

/// Retain a checked frame and the exact callable defaults its own body can invoke.
pub(crate) fn request_instance_with_defaults(
    instances: &mut Vec<Instance>,
    body: &Body,
    arguments: Vec<IncanType>,
    owned_callable_slots: Vec<i64>,
    original_callable: bool,
    callable_defaults: Vec<GenericCallableDefault>,
) {
    if instances.iter().any(|retained| {
        instance_matches(
            retained,
            body,
            &arguments,
            &owned_callable_slots,
            original_callable,
            &callable_defaults,
        )
    }) {
        return;
    }
    instances.push(Instance {
        body: body.clone(),
        arguments,
        owned_callable_slots,
        original_callable,
        callable_defaults,
    });
}

/// Transfer independent request lists in first-occurrence order, retaining each checked frame once.
pub fn merge_instance_requests(instances: &mut Vec<Instance>, additions: Vec<Instance>) {
    for added in additions {
        if !instances.iter().any(|retained| {
            instance_matches(
                retained,
                &added.body,
                &added.arguments,
                &added.owned_callable_slots,
                added.original_callable,
                &added.callable_defaults,
            )
        }) {
            instances.push(added);
        }
    }
}

/// Use the completed-frame equivalence before allocation; emitted names never establish identity.
fn instance_matches(
    retained: &Instance,
    body: &Body,
    arguments: &[IncanType],
    owned_callable_slots: &[i64],
    original_callable: bool,
    defaults: &[GenericCallableDefault],
) -> bool {
    retained.body.canonical == body.canonical
        && retained.body.nominal_instantiation == body.nominal_instantiation
        && retained.body.trait_default_instantiation == body.trait_default_instantiation
        && retained.arguments == arguments
        && retained.body.locals == body.locals
        && retained.owned_callable_slots == owned_callable_slots
        && retained.original_callable == original_callable
        && retained.callable_defaults == defaults
}

/// An associated call's checked owner arguments followed by its method arguments.
pub fn static_type_arguments(module: &BodyIrModule, target: &NamedCallableTarget) -> Result<Vec<IncanType>, String> {
    let mut arguments = static_owner_arguments(module, target)?;
    arguments.extend(target.type_args.iter().cloned());
    Ok(arguments)
}

/// Validate the checked receiver and place its arguments before the call's own arguments.
pub fn indexed_associated_type_arguments(
    constructors: &ConstructorIndex,
    receiver: Option<&IncanType>,
    type_args: &[IncanType],
) -> Result<Vec<IncanType>, String> {
    let mut arguments = Vec::new();
    if let Some(IncanType::Generic { base, args }) = receiver {
        match constructors.generic_arities.get(base) {
            Some(arity) => {
                if *arity != args.len() {
                    return Err(format!(
                        "unsupported Body IR static owner type argument arity on {base}"
                    ));
                }
            }
            None => return Err(format!("unsupported Body IR static receiver {base}")),
        }
        arguments.extend(args.iter().cloned());
    }
    arguments.extend(type_args.iter().cloned());
    Ok(arguments)
}

/// Read an applied receiver only when its retained canonical template confirms the owner and arity.
fn static_owner_arguments(module: &BodyIrModule, target: &NamedCallableTarget) -> Result<Vec<IncanType>, String> {
    let Some(IncanType::Generic { base, args }) = &target.receiver_type else {
        return Ok(Vec::new());
    };
    for declaration in &module.nominal_declarations {
        if declaration.template_carrier_name() != *base {
            continue;
        }
        if declaration.type_parameters.len() != args.len() {
            return Err(format!(
                "unsupported Body IR static owner type argument arity on {base}"
            ));
        }
        return Ok(args.clone());
    }
    Err(format!("unsupported Body IR static receiver {base}"))
}

/// Incan's list text, `["a", "b"]`, as diagnostics name a binding scope.
pub fn list_text(names: &[String]) -> String {
    let quoted: Vec<String> = names.iter().map(|name| format!("{name:?}")).collect();
    format!("[{}]", quoted.join(", "))
}

/// Close structural types and references with declared arguments; names never infer new type bindings.
pub fn substitute(ty: &IncanType, names: &[String], arguments: &[IncanType]) -> Result<IncanType, String> {
    incan_semantics_core::substitute_type_parameters(ty, names, arguments)
        .map_err(|name| format!("{UNBOUND_TYPE_PARAMETER} {name} in binding scope {}", list_text(names)))
}

/// Close a derived default scope with the same owner or method instance as its frame.
pub fn close_trait_environment(
    environment: &Option<TraitDefaultInstantiation>,
    names: &[String],
    arguments: &[IncanType],
) -> Result<Option<TraitDefaultInstantiation>, String> {
    let Some(retained) = environment else {
        return Ok(None);
    };
    let mut closed = retained.clone();
    closed.receiver_type = substitute(&retained.receiver_type, names, arguments)
        .map_err(|reason| format!("{reason} in trait-default receiver"))?;
    for argument in &mut closed.arguments {
        argument.argument = substitute(&argument.argument, names, arguments)
            .map_err(|reason| format!("{reason} in trait-default argument"))?;
    }
    Ok(Some(closed))
}

/// Validate the declaration and binding count before a consumer closes any part of a checked generic frame.
fn validate_instantiation(body: &Body, arguments: &[IncanType]) -> Result<(), String> {
    match &body.canonical {
        Some(identity) => {
            if identity.kind != SemanticSourceTargetKind::Function
                && identity.kind != SemanticSourceTargetKind::Method
                && identity.kind != SemanticSourceTargetKind::Property
            {
                return Err("unsupported Body IR declaration with type parameters".into());
            }
        }
        None => return Err("unsupported Body IR unproven declaration with type parameters".into()),
    }
    if body.type_parameters.len() != arguments.len() {
        return Err(format!("unsupported Body IR type argument arity on {}", body.name));
    }
    Ok(())
}

/// Close checked types and preserve the value ABI of captured callables passed to original generic parameters.
pub fn instantiate(body: &Body, arguments: &[IncanType], owned_callable_slots: &[i64]) -> Result<Body, String> {
    instantiate_frame(body, arguments, owned_callable_slots, Body::clone)
}

/// Close the same checked type bindings without copying the template's executable block into a signature reader.
pub fn instantiate_declaration(
    body: &Body,
    arguments: &[IncanType],
    owned_callable_slots: &[i64],
) -> Result<Body, String> {
    instantiate_frame(body, arguments, owned_callable_slots, Body::declaration_view)
}

/// Apply substitutions to the selected declaration or executable, preserving the original type and refusal order.
fn instantiate_frame(
    body: &Body,
    arguments: &[IncanType],
    owned_callable_slots: &[i64],
    select: impl FnOnce(&Body) -> Body,
) -> Result<Body, String> {
    validate_instantiation(body, arguments)?;
    let names = &body.type_parameters;
    let storage = callable_storage_arguments(body, arguments, owned_callable_slots)?;
    let mut result = select(body);
    retain_owned_callable_storage(body, &mut result, owned_callable_slots, &storage)?;
    result.trait_default_instantiation = close_trait_environment(&body.trait_default_instantiation, names, arguments)?;
    for local in &mut result.locals {
        local.ty = instantiated_local_type(body, &local.ty, &storage)?;
    }
    settle_inferred_loans(&body.locals, &mut result.locals);
    for parameter in &mut result.params {
        *parameter = instantiate_declaration_parameter(body, parameter, &storage)?;
    }
    result.return_type = instantiated_result_type(body, &storage)?;
    if crate::generic_callables::borrowed_callable_return_slot(&result).is_some()
        && let IncanType::Function { .. } = result.return_type.callable_view_signature()
    {
        result.return_type = generic(
            incan_semantics_core::BORROWING_CALLABLE_STORAGE.to_owned(),
            vec![result.return_type.callable_view_signature().clone()],
        );
    }
    close_result_requirements(&mut result, names, &storage)?;
    result.name = instance_name(&body.name, arguments, owned_callable_slots);
    Ok(result)
}

/// Spell an application exactly as its prepared callable owner names the concrete frame.
pub(crate) fn instance_name(source: &str, arguments: &[IncanType], owned_callable_slots: &[i64]) -> String {
    let mut name = source.to_owned();
    for argument in arguments {
        name.push_str(&type_component(argument));
    }
    for slot in owned_callable_slots {
        name.push_str(&format!("__owned_callable_{slot}"));
    }
    name
}

/// Close one parameter with the same checked nominal and ownership inputs as full frame instantiation.
pub(crate) fn instantiate_declaration_parameter(
    body: &Body,
    parameter: &CallableParam,
    arguments: &[IncanType],
) -> Result<CallableParam, String> {
    let mut resolved = instantiate_parameter(parameter, &body.type_parameters, arguments)?;
    resolved.ty = source_nominal_storage(&body.named_type_identities, &resolved.ty)?;
    Ok(resolved)
}

/// Determine the result type that can affect parameter lending without copying the callee's locals.
pub(crate) fn instantiated_signature_result(body: &Body, arguments: &[IncanType]) -> Result<IncanType, String> {
    validate_instantiation(body, arguments)?;
    instantiated_result_type(body, arguments)
}

/// Close a checked local type at its original owner, preserving the diagnostic from full instantiation.
fn instantiated_local_type(body: &Body, ty: &IncanType, storage: &[IncanType]) -> Result<IncanType, String> {
    let concrete = substitute(ty, &body.type_parameters, storage)
        .map_err(|reason| format!("{reason} in instantiated local of {}", body.name))?;
    source_nominal_storage(&body.named_type_identities, &concrete)
}

/// Close the result against the same ordered binders and source nominal scope as the locals.
fn instantiated_result_type(body: &Body, storage: &[IncanType]) -> Result<IncanType, String> {
    let concrete = substitute(&body.return_type, &body.type_parameters, storage)?;
    source_nominal_storage(&body.named_type_identities, &concrete)
}

/// Close only storage types for nominal discovery. The caller supplies ordinary checked arguments, with no owned
/// callable slots. Validate the rest of the checked type environment in the same order as executable instantiation.
pub fn instantiated_layout_types(body: &Body, arguments: &[IncanType]) -> Result<(Vec<IncanType>, IncanType), String> {
    validate_instantiation(body, arguments)?;
    let names = &body.type_parameters;
    if body.callable_representation.is_none()
        && body
            .locals
            .iter()
            .any(|local| pointer_instantiation(&local.ty, names, arguments))
    {
        return Err("unsupported Body IR generic callable without representation facts".into());
    }
    close_trait_environment(&body.trait_default_instantiation, names, arguments)?;
    let locals = body
        .locals
        .iter()
        .map(|local| instantiated_local_type(body, &local.ty, arguments))
        .collect::<Result<Vec<_>, _>>()?;
    for parameter in &body.params {
        let ty = substitute(&parameter.ty, names, arguments)?;
        source_nominal_storage(&body.named_type_identities, &ty)?;
    }
    let result = instantiated_result_type(body, arguments)?;
    if let Some(profile) = &body.checked_input_profile {
        for (_, required_type) in &profile.result_requirements {
            substitute(required_type, names, arguments)?;
        }
    }
    Ok((locals, result))
}

/// Close result obligations with the same declared binders as the frame, retaining their original call anchors.
pub fn close_result_requirements(body: &mut Body, names: &[String], arguments: &[IncanType]) -> Result<(), String> {
    if let Some(profile) = &body.checked_input_profile {
        let mut closed_profile = profile.clone();
        let mut requirements: Vec<(HirSourceSpan, IncanType)> = Vec::new();
        for (anchor, required_type) in &profile.result_requirements {
            requirements.push((anchor.clone(), substitute(required_type, names, arguments)?));
        }
        closed_profile.result_requirements = requirements;
        body.checked_input_profile = Some(closed_profile);
    }
    Ok(())
}

/// Close a callable parameter with its frame's checked arguments and preserve its generic value ABI. A lent `T` input
/// stays lent where its argument has a shared form ([`lends_instantiated_input`]) and is passed by value otherwise.
pub fn instantiate_parameter(
    parameter: &CallableParam,
    names: &[String],
    arguments: &[IncanType],
) -> Result<CallableParam, String> {
    use incan_semantics_core::IncanInputAccess::{Inferred, InferredShared};
    let concrete = substitute(&parameter.ty, names, arguments)?;
    let mut result = parameter.clone();
    result.ty = concrete.clone();
    if parameter.input_access == InferredShared && !lends_instantiated_input(&parameter.ty, &concrete) {
        result.input_access = Inferred;
    }
    if result.input_access == Inferred && owns_instantiated_collection(&parameter.ty, parameter.mutable, &concrete) {
        result.native_owned = true;
    }
    Ok(result)
}

/// Whether a lent input whose type names a type parameter keeps its loan at `concrete`: a type still open, or one
/// with a shared executable form that is not Copy. A Copy scalar or tuple is cheaper by value, and every other type
/// (callable storage, an iterator, a reference, a frozen carrier) keeps the by-value input a nongeneric frame gives it.
fn lends_instantiated_input(formal: &IncanType, concrete: &IncanType) -> bool {
    formal == concrete
        || !crate::nominal_frames::closed_type(concrete)
        || (concrete.has_shared_executable_form() && !concrete.abi_v0_facts().ownership.is_trivially_copy())
}

/// Lend each inferred loan of a plain type parameter that closing `template` into `closed` gave a type lowering lends
/// (RFC 164): text, or a named model or enum, which a loop or a match binds through its element's or payload's shared
/// reference. Every other argument keeps the local's value: a Copy scalar is cheaper by value, a collection or tuple
/// item has no element loan, and a Rust type can change behind a shared reference. A type parameter this step leaves
/// open keeps its loan for the step that closes it.
pub(crate) fn settle_inferred_loans(template: &[LocalDecl], closed: &mut [LocalDecl]) {
    for (formal, local) in template.iter().zip(closed) {
        if local.inferred_loan && matches!(formal.ty, IncanType::TypeVar(_)) && lends_instantiated_local(&local.ty) {
            local.ty = IncanType::Ref(Box::new(local.ty.clone()));
        }
    }
}

/// Whether an instance lends a local that a plain type parameter gave this type.
fn lends_instantiated_local(concrete: &IncanType) -> bool {
    match concrete {
        IncanType::Primitive(primitive) => *primitive == incan_semantics_core::IncanPrimitiveType::Str,
        IncanType::Named(name) => incan_semantics_core::body_ir::rust_item_identity(name).is_none(),
        _ => false,
    }
}

/// Keep a generic value's owned ABI after substitution; written collection parameters retain source borrowing.
fn owns_instantiated_collection(formal: &IncanType, mutable: bool, concrete: &IncanType) -> bool {
    if mutable || !matches!(formal, IncanType::TypeVar(_)) {
        return false;
    }
    if let IncanType::Generic { base, .. } = concrete {
        return matches!(
            collection_type(base),
            Some(CollectionTypeId::List | CollectionTypeId::Set | CollectionTypeId::Dict)
        );
    }
    false
}

/// Read selected generic value slots and preserve their owned ABI throughout nested native arguments.
pub fn callable_storage_arguments(
    body: &Body,
    arguments: &[IncanType],
    slots: &[i64],
) -> Result<Vec<IncanType>, String> {
    let names = owned_callable_parameters(body, slots)?;
    let mut storage = Vec::with_capacity(arguments.len());
    for (index, argument) in arguments.iter().enumerate() {
        if names.contains(&body.type_parameters[index]) {
            storage.push(owned_callable_argument(argument)?);
        } else {
            storage.push(argument.clone());
        }
    }
    Ok(storage)
}

/// Keep source nominal arguments semantic; their declared generic value fields already retain owning storage.
fn source_nominal_storage(
    owners: &incan_semantics_core::body_ir::IdentityScope,
    ty: &IncanType,
) -> Result<IncanType, String> {
    let close = |inner: &IncanType| source_nominal_storage(owners, inner);
    match ty {
        IncanType::Generic { base, args } => {
            let source = source_nominal_owner(owners, base);
            let mut retained = Vec::with_capacity(args.len());
            for argument in args {
                if let IncanType::Generic {
                    base: marker,
                    args: signature,
                } = argument
                    && source
                    && marker == OWNED_CALLABLE_STORAGE
                    && signature.len() == 1
                {
                    retained.push(close(&signature[0])?);
                    continue;
                }
                retained.push(close(argument)?);
            }
            Ok(generic(base.clone(), retained))
        }
        IncanType::Ref(inner) => Ok(IncanType::Ref(Box::new(close(inner)?))),
        IncanType::RefMut(inner) => Ok(IncanType::RefMut(Box::new(close(inner)?))),
        IncanType::TypeToken(inner) => Ok(IncanType::TypeToken(Box::new(close(inner)?))),
        IncanType::Tuple(elements) => Ok(IncanType::Tuple(elements.iter().map(close).collect::<Result<_, _>>()?)),
        IncanType::NativeArray { element, length } => Ok(native_array_type(close(element)?, *length)),
        IncanType::Function { params, return_type } => {
            let mut retained = params.clone();
            for (index, parameter) in params.iter().enumerate() {
                retained[index].ty = close(&parameter.ty)?;
            }
            Ok(function_type(retained, close(return_type)?))
        }
        _ => Ok(ty.clone()),
    }
}

/// Read the frame's checked scope, where a direct alias takes precedence over a computed carrier.
pub fn source_nominal_owner(owners: &incan_semantics_core::body_ir::IdentityScope, name: &str) -> bool {
    if let Some(identity) = owners.get(name) {
        return source_nominal_identity(identity);
    }
    if name.starts_with(NOMINAL_CARRIER_KEY_PREFIX) {
        for identity in owners.values() {
            if nominal_carrier_key(identity).is_some_and(|key| key == name) {
                return source_nominal_identity(identity);
            }
        }
    }
    false
}

/// Separate retained source declarations from native constructors by their canonical origin.
fn source_nominal_identity(identity: &CanonicalSymbolId) -> bool {
    if identity.kind != SemanticSourceTargetKind::Model
        && identity.kind != SemanticSourceTargetKind::Class
        && identity.kind != SemanticSourceTargetKind::Newtype
        && identity.kind != SemanticSourceTargetKind::Enum
    {
        return false;
    }
    matches!(identity.origin, SymbolOrigin::Module(_) | SymbolOrigin::Package { .. })
}

/// Read generic binders only from the validated original value slots that own callable environments.
fn owned_callable_parameters(body: &Body, slots: &[i64]) -> Result<Vec<String>, String> {
    let mut names = Vec::new();
    for slot in slots {
        let Some(parameter) = body.params.get(table_position(*slot)) else {
            return Err("invalid owned callable storage slot".into());
        };
        match &parameter.ty {
            IncanType::TypeVar(name) => names.push(name.clone()),
            _ => return Err("invalid owned callable storage binder".into()),
        }
    }
    Ok(names)
}

/// Mark one function signature as owned, retaining an existing marker when a generic call forwards it.
fn owned_callable_argument(argument: &IncanType) -> Result<IncanType, String> {
    match argument {
        IncanType::Function { .. } => return Ok(generic(OWNED_CALLABLE_STORAGE.to_owned(), vec![argument.clone()])),
        IncanType::Generic { base, args }
            if matches!(
                base.as_str(),
                OWNED_CALLABLE_STORAGE | incan_semantics_core::BORROWING_CALLABLE_STORAGE
            ) && args.len() == 1 =>
        {
            return Ok(argument.clone());
        }
        _ => {}
    }
    Err("invalid owned callable storage argument".into())
}

/// Preserve selected pointer storage and retain environments only for verified generic owners and their aliases.
fn retain_owned_callable_storage(
    original: &Body,
    result: &mut Body,
    slots: &[i64],
    arguments: &[IncanType],
) -> Result<(), String> {
    retain_pointer_callable_storage(original, result, arguments)?;
    if slots.is_empty() {
        return Ok(());
    }
    let mut names = Vec::new();
    for slot in slots {
        let Some(parameter) = original.params.get(table_position(*slot)) else {
            return Err("unsupported Body IR owned generic callable parameter".into());
        };
        match &parameter.ty {
            IncanType::TypeVar(name) => names.push(name.clone()),
            _ => return Err("invalid Body IR owned callable slot outside a generic value parameter".into()),
        }
    }
    let Some(representation) = &result.callable_representation else {
        return Err("unsupported Body IR generic callable without representation facts".into());
    };
    let mut retained = representation.clone();
    for local in &original.locals {
        if let IncanType::TypeVar(name) = &local.ty
            && names.contains(name)
            && !has_local(&retained.closure_holding_locals, &local.id)
        {
            retained.closure_holding_locals.push(local.id);
        }
    }
    if let IncanType::TypeVar(name) = &original.return_type
        && names.contains(name)
    {
        retained.closure_holding_return = true;
    }
    result.callable_representation = Some(retained);
    Ok(())
}

/// Keep a checked pointer instantiation concrete; environment-capable source parameters retain their shared ABI.
fn retain_pointer_callable_storage(original: &Body, result: &mut Body, arguments: &[IncanType]) -> Result<(), String> {
    let pointers: Vec<LocalId> = original
        .locals
        .iter()
        .filter(|local| pointer_instantiation(&local.ty, &original.type_parameters, arguments))
        .map(|local| local.id)
        .collect();
    if pointers.is_empty() {
        return Ok(());
    }
    let Some(representation) = &result.callable_representation else {
        return Err("unsupported Body IR generic callable without representation facts".into());
    };
    let mut retained = representation.clone();
    retained.closure_holding_locals = without_locals(&representation.closure_holding_locals, &pointers);
    retained.closure_holding_parameters = without_locals(&representation.closure_holding_parameters, &pointers);
    if pointer_instantiation(&original.return_type, &original.type_parameters, arguments) {
        retained.closure_holding_return = false;
    }
    result.callable_representation = Some(retained);
    Ok(())
}

/// Whether an instance keeps this declared parameter at pointer storage, as `retain_pointer_callable_storage` does.
pub(crate) fn pointer_instance_parameter(body: &Body, parameter: &CallableParam, arguments: &[IncanType]) -> bool {
    arguments.len() == body.type_parameters.len()
        && pointer_instantiation(&parameter.ty, &body.type_parameters, arguments)
}

/// Recognize a generic value's checked pointer argument; an authored callable keeps its environment capability.
fn pointer_instantiation(ty: &IncanType, names: &[String], arguments: &[IncanType]) -> bool {
    if let IncanType::TypeVar(name) = ty {
        for (index, candidate) in names.iter().enumerate() {
            if candidate != name {
                continue;
            }
            return matches!(arguments[index], IncanType::Function { .. });
        }
    }
    false
}

/// The locals not in `excluded`, compared by index, in their original order.
fn without_locals(locals: &[LocalId], excluded: &[LocalId]) -> Vec<LocalId> {
    locals
        .iter()
        .filter(|local| !has_local(excluded, local))
        .copied()
        .collect()
}

/// Whether `locals` holds a local with the sought local's index.
fn has_local(locals: &[LocalId], sought: &LocalId) -> bool {
    locals.iter().any(|local| local.index() == sought.index())
}
