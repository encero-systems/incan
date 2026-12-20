//! Method calls: checked receivers, selected implementations and their ordinary arguments.

use incan_lang::lang::magic_methods::{self, MagicMethodId};
use incan_lang::lang::stdlib::STDLIB_PRIMITIVES_LOAF;
use incan_lang::lang::surface::iterator_methods::IteratorMethodId;
use incan_mir_plan_native::{
    CalleeKind, Operand, Place, PlanType, Projection, RvalueKind, SourceSpan, UnaryOp, assign as plan_assign,
};
use incan_semantics_core::body_ir::{
    ArgumentBinding, ArgumentElement, Body, BodyIrModule, MethodTarget, Operand as SourceOperand, OwnershipFact,
    Place as SourcePlace, ReflectionOperation,
};
use incan_semantics_core::{CanonicalSymbolId, IncanType, SemanticSourceTargetKind, SymbolOrigin};
use std::borrow::Cow;

use crate::open_method_calls::lower_open_method_call;

use crate::assignments::assignment_place;
use crate::async_::construct_future;
use crate::builtin_methods::lower_builtin_method;
use crate::call_arguments::{CallFrame, SlotPolicy, call_parameter_type, has_defaulted_slots, ordered_slot_operands};
use crate::callable_calls::{checked_type_arguments, emit_selected_body_call};
use crate::callable_values::consumed_nominal_callable;
use crate::checked_values::scalar_place;
use crate::classes::{frame_type, function_name, receiver_mode};
use crate::comparison_methods::standard_comparison_slot;
use crate::decls::{library_enum_item, library_item};
use crate::defaults::{DefaultCall, default_arguments};
use crate::derived_methods::{comparison_dunder, is_derived_clone, is_derived_display};
use crate::element_borrows::{element_method_owner, element_method_receiver};
use crate::element_places::{element_place_type, is_element_place};
use crate::explicit_arguments::parameter_accesses;
use crate::frame::{Builder, dereferenced_place, drop_owned, place_type, read_place, temporary};
use crate::generic_callables::owned_callable_slots;
use crate::iterator_methods::{is_iterator_adapter, retain_adapter_result};
use crate::layout_types::native_source_type;

#[path = "method_iterator_defaults.rs"]
mod iterator_defaults;
use crate::library_methods::{lower_library_method, lower_standard_slot};
use crate::list_methods::{call_destination, materialized_receiver};
use crate::method_refusals::missing_loaf_callable;
use crate::model_values::is_json_serialize_method;
use crate::models::model_place;
use crate::operators::lower_numeric_operator_slot;
use crate::owner_implementations::owner_method_implementation;
use crate::plan_indices::table_position;
use crate::reflection::lower_reflection;
use crate::result_carriers::lower_carrier_method;
use crate::result_combinators::{lower_result_combinator, result_combinator};
use crate::sequence_builtins::argument_type;
use crate::static_methods::{StaticCall, lower_static_method_body, lower_static_sdk_method};
use crate::static_storage::computed_static_type;
use crate::traits::{instantiated_for_adoption, is_lazy_method_body};
use crate::type_parameters::{instantiate_declaration, request_instance};
use crate::value_enum_methods::{lower_enum_message, lower_value_enum_getter_from, lower_value_enum_method};
use crate::value_enums::{enum_message_layout, value_getter_owner, value_method_owner};
use iterator_defaults::{
    concrete_iterator_collect, receiver_fills_retained_slot, retained_iterator_default, sdk_forwarded_type_arguments,
};

/// Close retained source trait arguments in the caller's checked frame before choosing an implementation.
pub fn lower_method_call(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: &MethodTarget,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    use internal_models_native::namespace_operation_sites::OperationInput;

    if let Some(claim) = builder
        .operation_cursor
        .as_ref()
        .and_then(|cursor| cursor.claim(OperationInput::Callee))
    {
        return lower_declared_receiver_call(builder, &claim, target, arguments, destination, span);
    }
    let mut selected = target.clone();
    if let Some(trait_arguments) = &target.trait_arguments {
        selected.trait_arguments = Some(checked_type_arguments(builder, trait_arguments)?);
    }
    let consumed = consumed_nominal_callable(module, builder, &selected, arguments, span)?;
    lower_checked_method_call(module, builder, &selected, arguments, destination, span)?;
    if let Some(receiver) = consumed {
        drop_owned(builder, receiver, span);
    }
    Ok(())
}

/// Emit the declared receiver and written operand ABI without reselecting an implementation.
fn lower_declared_receiver_call(
    builder: &mut Builder,
    claim: &crate::operation_cursor::OperationClaim,
    target: &MethodTarget,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    use incan_mir_plan_native::operation_recipe::{OperandAccess, OperandSource};

    let (callee, result) = crate::calls::declared_call::closed_signature(claim)?;
    let Some((instruction, slots)) = claim.recipe().operands.split_first() else {
        return Err("checked source receiver call lost its receiver instruction".into());
    };
    let Some((receiver, written)) = arguments.split_first() else {
        return Err("checked source receiver call lost its input".into());
    };
    let (Some(SourceOperand::Place(read)), Some(expected)) = (receiver.as_one(), instruction.ty.as_ref()) else {
        return Err("checked source receiver call lost its loan".into());
    };
    let access_matches = matches!(
        (&instruction.access, expected),
        (OperandAccess::Shared, PlanType::ModelRef(..) | PlanType::EnumRef(..))
            | (
                OperandAccess::Exclusive,
                PlanType::ModelMutRef(..) | PlanType::EnumMutRef(..)
            )
    );
    if !matches!(callee, CalleeKind::Planned(_))
        || !crate::nominal_frames::positioned_receiver_method(target, arguments)
        || !read
            .place
            .local_id()
            .is_some_and(|local| instruction.source == OperandSource::Local(local.index()))
        || !access_matches
    {
        return Err("checked source receiver call has an incompatible binding".into());
    }
    let inputs = crate::calls::declared_call::DeclaredInputs::method(&target.binding, written, slots)?;
    let receiver = borrow_method_receiver(builder, expected, read, target, span)?;
    let reference = temporary(builder, expected.clone(), span);
    builder.emit(plan_assign(reference.clone(), receiver, span));
    let mut operands = Vec::with_capacity(arguments.len());
    operands.push(read_place(reference, true, span));
    operands.extend(inputs.materialize(builder, span, None)?);
    let output = call_destination(builder, destination, result.clone(), span)?;
    crate::callable_calls::lower_callable_result(builder, callee.clone(), operands, output, result.clone(), span)
}

/// Borrow the proven receiver and call its canonical method body with bound ordinary arguments.
fn lower_checked_method_call(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: &MethodTarget,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if target.has_builtin_selection() && !target.has_valid_builtin_selection() {
        return Err("unsupported Body IR builtin method operation without matching canonical provenance".into());
    }
    if target.intrinsic_carrier.is_some() {
        return lower_carrier_method(builder, target, arguments, destination, span);
    }
    // Builtin registry members and source methods both retain identities; their origin selects the admission path.
    let Some(identity) = &target.canonical else {
        return Err(format!(
            "unsupported Body IR Method without canonical identity for {} at {}:{}:{} in {}",
            target.name, builder.file, span.line, span.column, builder.name
        ));
    };
    if identity.origin == SymbolOrigin::Builtin {
        return lower_builtin_origin_method(module, builder, target, arguments, destination, span);
    }
    if arguments.is_empty() {
        return Err("invalid Body IR Method missing receiver".into());
    }
    if crate::open_trait_calls::method(builder, target, arguments, destination, span)? {
        return Ok(());
    }
    if let Some(path) = builder.constructors().open_callees.get(identity).cloned() {
        return lower_open_method_call(module, builder, target, identity, path, arguments, destination, span);
    }
    if crate::stored_walking::lower_stored_walk(module, builder, target, arguments, destination, span)? {
        return Ok(());
    }
    match special_method_route(module, builder, target, arguments, destination, span)? {
        MethodRoute::Lowered => return Ok(()),
        MethodRoute::Library(index, selected) => {
            let callable = &module.loaf_callables[index];
            return lower_library_method(module, builder, callable, &selected, arguments, destination, span);
        }
        MethodRoute::SelectedLibrary => {
            let Some(selection) = &target.native_trait_delegation else {
                return Err("invalid Body IR selected library method without a delegation".into());
            };
            return lower_library_method(module, builder, selection, target, arguments, destination, span);
        }
        MethodRoute::Reflection => {
            lower_reflection(builder, target, arguments, destination, span)?;
            return Ok(());
        }
        MethodRoute::EnumMessage(index) => return lower_enum_message(builder, index, arguments, destination, span),
        MethodRoute::ValueGetter(owner) => {
            return lower_value_enum_method(builder, owner, arguments, destination, span);
        }
        MethodRoute::Element(owner) => {
            return lower_element_method(module, builder, target, owner, arguments, destination, span);
        }
        MethodRoute::Retained => {}
    }
    lower_retained_method_call(module, builder, target, arguments, destination, span)
}

/// The dispatch route a method call selects before its retained body, if any: static receivers, reflection, standard
/// slots, compiled Loaf implementations, retained iterator defaults, SDK delegations, element receivers and generated
/// enum members each lower through their own step.
fn special_method_route(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: &MethodTarget,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<MethodRoute, String> {
    let receiver = &arguments[0];
    // The standard Display slot observes the receiver's value, including through a static guard.
    // A checked source override still takes the ordinary method route.
    if matches!(receiver.as_one(), Some(SourceOperand::Place(read)) if read.place.global().is_some())
        && is_derived_display(target)
        && lower_standard_slot(module, builder, target, arguments, destination, span)?
    {
        return Ok(MethodRoute::Lowered);
    }
    if lower_global_method(module, builder, target, arguments, destination, span)? {
        return Ok(MethodRoute::Lowered);
    }
    match &target.operation {
        None | Some(ReflectionOperation::Builtin(_)) => {}
        Some(_) => return Ok(MethodRoute::Reflection),
    }
    // Any other slot leaves the standard-slot step without effects, so only these targets enter it.
    if (standard_slot(target) || is_std_primitives_method(target, "traits", "callable", "__call__"))
        && lower_standard_slot(module, builder, target, arguments, destination, span)?
    {
        return Ok(MethodRoute::Lowered);
    }
    if lower_numeric_operator_slot(module, builder, target, arguments, destination, span)? {
        return Ok(MethodRoute::Lowered);
    }
    let mut implementation = target.canonical.clone();
    if let Some(owner) = receiver_owner(module, builder, receiver, span)? {
        let selected = owner_method_identity(module, target, &owner)?;
        if Some(&selected) != target.canonical.as_ref()
            && !class_fills_source_slot(module, &owner, Some(&selected))
            && let Some(index) = compiled_callable_index(module, &selected)
        {
            return Ok(MethodRoute::Library(
                index,
                Box::new(implementation_target(target, selected)),
            ));
        }
        implementation = Some(selected);
    }
    if retained_iterator_default(module, builder, target, receiver, span)? {
        return Ok(MethodRoute::Retained);
    }
    if !target.has_valid_native_trait_selection() {
        return Err("the selected standard library trait signature is invalid".into());
    }
    if selected_library_method(module, builder, target, receiver, span)? {
        return Ok(MethodRoute::SelectedLibrary);
    }
    // A list or dictionary element receiver is reborrowed in its container; no native place names it.
    if let Some(owner) = element_method_owner(builder, receiver)? {
        return element_route(module, target, owner);
    }
    if let Some(index) = enum_message_layout(module, builder, target, receiver, span)? {
        return Ok(MethodRoute::EnumMessage(index));
    }
    if let Some(owner) = value_method_owner(module, builder, target, receiver, span)? {
        return Ok(MethodRoute::ValueGetter(owner));
    }
    if !receiver_fills_source_slot(module, builder, target, receiver, span)?
        && let Some(identity) = implementation
        && let Some(index) = compiled_callable_index(module, &identity)
    {
        return Ok(MethodRoute::Library(
            index,
            Box::new(implementation_target(target, identity)),
        ));
    }
    Ok(MethodRoute::Retained)
}

/// Whether a checked SDK instantiation lowers the call while source implementations keep priority, including over
/// collection elements whose model is declared here (`lower_selected_library_method`).
fn selected_library_method(
    module: &BodyIrModule,
    builder: &Builder,
    target: &MethodTarget,
    receiver: &ArgumentElement,
    span: &SourceSpan,
) -> Result<bool, String> {
    if target.native_trait_delegation.is_none() || receiver_fills_source_slot(module, builder, target, receiver, span)?
    {
        return Ok(false);
    }
    if let Some(PlanType::Model(owner, _)) = element_method_owner(builder, receiver)?
        && library_item(&module.nominal_declarations[table_position(owner)]).is_empty()
    {
        return Ok(false);
    }
    Ok(true)
}

/// The route of a method on a list or dictionary element: a retained SDK model element calls its authenticated SDK
/// method (`lower_sdk_element_method`); any other nominal element borrows itself in its container.
fn element_route(module: &BodyIrModule, target: &MethodTarget, owner: PlanType) -> Result<MethodRoute, String> {
    let sdk_model = match &owner {
        PlanType::Model(index, _) => usize::try_from(*index)
            .ok()
            .and_then(|slot| module.nominal_declarations.get(slot))
            .is_some_and(|declaration| !library_item(declaration).is_empty()),
        _ => false,
    };
    if sdk_model {
        let selected = owner_method_identity(module, target, &owner)?;
        if let Some(index) = compiled_callable_index(module, &selected) {
            return Ok(MethodRoute::Library(
                index,
                Box::new(implementation_target(target, selected)),
            ));
        }
    }
    Ok(MethodRoute::Element(owner))
}

/// Call a method on a list or dictionary element: a value enum's generated `value()` reads the element once; any other
/// method borrows the element as the selected body's receiver.
fn lower_element_method(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: &MethodTarget,
    owner: PlanType,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if lower_element_value_getter(module, builder, target, &owner, arguments, destination, span)? {
        return Ok(());
    }
    let index = owner_method_index(module, target, &owner, builder)?;
    let reference = element_method_receiver(module, builder, index, &arguments[0], span)?;
    call_method_body(module, builder, target, index, reference, arguments, destination, span)
}

/// Answer a value enum's generated `value()` on a list or dictionary element's enum, `items[index].phase.value()`, from
/// one read of that element: the getter has no body to call (#2995). Declared methods keep the element route.
fn lower_element_value_getter(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: &MethodTarget,
    owner: &PlanType,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<bool, String> {
    let PlanType::Enum(layout, _) = owner else {
        return Ok(false);
    };
    let Some(identity) = &target.canonical else {
        return Ok(false);
    };
    if identity.declaration_name != "value" || identity.kind != SemanticSourceTargetKind::Method {
        return Ok(false);
    }
    let Some(getter) = value_getter_owner(module, target, *layout)? else {
        return Ok(false);
    };
    let Some(SourceOperand::Place(read)) = arguments[0].as_one() else {
        return Ok(false);
    };
    let source = materialized_receiver(builder, &read.place, span)?;
    lower_value_enum_getter_from(builder, getter, source, destination, span)?;
    Ok(true)
}

/// Whether the checker selected a standard derive or comparison slot, which a derive or JSON protocol implements.
fn standard_slot(target: &MethodTarget) -> bool {
    let json = is_json_serialize_method(target);
    json || is_derived_clone(target)
        || is_std_primitives_method(target, "derives", "string", "__str__")
        || comparison_dunder(target).is_some()
}

/// Whether the checker selected `name` of `std.<section>.<module>`, in source or compiled SDK identities.
pub fn is_std_primitives_method(target: &MethodTarget, section: &str, module: &str, name: &str) -> bool {
    target
        .canonical
        .as_ref()
        .is_some_and(|identity| is_std_primitives_identity(identity, section, module, name))
}

/// Authenticate the standard slot from its retained checked declaration identity.
pub(crate) fn is_std_primitives_identity(
    identity: &CanonicalSymbolId,
    section: &str,
    module: &str,
    name: &str,
) -> bool {
    if identity.kind != SemanticSourceTargetKind::Method || identity.declaration_name != name {
        return false;
    }
    match &identity.origin {
        SymbolOrigin::Module(path) => path.len() == 3 && path[0] == "std" && path[1] == section && path[2] == module,
        SymbolOrigin::Package { library, module_path } => {
            library == STDLIB_PRIMITIVES_LOAF
                && module_path.len() == 2
                && module_path[0] == section
                && module_path[1] == module
        }
        _ => false,
    }
}

/// The compiled Loaf callable that carries this exact canonical implementation, if any.
fn compiled_callable_index(module: &BodyIrModule, identity: &CanonicalSymbolId) -> Option<usize> {
    module
        .loaf_callables
        .iter()
        .position(|callable| callable.canonical == *identity)
}

/// Name the retained concrete implementation rather than its trait slot when calling an already compiled method.
fn implementation_target(target: &MethodTarget, canonical: CanonicalSymbolId) -> MethodTarget {
    let mut selected = target.clone();
    if selected.canonical.as_ref() != Some(&canonical) {
        // The selected item is the implementation's ordinary compiled entry, not the trait's native generic item.
        selected.loaf_trait = None;
        selected.native_trait_delegation = None;
    }
    selected.canonical = Some(canonical);
    selected
}

/// Apply the standard inequality default to an enum that supplies its own equality body.
///
/// The caller has already checked for a selected inequality implementation. Use the receiver's checked
/// equality slot through ordinary dispatch before negating its Boolean result.
pub fn lower_authored_enum_inequality(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: &MethodTarget,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<bool, String> {
    let Some(owner @ PlanType::Enum(..)) = receiver_owner(module, builder, &arguments[0], span)? else {
        return Ok(false);
    };
    let owner = owner_identity(module, &owner)?;
    let eq = magic_methods::as_str(MagicMethodId::Eq);
    let Some(equality) = module.trait_implementations.iter().find(|implementation| {
        implementation.owner == owner
            && implementation.slot_arguments.is_empty()
            && implementation.method != implementation.implementation
            && standard_comparison_slot(&implementation.method, eq)
    }) else {
        return Ok(false);
    };
    let Some(output) = destination else {
        return Err("unsupported Body IR discarded comparison dunder".into());
    };
    let mut equality = implementation_target(target, equality.method.clone());
    equality.name = eq.to_string();
    lower_checked_method_call(module, builder, &equality, arguments, destination, span)?;
    let output = assignment_place(builder, output, span)?;
    let equal = read_place(output.clone(), false, span);
    builder.emit(plan_assign(output, RvalueKind::Unary(UnaryOp::Not, equal), span));
    Ok(true)
}

/// How a method call lowers once its special routes are excluded.
enum MethodRoute {
    Lowered,
    Library(usize, Box<MethodTarget>),
    SelectedLibrary,
    Reflection,
    EnumMessage(usize),
    ValueGetter(usize),
    Element(PlanType),
    Retained,
}

/// Read the receiver's retained model or source enum from the checked type of the place it reads.
///
/// `None` is only a receiver that names no retained nominal: a trait object, a primitive or a literal. A place that
/// cannot be read is an error, never a fallback to the trait's checked slot.
fn receiver_owner(
    module: &BodyIrModule,
    builder: &Builder,
    argument: &ArgumentElement,
    span: &SourceSpan,
) -> Result<Option<PlanType>, String> {
    match argument.as_one() {
        None => Err("unsupported Body IR Method spread receiver".into()),
        Some(SourceOperand::Place(read)) => {
            if let Some(global) = read.place.global() {
                return Ok(nominal_owner(
                    module,
                    &computed_static_type(builder, &read.place, global)?,
                ));
            }
            if is_element_place(builder, &read.place)? {
                return Ok(nominal_owner(module, &element_place_type(builder, &read.place)?));
            }
            let mut path = model_place(
                builder.tables(),
                &builder.locals,
                &read.place,
                span,
                builder.local_offset,
            )?;
            path.local += builder.local_offset;
            Ok(nominal_owner(module, &place_type(&builder.locals, &path)))
        }
        Some(_) => Ok(None),
    }
}

/// A retained model or source enum owns trait slots, including a receiver reached through stored reference.
pub fn nominal_owner(module: &BodyIrModule, actual: &PlanType) -> Option<PlanType> {
    match actual {
        PlanType::Model(owner, name) | PlanType::ModelRef(owner, name) | PlanType::ModelMutRef(owner, name) => {
            Some(PlanType::Model(*owner, name.clone()))
        }
        PlanType::Enum(owner, name) | PlanType::EnumRef(owner, name) | PlanType::EnumMutRef(owner, name)
            if table_position(*owner) < module.enum_declarations.len() =>
        {
            Some(PlanType::Enum(*owner, name.clone()))
        }
        _ => None,
    }
}

/// The retained declaration identity a model or source enum receiver owner fills its trait slots under.
pub fn owner_identity(module: &BodyIrModule, owner: &PlanType) -> Result<CanonicalSymbolId, String> {
    match owner {
        PlanType::Model(index, _) => {
            if let Some(declaration) = module.nominal_declarations.get(table_position(*index)) {
                return Ok(declaration.canonical.clone());
            }
        }
        PlanType::Enum(index, _) => {
            if let Some(declaration) = module.enum_declarations.get(table_position(*index)) {
                return Ok(declaration.canonical.clone());
            }
        }
        _ => {}
    }
    Err("unsupported Body IR trait-object receiver".into())
}

/// Keep a checked source adopter on its own slot even when its required published default is unavailable.
fn receiver_fills_source_slot(
    module: &BodyIrModule,
    builder: &Builder,
    target: &MethodTarget,
    argument: &ArgumentElement,
    span: &SourceSpan,
) -> Result<bool, String> {
    let Some(owner) = receiver_owner(module, builder, argument, span)? else {
        return Ok(false);
    };
    let source = match &owner {
        PlanType::Model(index, _) => module
            .nominal_declarations
            .get(table_position(*index))
            .is_some_and(|declaration| library_item(declaration).is_empty()),
        PlanType::Enum(index, _) => module
            .enum_declarations
            .get(table_position(*index))
            .is_some_and(|declaration| library_enum_item(declaration).is_empty()),
        _ => false,
    };
    if !source {
        return Ok(false);
    }
    if class_fills_source_slot(module, &owner, target.canonical.as_ref()) {
        return Ok(true);
    }
    let identity = owner_identity(module, &owner)?;
    Ok(owner_fills_slot(module, &identity, target.canonical.as_ref()))
}

/// Check the same retained adopter binding when a declaration already names the concrete receiver.
pub(crate) fn owner_fills_slot(
    module: &BodyIrModule,
    owner: &CanonicalSymbolId,
    slot: Option<&CanonicalSymbolId>,
) -> bool {
    module
        .trait_implementations
        .iter()
        .any(|implementation| &implementation.owner == owner && Some(&implementation.method) == slot)
}

/// A checked source child selects the receiver-specialized body for the ancestor slot or its already selected
/// implementation. Trait dispatch can reach the same implementation through its concrete adoption.
fn class_fills_source_slot(module: &BodyIrModule, owner: &PlanType, target: Option<&CanonicalSymbolId>) -> bool {
    let PlanType::Model(index, _) = owner else { return false };
    module
        .nominal_declarations
        .get(table_position(*index))
        .filter(|declaration| declaration.native_item.is_empty())
        .and_then(|declaration| declaration.class_inheritance.as_ref())
        .is_some_and(|edge| {
            edge.methods
                .iter()
                .any(|slot| Some(&slot.method) == target || Some(&slot.implementation) == target)
        })
}

/// Select one concrete owner's retained implementation identity for an instance trait call.
fn owner_method_identity(
    module: &BodyIrModule,
    target: &MethodTarget,
    owner: &PlanType,
) -> Result<CanonicalSymbolId, String> {
    Ok(owner_method_implementation(module, target, owner)?.identity)
}

/// Borrow the concrete receiver and execute its selected body, naming the frame when its receiver is refused.
fn lower_retained_method_call(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: &MethodTarget,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    let index = method_index(module, target, builder, &arguments[0], span)?;
    let body = &module.bodies[index];
    if builder.operation_cursor.is_some()
        && body.canonical == target.canonical
        && crate::nominal_frames::positioned_receiver_method(target, arguments)
        && crate::frame_method_arguments::supports_positioned_method(module, &builder.program, body, arguments.len())?
    {
        builder.require_operation(internal_models_native::namespace_operation_sites::OperationInput::Callee)?;
    }
    let (receiver_type, borrow) = method_receiver(module, builder, index, &arguments[0], target, span)?;
    let reference = temporary(builder, receiver_type, span);
    builder.emit(plan_assign(reference.clone(), borrow, span));
    call_method_body(module, builder, target, index, reference, arguments, destination, span)
}

/// Select the checked implementation using the concrete receiver's retained layout identity.
fn method_index(
    module: &BodyIrModule,
    target: &MethodTarget,
    builder: &Builder,
    argument: &ArgumentElement,
    span: &SourceSpan,
) -> Result<usize, String> {
    match receiver_owner(module, builder, argument, span)? {
        Some(owner) => owner_method_index(module, target, &owner, builder),
        None => Err(format!(
            "unsupported Body IR trait-object receiver at {}:{}",
            span.line, span.column
        )),
    }
}

/// Find the selected body's exact receiver frame; a compiled Loaf implementation uses its callable record instead.
pub fn owner_method_index(
    module: &BodyIrModule,
    target: &MethodTarget,
    owner: &PlanType,
    builder: &Builder,
) -> Result<usize, String> {
    let selected = owner_method_implementation(module, target, owner)?;
    let position = selected_method_body(module, &builder.program, &selected, owner, &builder.intrinsics)?;
    position.ok_or_else(|| {
        missing_loaf_callable(&builder.program, &selected.identity).unwrap_or_else(|| {
            format!(
                "cannot execute method `{}`: no executable body matches its checked receiver",
                target.name
            )
        })
    })
}

/// Match the exact checked declaration to this method receiver without opening a different executable frame.
pub(crate) fn selected_method_body(
    module: &BodyIrModule,
    program: &crate::program_context::ProgramContext,
    selected: &crate::owner_implementations::SelectedImplementation,
    owner: &PlanType,
    intrinsics: &[incan_mir_plan_native::EnumDeclaration],
) -> Result<Option<usize>, String> {
    Ok(selected_method_abi(module, program, selected, owner, intrinsics)?.map(|(position, _)| position))
}

/// Share the selected body's concrete receiver ABI with the call closure that needs this same loan.
pub(crate) fn selected_method_abi(
    module: &BodyIrModule,
    program: &crate::program_context::ProgramContext,
    selected: &crate::owner_implementations::SelectedImplementation,
    owner: &PlanType,
    intrinsics: &[incan_mir_plan_native::EnumDeclaration],
) -> Result<Option<(usize, PlanType)>, String> {
    let identity = &selected.identity;
    let mut matched: Option<(usize, PlanType)> = None;
    for &index in program.body_indices.positions(identity) {
        let body = &module.bodies[index];
        if body.canonical.as_ref() != Some(identity)
            || body.params.is_empty()
            || !instantiated_for_adoption(body, selected.adoption.as_deref())
        {
            continue;
        }
        let receiver = frame_type(
            &program.constructors,
            &program.nominals,
            &program.enums,
            &body.locals[0],
            intrinsics,
            "",
        )?;
        if !receiver_matches(&receiver, owner) {
            continue;
        }
        if receiver_mode(&body.locals[0].origin).is_none() {
            return Err("unsupported Body IR Method without receiver".into());
        }
        match &matched {
            Some((previous, _)) => {
                // Duplicate publication is harmless if it selects the same checked body.
                if *body != module.bodies[*previous] {
                    return Err("unsupported Body IR conflicting selected method executable bodies".into());
                }
            }
            None => matched = Some((index, receiver)),
        }
    }
    Ok(matched)
}

/// Match the declared receiver frame against the caller's checked concrete model or enum carrier.
fn receiver_matches(receiver: &PlanType, owner: &PlanType) -> bool {
    match (owner, receiver) {
        (PlanType::Model(owner_index, _), PlanType::ModelRef(index, _) | PlanType::ModelMutRef(index, _)) => {
            index == owner_index
        }
        (PlanType::Enum(owner_index, _), PlanType::EnumRef(index, _) | PlanType::EnumMutRef(index, _)) => {
            index == owner_index
        }
        _ => false,
    }
}

/// Lower the checked receiver to a shared borrow or mutable reborrow without moving its owner.
fn method_receiver(
    module: &BodyIrModule,
    builder: &Builder,
    index: usize,
    argument: &ArgumentElement,
    target: &MethodTarget,
    span: &SourceSpan,
) -> Result<(PlanType, RvalueKind), String> {
    let Some(value) = argument.as_one() else {
        return Err("unsupported Body IR Method spread receiver".into());
    };
    let body = &module.bodies[index];
    let receiver_type = frame_type(
        builder.constructors(),
        &module.nominal_declarations,
        &module.enum_declarations,
        &body.locals[0],
        &builder.intrinsics,
        "",
    )?;
    let SourceOperand::Place(read) = value else {
        return Err("unsupported Body IR Method nonplace receiver".into());
    };
    let borrow = borrow_method_receiver(builder, &receiver_type, read, target, span)?;
    Ok((receiver_type, borrow))
}

/// Materialize the selected receiver loan, reborrowing a carried reference at its existing place.
fn borrow_method_receiver(
    builder: &Builder,
    receiver_type: &PlanType,
    read: &incan_semantics_core::body_ir::PlaceOperand,
    target: &MethodTarget,
    span: &SourceSpan,
) -> Result<RvalueKind, String> {
    if !matches!(read.fact, OwnershipFact::Borrow | OwnershipFact::MutBorrow)
        && !(read.fact == OwnershipFact::Move && read.last_use && target.callable_trait_owner().is_some())
    {
        return Err("unsupported Body IR Method receiver ownership".into());
    }
    let mut receiver = model_place(
        builder.tables(),
        &builder.locals,
        &read.place,
        span,
        builder.local_offset,
    )?;
    receiver.local += builder.local_offset;
    // A receiver stored as a carried reference field.
    if place_type(&builder.locals, &receiver) == *receiver_type {
        match receiver_type {
            PlanType::ModelRef(owner, name) => {
                let referent = dereferenced_place(&receiver, PlanType::Model(*owner, name.clone()), span)?;
                return Ok(RvalueKind::Borrow(referent));
            }
            PlanType::ModelMutRef(owner, name) => {
                let referent = dereferenced_place(&receiver, PlanType::Model(*owner, name.clone()), span)?;
                return Ok(RvalueKind::MutBorrow(referent));
            }
            PlanType::EnumRef(owner, name) => {
                let referent = dereferenced_place(&receiver, PlanType::Enum(*owner, name.clone()), span)?;
                return Ok(RvalueKind::Borrow(referent));
            }
            PlanType::EnumMutRef(owner, name) => {
                let referent = dereferenced_place(&receiver, PlanType::Enum(*owner, name.clone()), span)?;
                return Ok(RvalueKind::MutBorrow(referent));
            }
            _ => {}
        }
    }
    match receiver_type {
        PlanType::ModelRef(..) | PlanType::EnumRef(..) => Ok(RvalueKind::Borrow(receiver)),
        PlanType::ModelMutRef(..) | PlanType::EnumMutRef(..) => Ok(RvalueKind::MutBorrow(receiver)),
        _ => Err("invalid Body IR Method receiver type".into()),
    }
}

/// Invoke the selected method with its checked receiver and arguments, retaining async captures in a future.
#[allow(clippy::too_many_arguments)]
fn call_method_body(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: &MethodTarget,
    index: usize,
    reference: Place,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    let typed = instantiated_method_declaration(module, builder, target, index, arguments, span)?;
    let body = typed.as_ref();
    let frame = CallFrame {
        signature: body,
        template: &module.bodies[index],
    };
    retain_method_factory_result(module, builder, target, body, destination, span)?;
    let ordinary = method_ordinary_operands(module, builder, target, arguments, frame, span)?;
    let mut operands = vec![read_place(reference, true, span)];
    operands.extend(ordinary);
    if body.is_async {
        let Some(place) = destination else {
            return Err("unsupported Body IR async method call without carrier".into());
        };
        let output = scalar_place(builder, place, span)?;
        return construct_future(module, builder, frame, operands, output, span);
    }
    let callee = CalleeKind::Planned(function_name(module, body));
    emit_selected_body_call(module, builder, frame, callee, operands, destination, span)
}

/// Keep a selected SDK default's concrete adapter result through its abstract Iterator interface.
fn retain_method_factory_result(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: &MethodTarget,
    body: &Body,
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if body.canonical != target.canonical || !target.has_valid_native_trait_selection() {
        return Ok(());
    }
    let selected_sdk = target
        .native_trait_delegation
        .as_ref()
        .filter(|delegation| target.loaf_trait.is_some() && target.canonical.as_ref() == Some(&delegation.canonical));
    if selected_sdk.is_none() && !is_iterator_adapter(module, target) {
        return Ok(());
    }
    let Some(place) = destination else {
        return Ok(());
    };
    let output = scalar_place(builder, place, span)?;
    if output.projection != Projection::Whole {
        return Ok(());
    }
    if !matches!(
        place_type(&builder.locals, &output),
        PlanType::ZipIterator(..) | PlanType::Generator(..)
    ) {
        return Ok(());
    }
    let result = native_source_type(
        builder.constructors(),
        builder.nominals(),
        builder.enums(),
        &builder.unions,
        &body.return_type,
        &builder.intrinsics,
        "",
    )?;
    if let Some(delegation) = selected_sdk {
        let declared = checked_type_arguments(builder, std::slice::from_ref(&delegation.return_type))?;
        let Some(declared) = declared.first() else {
            return Err("the standard library factory result differs from its destination type".into());
        };
        let expected = native_source_type(
            builder.constructors(),
            builder.nominals(),
            builder.enums(),
            &builder.unions,
            declared,
            &builder.intrinsics,
            "",
        )?;
        if expected != place_type(&builder.locals, &output) {
            return Err("the standard library factory result differs from its destination type".into());
        }
    }
    retain_adapter_result(builder, &output, &result);
    Ok(())
}

/// Bind the ordinary slots once, excluding the method's separately prepared receiver.
pub(crate) fn method_ordinary_operands(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: &MethodTarget,
    arguments: &[ArgumentElement],
    frame: CallFrame<'_>,
    span: &SourceSpan,
) -> Result<Vec<Operand>, String> {
    let body = frame.signature;
    // A selected body with only its receiver proves there are no ordinary slots to bind. Keep every resolved binding
    // on the normal validation path, so malformed slot/default records still refuse.
    if body.params.len() == 1 && arguments.len() == 1 && matches!(target.binding, ArgumentBinding::UnresolvedPositional)
    {
        return Ok(Vec::new());
    }
    let mut types = Vec::with_capacity(body.params.len().saturating_sub(1));
    for parameter in body.params.iter().skip(1) {
        let declared = call_parameter_type(builder, frame, parameter)?;
        types.push(declared);
    }
    if let Some(values) = method_partial_arguments(module, builder, target, arguments, body, &types, span)? {
        return Ok(values);
    }
    let narrowed = callable_adopter_binding(target, types.len());
    let binding = narrowed.as_ref().unwrap_or(&target.binding);
    if matches!(binding, ArgumentBinding::Resolved { .. }) && has_defaulted_slots(binding) {
        let call = DefaultCall {
            body,
            parameter_offset: 1,
            owned: false,
        };
        return default_arguments(module, builder, binding, &arguments[1..], &types, &call, span);
    }
    let policy = SlotPolicy {
        offset: 1,
        accesses: parameter_accesses(&body.params, 1)?,
        ..SlotPolicy::default()
    };
    ordered_slot_operands(builder, binding, arguments, &types, span, &policy)
}

/// Complete a bound call's slot map with the selected implementation's additional defaulted parameters.
///
/// The source call can mention only the signature it checked. The selected body owns all extra default
/// computations, which the ordinary default evaluator will verify before using them.
fn callable_adopter_binding(target: &MethodTarget, implementation_arity: usize) -> Option<ArgumentBinding> {
    use incan_lang::lang::callables;

    let [signature] = target.trait_arguments.as_deref()? else {
        return None;
    };
    let IncanType::Function { params, .. } = signature else {
        return None;
    };
    if implementation_arity <= params.len()
        || !is_std_primitives_method(target, "traits", "callable", callables::METHOD_NAME)
    {
        return None;
    }
    let ArgumentBinding::Resolved {
        arguments,
        defaulted_slots,
    } = &target.binding
    else {
        return None;
    };
    Some(ArgumentBinding::Resolved {
        arguments: arguments.clone(),
        defaulted_slots: defaulted_slots
            .iter()
            .copied()
            .chain(params.len()..implementation_arity)
            .collect(),
    })
}

/// A builtin registry member: a model-collecting iterator calls its retained default, a Result combinator lowers its
/// callable, and every other member takes its builtin lowering.
fn lower_builtin_origin_method(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: &MethodTarget,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<(), String> {
    if target.builtin_iterator() == Some(IteratorMethodId::Collect)
        && let PlanType::Model(..) = argument_type(builder, arguments, 0, span)?
    {
        let selected = concrete_iterator_collect(module, builder, target, arguments, span)?;
        return lower_retained_method_call(module, builder, &selected, arguments, destination, span);
    }
    if let Some(combinator) = target.builtin_result().and_then(result_combinator) {
        return lower_result_combinator(module, builder, combinator, arguments, destination, span);
    }
    lower_builtin_method(builder, target, arguments, destination, span)
}

/// Whether a retained implementation record fills the selected slot for the receiver's concrete nominal.
///
/// Such a slot dispatches to that body, ahead of any behavior a standard derive gives the slot, because the adopter's
/// own method is what legacy calls. A receiver that is not a retained nominal has no record.
pub fn receiver_fills_slot(
    module: &BodyIrModule,
    target: &MethodTarget,
    builder: &Builder,
    argument: &ArgumentElement,
    span: &SourceSpan,
) -> Result<bool, String> {
    let Some(owner) = receiver_owner(module, builder, argument, span)? else {
        return Ok(false);
    };
    let identity = owner_identity(module, &owner)?;
    Ok(module.trait_implementations.iter().any(|implementation| {
        implementation.owner == identity && Some(&implementation.method) == target.canonical.as_ref()
    }))
}

/// Use the same checked adopter selection for a compiled method and a retained executable body.
pub fn receiver_method_identity(
    module: &BodyIrModule,
    target: &MethodTarget,
    builder: &Builder,
    argument: &ArgumentElement,
    span: &SourceSpan,
) -> Result<Option<CanonicalSymbolId>, String> {
    match receiver_owner(module, builder, argument, span)? {
        Some(owner) => Ok(Some(owner_method_identity(module, target, &owner)?)),
        None => Ok(target.canonical.clone()),
    }
}

/// Close only the selected method's retained parameters and queue its exact executable instance.
pub fn instantiated_method_declaration<'a>(
    module: &'a BodyIrModule,
    builder: &mut Builder,
    target: &MethodTarget,
    index: usize,
    arguments: &[ArgumentElement],
    span: &SourceSpan,
) -> Result<Cow<'a, Body>, String> {
    let body = &module.bodies[index];
    if !body.type_parameters.is_empty() {
        let mut closed = sdk_forwarded_type_arguments(module, builder, target, body, arguments, span)?;
        let typed = instantiate_declaration(body, &closed, &[])?;
        let owned = owned_callable_slots(builder, body, &typed, arguments, &target.binding, 1, &mut closed)?;
        let typed = if owned.is_empty() {
            typed
        } else {
            instantiate_declaration(body, &closed, &owned)?
        };
        request_instance(&mut builder.instances, body, closed, owned, false);
        return Ok(Cow::Owned(typed));
    }
    if !target.type_args.is_empty() {
        return Err("unsupported Body IR type arguments on a method without type parameters".into());
    }
    if is_lazy_method_body(module, body) {
        request_instance(&mut builder.instances, body, Vec::new(), Vec::new(), false);
    }
    Ok(Cow::Borrowed(body))
}

/// Call a computed model static's selected method under its actual storage lock, preserving mutation and unwinding
/// rather than copying a receiver out of storage.
fn lower_global_method(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: &MethodTarget,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<bool, String> {
    let Some(SourceOperand::Place(read)) = arguments[0].as_one() else {
        return Ok(false);
    };
    let Some(global) = read.place.global() else {
        return Ok(false);
    };
    let call = StaticCall {
        target,
        read,
        global,
        arguments,
        destination,
    };
    if !receiver_fills_retained_slot(module, target, builder, &arguments[0], span)?
        && let Some(callable) = module
            .loaf_callables
            .iter()
            .find(|callable| Some(&callable.canonical) == target.canonical.as_ref())
    {
        lower_static_sdk_method(module, builder, callable, &call, span)?;
        return Ok(true);
    }
    lower_static_method_body(module, builder, &call, span)?;
    Ok(true)
}

/// Fill a method partial's omitted slots from the frame its owner retains for that name and target, receiver excluded.
///
/// A method partial's call carries its target's identity under the partial's own name; its presets are defaults of the
/// owner's retained frame for that name and target, whose parameters must be the target body's own. One generic
/// owner contributes a frame per closed layout; the retained receiver selects this instance. Method binders use the
/// same checked arguments that instantiated the target. `None` means no such frame.
pub(crate) fn method_partial_arguments(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: &MethodTarget,
    arguments: &[ArgumentElement],
    body: &Body,
    types: &[PlanType],
    span: &SourceSpan,
) -> Result<Option<Vec<Operand>>, String> {
    if !has_defaulted_slots(&target.binding) {
        return Ok(None);
    }
    let receiver = &body.params[0].ty;
    let mut declaration = module.nominal_declarations.iter().find(|owner| match receiver {
        IncanType::Named(base) => owner.carrier_name() == *base,
        IncanType::Generic { base, args } => {
            owner.template_carrier_name() == *base && owner.native_type_arguments == *args
        }
        _ => false,
    });
    while let Some(owner) = declaration {
        for preset in &owner.method_partial_defaults {
            if preset.name != target.name || Some(&preset.target) != target.canonical.as_ref() {
                continue;
            }
            let template: &Body = &preset.frame;
            if template.canonical != body.canonical
                || template.params.len() != body.params.len()
                || template.params.len() != types.len() + 1
            {
                return Err("invalid Body IR method-partial frame".into());
            }
            let frame = if template.type_parameters.is_empty() {
                Cow::Borrowed(template)
            } else {
                let arguments = checked_type_arguments(builder, &target.type_args)?;
                Cow::Owned(instantiate_declaration(template, &arguments, &[])?)
            };
            // A preset belongs to the declaring class, and its expression cannot read the receiver.
            for (declared, actual) in frame.params.iter().zip(&body.params).skip(1) {
                if declared.name != actual.name
                    || declared.ty != actual.ty
                    || declared.input_access != actual.input_access
                {
                    return Err("invalid Body IR method-partial parameter".into());
                }
            }
            let call = DefaultCall {
                body: &frame,
                parameter_offset: 1,
                owned: false,
            };
            let values = default_arguments(module, builder, &target.binding, &arguments[1..], types, &call, span)?;
            return Ok(Some(values));
        }
        declaration = owner.class_inheritance.as_ref().and_then(|edge| {
            module.nominal_declarations.iter().find(|parent| {
                parent.canonical == edge.parent
                    && (parent.type_parameter_count == 0 || parent.native_type_arguments == owner.native_type_arguments)
            })
        });
    }
    Ok(None)
}
