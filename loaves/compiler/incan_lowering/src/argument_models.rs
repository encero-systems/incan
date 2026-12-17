//! Lower one checked model operand into the selected callable's parameter slots.

use incan_lang::lang::callables::{self, callable_slot_projection};
use incan_mir_plan_native::{Operand, PlanType, SourceSpan, TerminatorKind};
use incan_semantics_core::body_ir::{
    ArgumentElement, ArgumentFieldPresence, ArgumentModelBinding, ArgumentModelField, ArgumentModelInput,
    ArgumentModelSource, DictEntry, Operand as SourceOperand, PlaceElem, PlaceOperand, Rvalue, SpreadElement,
    SpreadKind,
};
use incan_semantics_core::{
    BORROWING_CALLABLE_STORAGE, IncanCallableParamKind, IncanType, MUTABLE_CALLABLE_STORAGE, OWNED_CALLABLE_STORAGE,
    function_type, generic,
};
use std::borrow::Cow;
use std::sync::Arc;

use crate::call_arguments::{SlotPolicy, call_argument_operand};
use crate::callable_optionals::{optional_slot, pack_optional_slot};
use crate::checked_values::scalar_place;
use crate::explicit_arguments::argument_access;
use crate::frame::{Builder, place_type, read_place, temporary};
use crate::options::{assign_carrier, variant_condition};
use crate::plan_indices::table_position;

/// Close operations before structural substitution loses the owning binder. Ordinary frames borrow the original type.
pub(crate) fn close_projected_type<'a>(
    ty: &'a IncanType,
    models: &[ArgumentModelBinding],
) -> Result<Cow<'a, IncanType>, String> {
    if models.is_empty() {
        return Ok(Cow::Borrowed(ty));
    }
    if let Some(signature) = expanded_invocation_signature(ty, models)? {
        return Ok(Cow::Owned(generic(OWNED_CALLABLE_STORAGE.to_owned(), vec![signature])));
    }
    let close = |inner| close_projected_type(inner, models).map(Cow::into_owned);
    let result = match ty {
        IncanType::Generic { base, args } => {
            if matches!(
                base.as_str(),
                OWNED_CALLABLE_STORAGE | MUTABLE_CALLABLE_STORAGE | BORROWING_CALLABLE_STORAGE
            ) && let [contract] = args.as_slice()
                && let Some(signature) = expanded_invocation_signature(contract, models)?
            {
                return Ok(Cow::Owned(generic(base.clone(), vec![signature])));
            }
            if let [IncanType::TypeVar(binder)] = args.as_slice()
                && let Some(model) = models.iter().find(|model| model.binder == *binder)
            {
                let signature = &model.signature;
                match base.as_str() {
                    callables::ARGUMENTS_PROJECTION => {
                        let identity = signature.identity()?;
                        let key = incan_semantics_core::body_ir::nominal_carrier_key(&identity)
                            .ok_or("argument model has no canonical carrier key")?;
                        return Ok(Cow::Owned(IncanType::Named(key)));
                    }
                    callables::SIGNATURE_PROJECTION => {
                        let parameters = signature.parameters.iter().map(|slot| slot.parameter.clone()).collect();
                        return Ok(Cow::Owned(function_type(parameters, signature.result.clone())));
                    }
                    callables::RESULT_PROJECTION => return Ok(Cow::Owned(signature.result.clone())),
                    _ => {}
                }
            }
            generic(base.clone(), args.iter().map(close).collect::<Result<_, _>>()?)
        }
        IncanType::Function { params, return_type } => {
            let parameters = params
                .iter()
                .map(|parameter| {
                    let mut retained = parameter.clone();
                    retained.ty = close(&parameter.ty)?;
                    Ok(retained)
                })
                .collect::<Result<_, String>>()?;
            function_type(parameters, close(return_type)?)
        }
        IncanType::Tuple(items) => IncanType::Tuple(items.iter().map(close).collect::<Result<_, _>>()?),
        IncanType::TypeToken(inner) => IncanType::TypeToken(Box::new(close(inner)?)),
        IncanType::Ref(inner) => IncanType::Ref(Box::new(close(inner)?)),
        IncanType::RefMut(inner) => IncanType::RefMut(Box::new(close(inner)?)),
        _ => return Ok(Cow::Borrowed(ty)),
    };
    Ok(Cow::Owned(result))
}

/// A checked forwarding suite takes the ordinary slots under the existing stored callable ABI, which gives each
/// omittable slot its presence carrier. Preserve an enclosing callable's receiver mode at its storage boundary.
fn expanded_invocation_signature(ty: &IncanType, models: &[ArgumentModelBinding]) -> Result<Option<IncanType>, String> {
    let IncanType::Function { params, return_type } = ty else {
        return Ok(None);
    };
    let [parameter] = params.as_slice() else {
        return Ok(None);
    };
    if parameter.kind != IncanCallableParamKind::RestKeyword {
        return Ok(None);
    }
    let IncanType::Generic { base, args } = &parameter.ty else {
        return Ok(None);
    };
    if base != callables::ARGUMENTS_PROJECTION {
        return Ok(None);
    }
    let [IncanType::TypeVar(binder)] = args.as_slice() else {
        return Ok(None);
    };
    let model = models
        .iter()
        .find(|model| model.binder == *binder)
        .ok_or_else(|| format!("Forwarding declaration requires the checked callable for '{binder}'"))?;
    let slots = model
        .signature
        .parameters
        .iter()
        .map(|slot| slot.parameter.clone())
        .collect();
    let output = close_projected_type(return_type, models)?.into_owned();
    Ok(Some(function_type(slots, output)))
}

/// Select the concrete signature from the same caller evidence used to close its type projection.
pub(crate) fn closed_source<'a>(
    models: &'a [ArgumentModelBinding],
    source: &'a ArgumentModelSource,
) -> Result<&'a incan_semantics_core::body_ir::ArgumentModelSignature, String> {
    match source {
        ArgumentModelSource::Signature(signature) => Ok(signature),
        ArgumentModelSource::Binder(binder) => models
            .iter()
            .find(|model| model.binder == *binder)
            .map(|model| &model.signature)
            .ok_or_else(|| format!("Argument model binder '{binder}' has no checked concrete callable")),
    }
}

/// A named forwarding declaration takes the same presence-aware inputs as a stored forwarding closure.
pub(crate) fn declaration_invocation_type(
    body: &incan_semantics_core::body_ir::Body,
) -> Result<Option<IncanType>, String> {
    let Some(expansion) = &body.argument_expansion else {
        return Ok(None);
    };
    let source = closed_source(&body.argument_model_bindings, &expansion.source)?;
    let parameters = source.parameters.iter().map(|slot| slot.parameter.clone()).collect();
    let result = IncanType::Primitive(incan_semantics_core::IncanPrimitiveType::Unit);
    Ok(Some(generic(
        OWNED_CALLABLE_STORAGE.to_owned(),
        vec![function_type(parameters, result)],
    )))
}

/// Select the concrete ABI slots of a named forwarding declaration without changing its lexical model local.
pub(crate) fn declaration_invocation_inputs(
    constructors: &crate::native_type_identity::ConstructorIndex,
    module: &incan_semantics_core::body_ir::BodyIrModule,
    body: &incan_semantics_core::body_ir::Body,
    intrinsics: &[incan_mir_plan_native::EnumDeclaration],
    file: &str,
) -> Result<Option<Vec<PlanType>>, String> {
    let Some(invocation) = declaration_invocation_type(body)? else {
        return Ok(None);
    };
    invocation_inputs(constructors, module, &invocation, intrinsics, file).map(Some)
}

/// A compiled caller admits the projected ABI from the provider's retained declaration frame.
pub(crate) fn admit_declaration_invocation(
    module: &incan_semantics_core::body_ir::BodyIrModule,
    builder: &mut Builder,
    body: &incan_semantics_core::body_ir::Body,
) -> Result<Option<Vec<PlanType>>, String> {
    let Some(invocation) = declaration_invocation_type(body)? else {
        return Ok(None);
    };
    crate::options::retain_carrier(
        &builder.program.constructors,
        module,
        &mut builder.intrinsics,
        &invocation,
        &builder.file,
    )?;
    invocation_inputs(
        builder.constructors(),
        module,
        &invocation,
        &builder.intrinsics,
        &builder.file,
    )
    .map(Some)
}

/// Read the ordinary callable inputs from an already admitted native invocation carrier.
fn invocation_inputs(
    constructors: &crate::native_type_identity::ConstructorIndex,
    module: &incan_semantics_core::body_ir::BodyIrModule,
    invocation: &IncanType,
    intrinsics: &[incan_mir_plan_native::EnumDeclaration],
    file: &str,
) -> Result<Vec<PlanType>, String> {
    let PlanType::Closure(mut signature) = crate::layout_types::native_source_type(
        constructors,
        &module.nominal_declarations,
        &module.enum_declarations,
        &[],
        invocation,
        intrinsics,
        file,
    )?
    else {
        return Err("checked forwarding frame has no invocation carrier".into());
    };
    if signature.pop() != Some(PlanType::Unit) {
        return Err("checked forwarding frame has an invalid invocation result slot".into());
    }
    Ok(signature)
}

/// Bind the callee's projected inputs from the immutable caller frame, applying any named wrapper overrides.
pub(crate) fn close_argument_model_inputs(
    builder: &Builder,
    inputs: &[ArgumentModelInput],
) -> Result<Arc<[ArgumentModelBinding]>, String> {
    inputs
        .iter()
        .map(|input| match input {
            ArgumentModelInput::Closed(binding) => Ok(binding.clone()),
            ArgumentModelInput::Inherited(input) => {
                let source = builder
                    .argument_model_bindings
                    .iter()
                    .find(|source| source.binder == input.source)
                    .ok_or_else(|| {
                        format!(
                            "Checked argument projection requires the enclosing callable for '{}'",
                            input.source
                        )
                    })?;
                let mut signature = source.signature.clone();
                let mut descriptions = source.descriptions.clone();
                if let Some(wrapper) = &input.wrapper {
                    signature.declaration = Some(wrapper.declaration.clone());
                    let result = close_projected_type(&wrapper.result, &builder.argument_model_bindings)?;
                    signature.result =
                        crate::type_parameters::substitute(&result, &builder.type_parameters, &builder.type_arguments)?;
                    for (description, slot) in descriptions.iter_mut().zip(&signature.parameters) {
                        if let Some(override_doc) = wrapper
                            .documentation
                            .iter()
                            .find(|doc| Some(doc.name.as_str()) == slot.parameter.name.as_deref())
                        {
                            *description = Some(override_doc.description.clone());
                        }
                    }
                }
                Ok(ArgumentModelBinding {
                    binder: input.binder.clone(),
                    signature,
                    descriptions,
                    derives: input.derives.clone(),
                })
            }
        })
        .collect()
}

/// Admit newly selected layouts from the frozen witness, including projections learned during specialization.
pub(crate) fn new_instance_model_layouts(
    body: &incan_semantics_core::body_ir::Body,
    constructors: &crate::native_type_identity::ConstructorIndex,
) -> Result<Vec<incan_semantics_core::body_ir::NominalDeclaration>, String> {
    let mut declarations = std::collections::BTreeMap::new();
    for model in body.argument_model_bindings.iter() {
        // A signature-only operation also accepts signatures whose parameters cannot be stored in a model.
        if model.signature.fields().any(|field| field.is_err()) {
            continue;
        }
        let identity = model.signature.identity()?;
        let key = incan_semantics_core::body_ir::nominal_carrier_key(&identity)
            .ok_or("checked argument model has no canonical carrier key")?;
        if constructors.owners.contains_key(&key) {
            continue;
        }
        let declaration = match declarations.entry(key.clone()) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                let identities = incan_semantics_core::body_ir::IdentityScope::share(std::collections::BTreeMap::from(
                    [(key.clone(), identity)],
                ));
                let mut declaration = model.signature.nominal(identities, &model.descriptions, Vec::new())?;
                declaration.name = key;
                entry.insert(declaration)
            }
            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
        };
        for derive in &model.derives {
            if !declaration.derives.contains(derive) {
                declaration.derives.push(derive.clone());
            }
        }
    }
    Ok(declarations.into_values().collect())
}

/// Bind evaluated model fields to the supplier's closed slots, preserving each independent omission value.
pub(crate) fn forwarded_operands(
    builder: &mut Builder,
    source: &ArgumentModelSource,
    target: &ArgumentModelSource,
    elements: &[ArgumentElement],
    types: &[PlanType],
    span: &SourceSpan,
    policy: &SlotPolicy,
) -> Result<Vec<Operand>, String> {
    let bindings = std::sync::Arc::clone(&builder.argument_model_bindings);
    let source = closed_source(&bindings, source)?;
    let target = closed_source(&bindings, target)?;
    let [ArgumentElement::One(SourceOperand::Place(model))] = &elements[policy.offset..] else {
        return Err("Checked argument forwarding requires one model place".into());
    };
    let model_place = scalar_place(builder, &model.place, span)?;
    let PlanType::Model(owner, _) = place_type(&builder.locals, &model_place) else {
        return Err("Checked argument forwarding has no retained argument-model carrier".into());
    };
    let owner = table_position(owner);
    if types.len() != target.parameters.len()
        || builder.nominals()[owner].argument_model_signature.as_deref() != Some(source)
        || builder.nominals()[owner].argument_model_presence.len() != source.parameters.len()
    {
        return Err("Checked argument forwarding has an inconsistent slot layout".into());
    }

    let slots = callable_slot_projection(&target.parameters, &source.parameters)
        .ok_or("The selected callable does not accept the argument model's signature")?;
    let mut operands: Vec<Option<Operand>> = vec![None; types.len()];
    let mut variadics = vec![Vec::new(); types.len()];
    for (field_index, (field, slot)) in source.fields().zip(slots).enumerate() {
        let field = field.map_err(|error| error.to_string())?;
        if target.parameters[slot].parameter.is_mut {
            return Err(format!(
                "Cannot forward argument-model field '{}' to a mut parameter",
                field.name
            ));
        }
        let declaration = &builder.tables().declarations[owner];
        let Some(identity) = declaration.field_identities.get(field_index) else {
            return Err("The argument-model field has no checked layout identity".into());
        };
        if declaration.fields.get(field_index).map(String::as_str) != Some(field.name)
            || builder.nominals()[owner].argument_model_presence[field_index]
                != (field.presence == ArgumentFieldPresence::Omittable)
        {
            return Err("The argument-model field disagrees with its checked signature".into());
        }
        let mut read = model.clone();
        read.place
            .projection
            .push(PlaceElem::field(field.name, Some(identity.clone())));
        if target.parameters[slot].role.is_fixed() {
            operands[slot] = Some(forward_field(builder, read, field, slot, types, span, policy)?);
        } else {
            variadics[slot].push((source.parameters[field_index].role, SourceOperand::Place(read)));
        }
    }
    for (slot, ((operand, ty), packed)) in operands.iter_mut().zip(types).zip(variadics).enumerate() {
        let role = target.parameters[slot].role;
        if !role.is_fixed() {
            *operand = Some(forward_variadic(builder, packed, role, ty, span)?);
        } else if operand.is_none() {
            let Some((owner, _)) = optional_slot(builder, ty).filter(|_| target.parameters[slot].parameter.has_default)
            else {
                return Err("The selected callable requires an unsupplied argument".into());
            };
            *operand = Some(pack_optional_slot(builder, ty, owner, None, span));
        }
    }
    Ok(operands.into_iter().flatten().collect())
}

/// Transfer a source pack unchanged when it already fills the slot, or assemble the positional and keyword packs
/// with the same collection lowering as ordinary calls.
fn forward_variadic(
    builder: &mut Builder,
    mut fields: Vec<(callables::ParamKind, SourceOperand)>,
    role: callables::ParamKind,
    ty: &PlanType,
    span: &SourceSpan,
) -> Result<Operand, String> {
    if fields.len() == 1 && fields[0].0 == role {
        let (_, operand) = fields.pop().ok_or("missing checked variadic field")?;
        return crate::carrier_operands::boundary_operand(builder, &operand, ty, span);
    }
    let output = temporary(builder, ty.clone(), span);
    match role {
        callables::ParamKind::RestPositional => {
            let elements = fields
                .into_iter()
                .map(|(role, source)| {
                    if role == callables::ParamKind::RestPositional {
                        ArgumentElement::Spread(SpreadElement {
                            kind: SpreadKind::Sequence,
                            source,
                        })
                    } else {
                        ArgumentElement::One(source)
                    }
                })
                .collect();
            let value = Rvalue::Aggregate(incan_semantics_core::body_ir::AggregateKind::List, elements);
            crate::list_values::list_assignment(builder, output.clone(), &value, span)?;
        }
        callables::ParamKind::RestKeyword => {
            let entries = fields
                .into_iter()
                .map(|(_, source)| {
                    DictEntry::Spread(SpreadElement {
                        kind: SpreadKind::Mapping,
                        source,
                    })
                })
                .collect();
            crate::hashed_collections::collection_assignment(builder, output.clone(), &Rvalue::Dict(entries), span)?;
        }
        _ => return Err("A nonvariadic argument cannot receive a pack".into()),
    }
    Ok(read_place(output, true, span))
}

/// Reuse regular call argument adaptation for a required field, or transfer an omittable field's presence.
fn forward_field(
    builder: &mut Builder,
    mut read: PlaceOperand,
    field: ArgumentModelField<'_>,
    slot: usize,
    types: &[PlanType],
    span: &SourceSpan,
    policy: &SlotPolicy,
) -> Result<Operand, String> {
    let ty = &types[slot];
    let access = argument_access(&policy.accesses, types.len(), slot)?;
    if field.presence == ArgumentFieldPresence::Required {
        return call_argument_operand(builder, &SourceOperand::Place(read), ty, span, policy.owned, access);
    }
    let Some((owner, payload)) = optional_slot(builder, ty) else {
        return Err("An omittable model field requires the callable's presence slot".into());
    };
    let source = scalar_place(builder, &read.place, span)?;
    let destination = temporary(builder, ty.clone(), span);
    let present = builder.new_block(span);
    let absent = builder.new_block(span);
    let join = builder.new_block(span);
    let condition = variant_condition(builder, &source, 1, span);
    builder.finish(TerminatorKind::SwitchBool(condition, absent, present), span);
    builder.select(present);
    read.place.projection.push(PlaceElem::OptionPayload {
        payload_type: field.payload.clone(),
        option_type: field.storage(),
    });
    let value = call_argument_operand(
        builder,
        &SourceOperand::Place(read),
        &payload,
        span,
        policy.owned,
        access,
    )?;
    assign_carrier(builder, destination.clone(), owner, 1, vec![value], span);
    builder.finish(TerminatorKind::Goto(join), span);
    builder.select(absent);
    assign_carrier(builder, destination.clone(), owner, 0, Vec::new(), span);
    builder.finish(TerminatorKind::Goto(join), span);
    builder.select(join);
    Ok(read_place(destination, true, span))
}

/// Collect the wrapper's incoming ordinary slots in its checked argument-model local. The optional ABI already
/// carries each omission, so this prologue never evaluates a supplier's default.
pub(crate) fn collect_argument_model(
    builder: &mut Builder,
    expansion: &incan_semantics_core::body_ir::ArgumentParameterExpansion,
    inputs: &[PlanType],
    offset: usize,
    span: &SourceSpan,
) -> Result<(), String> {
    let bindings = std::sync::Arc::clone(&builder.argument_model_bindings);
    let source = closed_source(&bindings, &expansion.source)?;
    let output = incan_mir_plan_native::place(builder.plan_local(expansion.model), span);
    let PlanType::Model(owner, _) = place_type(&builder.locals, &output) else {
        return Err("Checked argument expansion has no retained argument-model carrier".into());
    };
    if inputs.len() != source.parameters.len() {
        return Err("Checked argument expansion has an inconsistent invocation slot count".into());
    }
    let mut operands = Vec::with_capacity(inputs.len());
    for (slot, (field, input)) in source.fields().zip(inputs).enumerate() {
        let field = field.map_err(|error| error.to_string())?;
        let name = field.name;
        let copy = field.presence == ArgumentFieldPresence::Required
            && field.payload.abi_v0_facts().ownership.is_trivially_copy();
        let storage = crate::layout_types::native_source_type(
            builder.constructors(),
            builder.nominals(),
            builder.enums(),
            &builder.unions,
            &field.storage(),
            &builder.intrinsics,
            &builder.file,
        )?;
        let place = incan_mir_plan_native::place(crate::plan_indices::plan_index(offset + slot) + 1, span);
        if storage == *input {
            operands.push(read_place(place, !copy, span));
        } else if let Some((_, payload)) = optional_slot(builder, input)
            && !copy
        {
            operands.push(collect_present_slot(builder, place, &storage, &payload, span)?);
        } else {
            // A model owns its fields. Reuse the ordinary owned-destination conversion for a slot lent by the ABI.
            let lent = read_place(place, false, span);
            let value = crate::carrier_operands::boundary_plan_operand(builder, lent, &storage, span)?;
            if crate::frame::value_type(builder, &value)? != storage {
                return Err(format!(
                    "Checked argument expansion cannot collect '{name}' from {input:?} into {storage:?}"
                ));
            }
            operands.push(value);
        }
    }
    let local = output.local;
    let value = incan_mir_plan_native::RvalueKind::Model(owner, operands);
    crate::frame::track_rvalue_moves(builder, &value);
    builder.emit(incan_mir_plan_native::assign(output, value, span));
    builder.owned.push(local);
    Ok(())
}

/// Move the callable ABI's presence into the model's outer Option, keeping its nullable payload intact.
fn collect_present_slot(
    builder: &mut Builder,
    input: incan_mir_plan_native::Place,
    storage: &PlanType,
    payload: &PlanType,
    span: &SourceSpan,
) -> Result<Operand, String> {
    let (owner, declaration) = crate::options::carrier_layout(builder, storage)?;
    if declaration.carrier != incan_mir_plan_native::Carrier::Option
        || declaration.variants.get(1).map(|variant| variant.fields.as_slice()) != Some(std::slice::from_ref(payload))
    {
        return Err("Checked argument expansion has an inconsistent optional payload".into());
    }
    let output = temporary(builder, storage.clone(), span);
    let present = builder.new_block(span);
    let absent = builder.new_block(span);
    let join = builder.new_block(span);
    let condition = variant_condition(builder, &input, 1, span);
    builder.finish(TerminatorKind::SwitchBool(condition, absent, present), span);
    crate::frame::forget_owned(builder, input.local);

    builder.select(present);
    let payload = crate::frame::variant_payload_place(&input, 1, 0, payload.clone(), span)?;
    assign_carrier(
        builder,
        output.clone(),
        owner,
        1,
        vec![read_place(payload, true, span)],
        span,
    );
    builder.finish(TerminatorKind::Goto(join), span);

    builder.select(absent);
    assign_carrier(builder, output.clone(), owner, 0, Vec::new(), span);
    builder.finish(TerminatorKind::Goto(join), span);

    builder.select(join);
    Ok(read_place(output, true, span))
}

/// Encode the typed request witness without treating the printable signature as type or slot authority.
pub(crate) fn encode_model_binding(
    binding: &ArgumentModelBinding,
) -> Result<incan_mir_plan_native::ArgumentModelBindingRecord, String> {
    let source = &binding.signature;
    let parameters = source.parameters.iter().map(|slot| slot.parameter.clone()).collect();
    let signature = function_type(parameters, source.result.clone());
    let checked = crate::compiler_record_adapters::checked_type(&signature, "", "");
    if !crate::compiler_record_adapters::checked_type_matches_native(&checked, &signature)? {
        return Err("argument-model signature differs from its stored checked type".into());
    }
    let roles = source
        .parameters
        .iter()
        .map(|slot| match slot.role {
            callables::ParamKind::Normal => 0,
            callables::ParamKind::PositionalOnly => 1,
            callables::ParamKind::KeywordOnly => 2,
            callables::ParamKind::RestPositional => 3,
            callables::ParamKind::RestKeyword => 4,
        })
        .collect();
    Ok(incan_mir_plan_native::ArgumentModelBindingRecord {
        binder: binding.binder.clone(),
        source: source.declaration.clone(),
        signature: checked,
        roles,
        descriptions: binding.descriptions.clone(),
        derives: binding.derives.clone(),
    })
}

/// Restore a frozen request's checked model evidence with exact parameter roles and cardinality.
pub(crate) fn restore_model_binding(
    record: incan_mir_plan_native::ArgumentModelBindingRecord,
) -> Result<ArgumentModelBinding, String> {
    let signature = crate::compiler_record_adapters::native_checked_type(&record.signature)?;
    let IncanType::Function { params, return_type } = signature else {
        return Err("stored argument model has no callable signature".into());
    };
    if params.len() != record.roles.len() || params.len() != record.descriptions.len() {
        return Err("stored argument model has an inconsistent parameter count".into());
    }
    let parameters = params
        .into_iter()
        .zip(record.roles)
        .map(|(parameter, tag)| {
            let role = match tag {
                0 => callables::ParamKind::Normal,
                1 => callables::ParamKind::PositionalOnly,
                2 => callables::ParamKind::KeywordOnly,
                3 => callables::ParamKind::RestPositional,
                4 => callables::ParamKind::RestKeyword,
                _ => return Err("stored argument model has an unknown checked parameter role".to_owned()),
            };
            Ok(incan_semantics_core::body_ir::ProjectedCallableParameter { parameter, role })
        })
        .collect::<Result<_, _>>()?;
    Ok(ArgumentModelBinding {
        binder: record.binder,
        signature: incan_semantics_core::body_ir::ArgumentModelSignature {
            declaration: record.source,
            parameters,
            result: *return_type,
        },
        descriptions: record.descriptions,
        derives: record.derives,
    })
}
