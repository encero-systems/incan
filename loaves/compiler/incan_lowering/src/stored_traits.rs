//! Native layout and conversion of checked stored source trait values.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use incan_mir_plan_native::{
    CalleeKind, EnumDeclaration, Function, FunctionSlot, GenericLayoutType, OpenTrait, OpenTraitImplementation,
    OpenTraitMethod, PlanType, RvalueKind, SourceSpan, stored_trait_symbols,
};
use incan_semantics_core::body_ir::{
    ArgumentElement, Body, BodyIrModule, LoafCallable, MethodTarget, Operand as SourceOperand, Place as SourcePlace,
    StoredTraitMethod, TraitAdoption, TraitErasure, TraitImplementation,
};
use incan_semantics_core::{CanonicalSymbolId, IncanType, StoredTraitType, stable_identity::StableDeclarationId};

use crate::body_index::BodyIndex;
use crate::calls::instantiated_external_call;
use crate::classes::{function_name, receiver_mode};
use crate::frame::{Builder, read_place, temporary, value_type};
use crate::list_values::value_operand;
use crate::lowering::Inventories;
use crate::native_type_identity::ConstructorIndex;
use crate::plan_indices::{plan_index, table_position};

/// Derive one native name from the checked trait declaration and its ordered arguments.
fn trait_key(declaration: &CanonicalSymbolId, arguments: &[incan_semantics_core::IncanType]) -> Result<String, String> {
    let identity = StableDeclarationId::from_canonical(declaration, None, None)
        .ok_or("stored trait has no stable declaration identity")?;
    let mut key = crate::symbols::symbol_component(&identity.render_compact());
    for argument in arguments {
        key.push_str(&crate::symbols::type_component(argument));
    }
    Ok(key)
}

/// The owned carrier is shared by every adopter of the same checked trait instantiation.
pub(crate) fn carrier(value: &StoredTraitType) -> Result<PlanType, String> {
    let key = trait_key(&value.declaration, &value.arguments)?;
    Ok(PlanType::Applied(
        format!("crate::{}", stored_trait_symbols::carrier_name(&key)),
        Vec::new(),
    ))
}

/// Whether the layout owns a checked source trait rather than naming a foreign Rust trait object.
pub(crate) fn is_carrier(ty: &PlanType) -> bool {
    matches!(ty, PlanType::Applied(path, _) if stored_trait_symbols::is_carrier(path))
}
/// Select the sole authenticated adoption, using the checked type arguments as part of its identity.
fn adoption<'a>(module: &'a BodyIrModule, erasure: &TraitErasure) -> Result<Cow<'a, TraitAdoption>, String> {
    let matches_target = |adoption: &TraitAdoption| {
        adoption.trait_identity == *erasure.target.declaration && adoption.arguments == erasure.target.arguments
    };
    if let Some(owner) = module
        .nominal_declarations
        .iter()
        .find(|owner| owner.canonical == erasure.adopter)
    {
        let mut candidates = owner.trait_adoptions.iter().filter(|adoption| matches_target(adoption));
        return candidates
            .next()
            .filter(|_| candidates.next().is_none())
            .map(Cow::Borrowed)
            .ok_or_else(|| "stored trait conversion requires exactly one checked adoption".into());
    }
    if module
        .enum_declarations
        .iter()
        .any(|owner| owner.canonical == erasure.adopter)
    {
        return enum_adoptions(module, &erasure.adopter)
            .into_iter()
            .find(matches_target)
            .map(Cow::Owned)
            .ok_or_else(|| "stored trait enum conversion has no checked adoption".into());
    }
    Err("stored trait conversion has no authenticated adopter declaration".into())
}

/// Read the checked implementation rows attached to a retained enum; their lexical owner is the trait declaration.
fn enum_adoptions(module: &BodyIrModule, owner: &CanonicalSymbolId) -> Vec<TraitAdoption> {
    let mut adoptions = BTreeMap::<_, BTreeSet<_>>::new();
    for row in module.trait_implementations.iter().filter(|row| row.owner == *owner) {
        if let Some(declaration) = module.trait_declarations.iter().find(|trait_id| {
            trait_id.origin == row.method.origin
                && trait_id.declaration_span.start <= row.method.declaration_span.start
                && row.method.declaration_span.end <= trait_id.declaration_span.end
        }) {
            adoptions
                .entry((declaration.clone(), row.slot_arguments.clone()))
                .or_default()
                .insert(row.method.clone());
        }
    }
    adoptions
        .into_iter()
        .map(|((trait_identity, arguments), methods)| TraitAdoption {
            trait_identity,
            arguments,
            methods: Some(methods.into_iter().collect()),
            fields: Vec::new(),
            primitive_adapter: None,
        })
        .collect()
}

/// Transfer the original concrete owner to the native constructor selected by its checked adoption.
pub(crate) fn lower_erasure(
    module: &BodyIrModule,
    builder: &mut Builder,
    erasure: &TraitErasure,
    carrier: &PlanType,
    span: &SourceSpan,
) -> Result<RvalueKind, String> {
    let adoption = adoption(module, erasure)?;
    let value = value_operand(builder, &erasure.value, span)?;
    let adopter = value_type(builder, &value)?;
    if crate::method_calls::owner_identity(module, &adopter)? != erasure.adopter
        || crate::open_trait_calls::native_type(builder, &erasure.adopter_type)? != adopter
    {
        return Err("stored trait erased value differs from its checked adopter".into());
    }
    let layouts = LayoutContext {
        constructors: builder.constructors(),
        unions: &builder.unions,
        intrinsics: &builder.intrinsics,
    };
    let mut defaults = Vec::new();
    for (slot, arguments) in adoption_slots(module, &adoption)? {
        let selection = implementation(module, &erasure.adopter, slot, arguments)?;
        if let Some(body) = local_method(module, &builder.program.body_indices, &layouts, &adopter, selection)
            && crate::traits::is_lazy_method_body(module, body)
        {
            defaults.push(body);
        }
    }
    for body in defaults {
        crate::type_parameters::request_instance(&mut builder.instances, body, Vec::new(), Vec::new(), false);
    }
    let target = temporary(builder, carrier.clone(), span);
    let object = stored_trait_symbols::object_name(&trait_key(&erasure.target.declaration, &erasure.target.arguments)?);
    let converter = stored_trait_symbols::constructor_name(&object, &GenericLayoutType::Concrete(adopter.clone()))
        .ok_or("stored trait conversion requires a named concrete adopter")?;
    instantiated_external_call(
        builder,
        &format!("crate::{converter}"),
        Vec::new(),
        vec![adopter],
        carrier.clone(),
        vec![value],
        target.clone(),
        span,
    )?;
    Ok(RvalueKind::Use(read_place(target, true, span)))
}

/// Match each stored slot at the arguments of the trait that declares it.
fn adoption_slots<'a>(
    module: &'a BodyIrModule,
    adoption: &'a TraitAdoption,
) -> Result<Vec<(&'a CanonicalSymbolId, &'a [IncanType])>, String> {
    let methods = adoption
        .methods
        .as_deref()
        .ok_or("stored adoption lacks a complete method inventory")?;
    if let Some(interface) = module.stored_trait_interfaces.iter().find(|interface| {
        *interface.ty.declaration == adoption.trait_identity && interface.ty.arguments == adoption.arguments
    }) {
        return Ok(interface
            .methods
            .iter()
            .map(|method| (&method.canonical, method.trait_arguments.as_slice()))
            .collect());
    }
    Ok(methods
        .iter()
        .map(|method| (method, adoption.arguments.as_slice()))
        .collect())
}

/// Immutable native layouts used to project a checked dependency method signature.
pub(crate) struct LayoutContext<'a> {
    pub constructors: &'a ConstructorIndex,
    pub unions: &'a [IncanType],
    pub intrinsics: &'a [EnumDeclaration],
}

/// Keep one dynamic interface per demanded trait instantiation and bind each constructor to its checked methods.
pub(crate) fn retain(
    module: &BodyIrModule,
    index: &BodyIndex,
    layouts: &LayoutContext<'_>,
    inventories: &mut Inventories,
) -> Result<(), String> {
    let names = inventories
        .externals
        .iter()
        .filter(|external| stored_trait_symbols::is_object_call(&external.path))
        .map(|external| external.path.as_str())
        .collect::<BTreeSet<_>>();
    if names.is_empty() && module.stored_trait_interfaces.is_empty() {
        return Ok(());
    }
    let frames = inventories
        .functions
        .iter()
        .map(|frame| (frame.name.as_str(), frame))
        .collect::<BTreeMap<_, _>>();
    let mut objects = BTreeMap::<String, OpenTrait>::new();
    let mut futures = BTreeMap::new();
    for (identity, owner, adoptions) in adopters(module) {
        let owner = GenericLayoutType::Concrete(owner);
        for adoption in adoptions.iter() {
            let name = stored_trait_symbols::object_name(&trait_key(&adoption.trait_identity, &adoption.arguments)?);
            let constructor = stored_trait_symbols::constructor_name(&name, &owner)
                .ok_or("missing stored trait constructor identity")?;
            if !names.contains(format!("crate::{constructor}").as_str()) {
                continue;
            }
            let (slots, implementations) = checked_methods(
                module,
                index,
                layouts,
                &frames,
                &mut futures,
                identity,
                &owner,
                adoption,
            )?;
            let object = objects
                .entry(name.clone())
                .or_insert_with(|| open_interface(name, slots.clone()));
            if object.methods != slots {
                return Err("stored trait implementations disagree on the dynamic slot ABI".into());
            }
            object.implementations.push(OpenTraitImplementation {
                owner: owner.clone(),
                arguments: Vec::new(),
                methods: implementations,
                fields: Vec::new(),
            });
        }
    }
    for interface in &module.stored_trait_interfaces {
        let carrier = carrier(&interface.ty)?;
        let name = object_name(&carrier).ok_or("stored trait declaration has no native identity")?;
        if objects.contains_key(&name) || !uses_carrier(inventories, &carrier) {
            continue;
        }
        let methods = interface
            .methods
            .iter()
            .map(|method| declared_slot(module, layouts, method))
            .collect::<Result<Vec<_>, _>>()?;
        objects.insert(name.clone(), open_interface(name, methods));
    }
    inventories.open_traits.extend(objects.into_values());
    inventories
        .functions
        .extend(futures.into_values().map(FunctionSlot::from));
    Ok(())
}

/// Create a native object interface with its ordered slots and no owned adopters yet.
fn open_interface(name: String, methods: Vec<OpenTraitMethod>) -> OpenTrait {
    OpenTrait {
        name,
        methods,
        parameters: Vec::new(),
        supertraits: Vec::new(),
        fields: Vec::new(),
        implementations: Vec::new(),
    }
}

/// Read the dynamic interface item's name from its checked owned carrier.
fn object_name(carrier: &PlanType) -> Option<String> {
    let PlanType::Applied(path, _) = carrier else {
        return None;
    };
    stored_trait_symbols::carrier_object(path)
}

/// A field or frame can own an empty collection of erased values without calling an adopter constructor.
fn uses_carrier(inventories: &Inventories, carrier: &PlanType) -> bool {
    inventories
        .models
        .iter()
        .flat_map(|model| model.fields.iter().map(|field| &field.ty))
        .chain(inventories.functions.iter().flat_map(|frame| {
            frame
                .locals
                .iter()
                .map(|local| &local.ty)
                .chain(std::iter::once(&frame.return_type))
        }))
        .any(|ty| contains_carrier(ty, carrier))
}

/// Follow the checked container and loan layouts that can hold an owned trait.
fn contains_carrier(ty: &PlanType, carrier: &PlanType) -> bool {
    if ty == carrier {
        return true;
    }
    match ty {
        PlanType::List(leaf, _) | PlanType::ListRef(leaf, _) | PlanType::ListMutRef(leaf, _) => {
            contains_carrier(&incan_mir_plan_native::list_leaf_type(leaf), carrier)
        }
        PlanType::ScalarRef(types) | PlanType::ScalarMutRef(types) => {
            types.iter().any(|ty| contains_carrier(ty, carrier))
        }
        _ => false,
    }
}

/// Project the declared slot before a checked concrete implementation is available.
fn declared_slot(
    module: &BodyIrModule,
    layouts: &LayoutContext<'_>,
    method: &StoredTraitMethod,
) -> Result<OpenTraitMethod, String> {
    let native = |ty| {
        crate::layout_types::native_source_type(
            layouts.constructors,
            &module.nominal_declarations,
            &module.enum_declarations,
            layouts.unions,
            ty,
            layouts.intrinsics,
            "",
        )
    };
    let inputs = method
        .inputs
        .iter()
        .map(|input| {
            let ty = crate::closures::semantic_input(
                native(&input.ty)?,
                input.kind,
                input.is_mut,
                input.native_owned,
                input.input_access,
            )?;
            Ok(GenericLayoutType::Concrete(ty))
        })
        .collect::<Result<_, String>>()?;
    let output = native(&method.output)?;
    let output = if method.is_async {
        PlanType::Future(vec![output])
    } else {
        output
    };
    Ok(OpenTraitMethod {
        name: slot_name(module, &method.canonical),
        receiver: Some(method.mutable),
        inputs,
        output: GenericLayoutType::Concrete(output),
        default_body: None,
    })
}

/// Present the checked model, class, newtype and enum owners through the same instance admission path.
fn adopters(module: &BodyIrModule) -> impl Iterator<Item = (&CanonicalSymbolId, PlanType, Cow<'_, [TraitAdoption]>)> {
    let nominals = module.nominal_declarations.iter().enumerate().map(|(position, owner)| {
        (
            &owner.canonical,
            PlanType::Model(plan_index(position), owner.carrier_name()),
            Cow::Borrowed(owner.trait_adoptions.as_slice()),
        )
    });
    let enums = module.enum_declarations.iter().enumerate().map(|(position, owner)| {
        (
            &owner.canonical,
            PlanType::Enum(plan_index(position), owner.carrier_name()),
            Cow::Owned(enum_adoptions(module, &owner.canonical)),
        )
    });
    nominals.chain(enums)
}

/// Project both sides from the same checked slot selection. Every required implementation has an exact native frame.
fn checked_methods(
    module: &BodyIrModule,
    index: &BodyIndex,
    layouts: &LayoutContext<'_>,
    frames: &BTreeMap<&str, &FunctionSlot>,
    futures: &mut BTreeMap<String, Function>,
    owner: &CanonicalSymbolId,
    layout: &GenericLayoutType,
    adoption: &TraitAdoption,
) -> Result<(Vec<OpenTraitMethod>, Vec<(String, String)>), String> {
    let GenericLayoutType::Concrete(layout) = layout else {
        return Err("stored adopter lacks a concrete native layout".into());
    };
    let mut slots = Vec::new();
    let mut implementations = Vec::new();
    for (method, arguments) in adoption_slots(module, adoption)? {
        let implementation = implementation(module, owner, method, arguments)?;
        let (receiver, inputs, output, name) =
            if let Some(callable) = linked_method(module, &implementation.implementation) {
                linked_signature(module, layouts, callable)?
            } else {
                let body = local_method(module, index, layouts, layout, implementation).ok_or_else(|| {
                    format!(
                        "stored trait implementation for {} has no unique native source frame",
                        method.declaration_name
                    )
                })?;
                local_signature(module, body, frames, futures)?
            };
        let slot_name = slot_name(module, method);
        slots.push(OpenTraitMethod {
            name: slot_name.clone(),
            receiver,
            inputs: inputs.into_iter().map(GenericLayoutType::Concrete).collect(),
            output: GenericLayoutType::Concrete(output),
            default_body: None,
        });
        implementations.push((slot_name, name));
    }
    Ok((slots, implementations))
}

/// Select the adopter's exact implementation with the checked trait slot arguments.
fn implementation<'a>(
    module: &'a BodyIrModule,
    owner: &CanonicalSymbolId,
    method: &CanonicalSymbolId,
    arguments: &[IncanType],
) -> Result<&'a TraitImplementation, String> {
    module
        .trait_implementations
        .iter()
        .find(|row| row.owner == *owner && row.method == *method && row.slot_arguments == arguments)
        .ok_or_else(|| {
            format!(
                "stored trait has no checked implementation for {}",
                method.declaration_name
            )
        })
}

/// Select a local body only for its checked receiver, including adopter-specific instances of a shared default.
fn local_method<'a>(
    module: &'a BodyIrModule,
    index: &BodyIndex,
    layouts: &LayoutContext<'_>,
    owner: &PlanType,
    implementation: &TraitImplementation,
) -> Option<&'a Body> {
    index
        .positions(&implementation.implementation)
        .iter()
        .find_map(|position| {
            let body = module.bodies.get(*position)?;
            if !crate::traits::instantiated_for_adoption(body, Some(&implementation.type_arguments)) {
                return None;
            }
            let receiver = crate::classes::frame_type(
                layouts.constructors,
                &module.nominal_declarations,
                &module.enum_declarations,
                body.locals.first()?,
                layouts.intrinsics,
                "",
            )
            .ok()?;
            crate::method_calls::receiver_matches(&receiver, owner).then_some(body)
        })
}

/// Use the exact native item and signature from the dependency's checked publication.
fn linked_method<'a>(module: &'a BodyIrModule, identity: &CanonicalSymbolId) -> Option<&'a LoafCallable> {
    module
        .loaf_callables
        .iter()
        .find(|callable| callable.canonical == *identity)
}

/// Return the verified receiver access, ordinary arguments, result, and target of a linked implementation.
fn linked_signature(
    module: &BodyIrModule,
    layouts: &LayoutContext<'_>,
    callable: &LoafCallable,
) -> Result<(Option<bool>, Vec<PlanType>, PlanType, String), String> {
    let (receiver, parameters) = callable
        .parameters
        .split_first()
        .ok_or("linked trait method has no receiver")?;
    let receiver = callable
        .declaration_frame()
        .and_then(|frame| frame.locals.first())
        .and_then(|local| receiver_mode(&local.origin))
        .or(Some(matches!(receiver, IncanType::RefMut(_))));
    let native = |ty| {
        crate::layout_types::native_source_type(
            layouts.constructors,
            &module.nominal_declarations,
            &module.enum_declarations,
            layouts.unions,
            ty,
            layouts.intrinsics,
            "",
        )
    };
    let parameters = parameters.iter().map(native).collect::<Result<_, _>>()?;
    let result = native(&callable.return_type)?;
    Ok((receiver, parameters, result, callable.item.clone()))
}

/// Use the implementation already emitted in this unit and synthesize its ordinary future constructor when needed.
fn local_signature(
    module: &BodyIrModule,
    body: &Body,
    frames: &BTreeMap<&str, &FunctionSlot>,
    futures: &mut BTreeMap<String, Function>,
) -> Result<(Option<bool>, Vec<PlanType>, PlanType, String), String> {
    let name = function_name(module, body);
    let evaluator = crate::async_::evaluator_name(module, body);
    let frame = frames
        .get(evaluator.as_str())
        .ok_or_else(|| format!("missing stored trait frame {evaluator}"))?;
    if body.is_async && !frames.contains_key(name.as_str()) && !futures.contains_key(&name) {
        let constructor = crate::async_::boxed_future_constructor(
            name.clone(),
            CalleeKind::Planned(evaluator),
            frame.parameters.iter().map(|parameter| parameter.ty.clone()).collect(),
            frame.return_type.clone(),
            frame.span.clone(),
        )?;
        futures.insert(name.clone(), constructor);
    }
    let receiver = body.locals.first().and_then(|local| receiver_mode(&local.origin));
    let (_, inputs) = frame
        .parameters
        .split_first()
        .ok_or("stored trait frame has no receiver")?;
    let inputs = inputs.iter().map(|parameter| parameter.ty.clone()).collect();
    let output = if body.is_async {
        PlanType::Future(vec![frame.return_type.clone()])
    } else {
        frame.return_type.clone()
    };
    Ok((receiver, inputs, output, name))
}

/// Identify the checked slot within its trait's native interface.
fn slot_name(module: &BodyIrModule, identity: &CanonicalSymbolId) -> String {
    let owner = module.trait_declarations.iter().find(|trait_id| {
        trait_id.origin == identity.origin
            && trait_id.declaration_span.start <= identity.declaration_span.start
            && identity.declaration_span.end <= trait_id.declaration_span.end
    });
    format!(
        "slot{}{}{}",
        crate::symbols::symbol_component(
            &incan_semantics_core::canonical_module_identity(identity).unwrap_or_default()
        ),
        crate::symbols::symbol_component(owner.map_or("", |owner| owner.declaration_name.as_str())),
        crate::symbols::symbol_component(&identity.declaration_name),
    )
}

/// Give a stored receiver the same checked arguments as a concrete receiver while dispatching through its vtable.
pub(crate) fn lower_method(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: &MethodTarget,
    arguments: &[ArgumentElement],
    destination: &Option<SourcePlace>,
    span: &SourceSpan,
) -> Result<bool, String> {
    let Some(SourceOperand::Place(receiver)) = arguments.first().and_then(ArgumentElement::as_one) else {
        return Ok(false);
    };
    let actual = if receiver.place.projection.is_empty() {
        let Some(local) = receiver.place.local_id() else {
            return Ok(false);
        };
        Cow::Borrowed(&builder.locals[table_position(builder.plan_local(local))].ty)
    } else {
        let Ok(actual) = crate::element_places::element_place_type(builder, &receiver.place) else {
            return Ok(false);
        };
        Cow::Owned(actual)
    };
    let carrier = match actual.as_ref() {
        PlanType::ScalarRef(types) | PlanType::ScalarMutRef(types) if types.len() == 1 => &types[0],
        ty => ty,
    };
    let Some(object) = object_name(carrier) else {
        return Ok(false);
    };
    let carrier = carrier.clone();
    let slot = target
        .canonical
        .as_ref()
        .ok_or("stored trait method has no checked slot")?;
    let body = selected_method_body(module, builder, &object, slot);
    let declared = module.stored_trait_interfaces.iter().find_map(|interface| {
        (self::carrier(&interface.ty).ok().as_ref() == Some(&carrier))
            .then_some(interface)
            .and_then(|interface| interface.methods.iter().find(|method| method.canonical == *slot))
    });
    let mutable = body
        .and_then(|body| body.locals.first())
        .and_then(|local| receiver_mode(&local.origin))
        .or_else(|| declared.map(|method| method.mutable))
        .ok_or("stored trait method slot has no checked receiver")?;
    let reference = crate::operand_borrows::borrow_scalar_operand(
        builder,
        arguments[0]
            .as_one()
            .ok_or("stored trait receiver is not one operand")?,
        std::slice::from_ref(&carrier),
        mutable,
        span,
    )?;
    let (ordinary, result) = if let Some(body) = body {
        let ordinary = crate::method_calls::method_ordinary_operands(module, builder, target, arguments, body, span)?;
        let result = crate::open_trait_calls::native_type(builder, &body.return_type)?;
        let result = if body.is_async {
            PlanType::Future(vec![result])
        } else {
            result
        };
        (ordinary, result)
    } else {
        lower_declared_arguments(
            module,
            builder,
            target,
            arguments,
            declared.ok_or("stored trait slot has no checked signature")?,
            span,
        )?
    };
    let mut operands = vec![reference];
    operands.extend(ordinary);
    let parameters = operands
        .iter()
        .map(|operand| value_type(builder, operand))
        .collect::<Result<_, _>>()?;
    let output = crate::list_methods::call_destination(builder, destination, result.clone(), span)?;
    let function = stored_trait_symbols::dispatch_name(&object, &slot_name(module, slot));
    instantiated_external_call(
        builder,
        &format!("crate::{function}"),
        Vec::new(),
        parameters,
        result,
        operands,
        output,
        span,
    )?;
    Ok(true)
}

/// Bind ordinary call arguments to the declaration's checked storage contract before any adopter exists.
fn lower_declared_arguments(
    module: &BodyIrModule,
    builder: &mut Builder,
    target: &MethodTarget,
    arguments: &[ArgumentElement],
    declared: &StoredTraitMethod,
    span: &SourceSpan,
) -> Result<(Vec<incan_mir_plan_native::Operand>, PlanType), String> {
    let layouts = LayoutContext {
        constructors: builder.constructors(),
        unions: &builder.unions,
        intrinsics: &builder.intrinsics,
    };
    let slot = declared_slot(module, &layouts, declared)?;
    let GenericLayoutType::Concrete(result) = slot.output else {
        return Err("stored trait slot has an open result".into());
    };
    let mut parameters = Vec::new();
    for input in slot.inputs {
        let GenericLayoutType::Concrete(input) = input else {
            return Err("stored trait slot has an open parameter".into());
        };
        parameters.push(input);
    }
    let policy = crate::call_arguments::SlotPolicy {
        offset: 1,
        positional: true,
        accesses: declared.inputs.iter().map(|input| input.input_access).collect(),
        ..Default::default()
    };
    Ok((
        crate::call_arguments::ordered_slot_operands(builder, &target.binding, arguments, &parameters, span, &policy)?,
        result,
    ))
}

/// Borrow an admitted method body to supply the slot's argument and ownership contract.
fn selected_method_body<'a>(
    module: &'a BodyIrModule,
    builder: &Builder,
    object: &str,
    slot: &CanonicalSymbolId,
) -> Option<&'a incan_semantics_core::body_ir::Body> {
    let layouts = LayoutContext {
        constructors: builder.constructors(),
        unions: &builder.unions,
        intrinsics: &builder.intrinsics,
    };
    adopters(module).find_map(|(identity, owner, adoptions)| {
        let adoption = adoptions.iter().find(|adoption| {
            trait_key(&adoption.trait_identity, &adoption.arguments)
                .is_ok_and(|key| stored_trait_symbols::object_name(&key) == object)
        })?;
        let (_, arguments) = adoption_slots(module, adoption)
            .ok()?
            .into_iter()
            .find(|(method, _)| *method == slot)?;
        let implementation = implementation(module, identity, slot, arguments).ok()?;
        local_method(module, &builder.program.body_indices, &layouts, &owner, implementation)
            .or_else(|| linked_method(module, &implementation.implementation)?.declaration_frame())
    })
}
